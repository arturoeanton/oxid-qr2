//! What this computer does for a remote device before anything is sent:
//! translating the program and simulating it. Large programs make it long, so
//! here it is estimated, limited, followed and stopped. Shared by [`crate::ibm`]
//! and [`crate::ionq`].

use qr2_lang::device::ROUNDS;
use qr2_lang::size::{size_with_params, survival, useful_limit, Size, NOISE};
use qr2_lang::watch::{Stage, Watch};
use qr2_lang::CompileEnv;
use qr2_engine::{BackendKind, EngineConfig};
use qr2_lang::Program;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{atomic::{AtomicBool, Ordering}, Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// From this many two-qubit gates on, a program whose answer would be noise is
/// not translated until somebody insists. Below, translating takes a moment.
pub(crate) const HOLD: u64 = 20_000;
/// A program with more operations than this is never translated. It is what
/// keeps the memory of the server bounded: with one operation less, it stays
/// below 3 GB.
pub(crate) const MAX_OPERATIONS: u64 = 1_000_000;
/// From this many operations on, translations go one at a time.
const LONG: u64 = 50_000;

pub(crate) struct Work {
    /// Looked at by the translator and by the simulators.
    pub(crate) watch: Watch,
    /// From here on the job is on its way: too late to stop it here.
    sent: Mutex<bool>,
    since: Instant,
    /// How many times a `while` without a limit is written out for a device.
    pub(crate) rounds: usize,
}

impl Default for Work {
    fn default() -> Self {
        Work { watch: Watch::default(), sent: Mutex::new(false), since: Instant::now(), rounds: ROUNDS }
    }
}

/// What is under way, by the ticket the page gave it.
static WORK: LazyLock<Mutex<HashMap<String, Arc<Work>>>> = LazyLock::new(Default::default);
/// Held by the long translation under way.
static TURN: Mutex<()> = Mutex::new(());

impl Work {
    pub(crate) fn check(&self) -> Result<(), String> {
        self.watch.check()
    }
    /// The last moment to stop. After `Ok`, [`Work::halt`] says no.
    pub(crate) fn commit(&self) -> Result<(), String> {
        let mut sent = self.sent.lock().unwrap_or_else(|e| e.into_inner());
        self.check()?;
        *sent = true;
        Ok(())
    }
    pub(crate) fn halt(&self) -> bool {
        let sent = self.sent.lock().unwrap_or_else(|e| e.into_inner());
        if !*sent {
            self.watch.stop.store(true, Ordering::Relaxed);
        }
        !*sent
    }
    /// Waits until no other long translation is under way: two at once would
    /// need twice the memory. A short one does not wait.
    pub(crate) fn turn(&self, size: &Size) -> Result<Option<MutexGuard<'static, ()>>, String> {
        if size.ops < LONG {
            return Ok(None);
        }
        loop {
            self.check()?;
            match TURN.try_lock() {
                Ok(turn) => return Ok(Some(turn)),
                Err(std::sync::TryLockError::Poisoned(e)) => return Ok(Some(e.into_inner())),
                Err(std::sync::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(30)),
            }
        }
    }
}

/// Does `work` in a way that [`stop`] can interrupt with the same `ticket`.
/// `stopped` is the error of what was interrupted. `rounds`: see [`Work::rounds`]; 0 for the usual ones.
pub(crate) fn with_ticket(ticket: &str, stopped: &str, rounds: usize, work: impl FnOnce(&Work) -> Result<Value, String>) -> Result<Value, String> {
    let shared = Arc::new(Work { rounds: if rounds == 0 { ROUNDS } else { rounds }, ..Work::default() });
    let known = !ticket.is_empty();
    if known {
        WORK.lock().unwrap_or_else(|e| e.into_inner()).insert(ticket.to_string(), Arc::clone(&shared));
    }
    // Also after a panic: the ticket must not outlive the work.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&shared)));
    if known {
        WORK.lock().unwrap_or_else(|e| e.into_inner()).remove(ticket);
    }
    match outcome {
        Ok(Err(_)) if shared.watch.stopped() => Err(stopped.into()),
        Ok(outcome) => outcome,
        Err(_) => Err("The simulator failed: this is a bug, please report it with the program. Look at the list of jobs before trying again.".into()),
    }
}

fn find(ticket: &str) -> Option<Arc<Work>> {
    WORK.lock().unwrap_or_else(|e| e.into_inner()).get(ticket).cloned()
}

/// Stops the local part of the work with that ticket. `provider`: where it was going.
pub(crate) fn stop(ticket: &str, provider: &str) -> Result<Value, String> {
    match find(ticket) {
        Some(work) if work.halt() => Ok(json!({"stopped": true})),
        Some(_) => Err(format!("Too late to stop it here: the job is already on its way to {provider}. Cancel it from the list of jobs.")),
        None => Err("There is nothing left to stop: it has just finished.".into()),
    }
}

/// How far the work with that ticket is; `null` once it has finished.
pub fn progress(ticket: &str) -> Value {
    let Some(work) = find(ticket) else { return Value::Null };
    let p = work.watch.progress();
    let stage = match p.stage {
        Stage::Lowering => "lowering",
        Stage::Placing => "placing",
        Stage::Writing => "writing",
        Stage::Simulating => "simulating",
    };
    json!({"stage": stage, "done": p.done, "total": p.total, "fraction": p.fraction, "seconds": work.since.elapsed().as_secs_f64()})
}

/// The errors of a device: of a two-qubit gate and of a readout.
#[derive(Clone, Copy)]
pub(crate) struct Errors {
    pub two: f64,
    pub readout: f64,
    /// Typical ones: the device does not say its own.
    pub typical: bool,
}

/// How large the program is, and its `param`s, without translating it.
pub(crate) fn measure(source: &str, params: &[(String, f64)]) -> Result<(Size, Value), String> {
    let env = CompileEnv { params, assets: Some(&crate::ibm::no_panel) };
    let (size, params) = size_with_params(source, env).map_err(|d| format!("Line {}: {}", d.line, d.msg))?;
    Ok((size, json!(params.iter().map(|p| json!({"name": p.name, "value": p.value})).collect::<Vec<_>>())))
}

/// What to expect of so many gates and readouts; `None`: a device without errors.
pub(crate) fn outlook(gates: u64, readouts: u64, errors: Option<Errors>) -> Value {
    let chance = errors.map_or(1.0, |e| survival(gates, readouts, e.two, e.readout));
    json!({
        "two_qubit_gates": gates,
        "survival": chance,
        "noise": chance < NOISE,
        "useful_limit": errors.and_then(|e| useful_limit(e.two)),
        "two_qubit_error": errors.map(|e| e.two),
        "typical": errors.is_some_and(|e| e.typical),
    })
}

/// Is it better to ask before translating? It would be long, for an answer that is noise.
pub(crate) fn hold(outlook: &Value) -> bool {
    outlook["noise"] == true && outlook["two_qubit_gates"].as_u64().unwrap_or(0) > HOLD
}

fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The limit on the size, for `circuits` of them in one job.
pub(crate) fn fits(size: &Size, circuits: usize) -> Result<(), String> {
    let all = size.ops.saturating_mul(circuits as u64);
    if all <= MAX_OPERATIONS {
        return Ok(());
    }
    let what = if circuits > 1 { format!("These {circuits} circuits have about {} operations in all", grouped(all)) } else { format!("This program has about {} operations", grouped(all)) };
    Err(format!("{what}, and at most {} are translated: more would not fit in the memory of this computer. Use smaller data{}.", grouped(MAX_OPERATIONS), if circuits > 1 { " or fewer values" } else { "" }))
}

/// The start of a native circuit, for the page: all of a long one would not help anybody.
pub(crate) fn excerpt(text: &str) -> String {
    const SHOWN: usize = 1 << 20;
    if text.len() <= SHOWN {
        return text.into();
    }
    let end = text[..SHOWN].rfind('\n').unwrap_or(0);
    let left = text[end..].lines().filter(|l| !l.is_empty()).count();
    format!("{}\n// … and {} lines more, not shown here", &text[..end], grouped(left as u64))
}

/// Up to here the state of every qubit is kept whole. Beyond, or when that would
/// take too long, the simulation uses matrix product states: exact while the
/// qubits are not too entangled, and approximate (and it says how much) after.
pub(crate) const WHOLE_QUBITS: usize = 24;
/// The most entanglement those states keep: their time grows with its cube.
const BONDS: usize = 64;
/// The time a simulation with noise may take, in seconds, for each job.
pub(crate) const NOISY_SECONDS: f64 = 30.0;
/// The time the ideal simulation of a large program may take, in seconds.
const IDEAL_SECONDS: f64 = 20.0;
/// Memory for those states, all threads together.
const BONDS_MEMORY: u64 = 2 << 30;
/// Below this, what an approximate simulation gives is not shown.
const TRUSTED: f64 = 0.8;

/// How a local simulation was done, when it was not the usual one.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Approximate {
    /// Runs there was time for; the counts are scaled to the ones asked for.
    pub runs: u64,
    /// How much of the state the simulation kept, in the worst run (1: all of it).
    pub kept: f64,
}

/// Simulates `native` with the noise of each of its operations. Too large for the
/// whole state, it uses matrix product states, for `seconds` at most. Empty when it cannot be done.
pub(crate) fn noisy_counts(native: Program, sites: &[qr2_engine::SiteNoise], shots: u64, seconds: f64, stop: &AtomicBool) -> (BTreeMap<u64, u64>, Option<Approximate>) {
    let native = Arc::new(native);
    if native.n_qubits <= WHOLE_QUBITS && !crate::ibm::too_much_work(&native, shots) {
        let report = qr2_engine::run_shots_sites(&native, BackendKind::ExactSoa, &EngineConfig::default(), sites, 11, shots, crate::system::default_guard_bytes(), stop);
        return (report.map(|r| r.counts).unwrap_or_default(), None);
    }
    let cfg = EngineConfig { chi_max: BONDS, ..EngineConfig::default() };
    let memory = BONDS_MEMORY.min(crate::system::default_guard_bytes());
    let until = Instant::now() + Duration::from_secs_f64(seconds);
    let fewest = shots.min(100);
    let run = |shots: u64, stop: &AtomicBool| qr2_engine::run_shots_sites_until(&native, BackendKind::Mps, &cfg, sites, 11, shots, memory, Some(until), stop);
    // One run first: it says whether there is time for enough of them.
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
    // (all the cores at once go slower than one alone: half the time, to be on the safe side).
    match within(seconds * cores / 2.0 / fewest.max(1) as f64, stop, |stop| run(1, stop)) {
        Ok(one) if one.fidelity >= TRUSTED => {}
        _ => return Default::default(),
    }
    // The last ones may start just before the time is up.
    let Ok(report) = within(seconds * 1.5, stop, |stop| run(shots, stop)) else { return Default::default() };
    let runs: u64 = report.counts.values().sum();
    if runs < fewest || report.fidelity < TRUSTED {
        return Default::default();
    }
    (scaled(report.counts, runs, shots), Some(Approximate { runs, kept: report.fidelity }))
}

/// The ideal counts of a program too large for the whole state: with a tableau
/// if all its gates are Clifford, otherwise with matrix product states, and
/// only when they lose nothing. Empty when it cannot be done in the time there is.
pub(crate) fn large_ideal_counts(program: Program, shots: u64, stop: &AtomicBool) -> BTreeMap<u64, u64> {
    let program = Arc::new(program);
    let cfg = EngineConfig { chi_max: 2 * BONDS, ..EngineConfig::default() };
    within(IDEAL_SECONDS, stop, |stop| {
        let run = |kind| qr2_engine::run_shots_unless(&program, kind, &cfg, None, 7, shots, 0, BONDS_MEMORY, stop);
        run(BackendKind::Clifford).or_else(|_| run(BackendKind::Mps)).ok().filter(|r| r.fidelity > 0.999).map(|r| r.counts).unwrap_or_default()
    })
}

/// Counts of `runs` runs as if they had been `shots`, which is what they add up to.
fn scaled(counts: BTreeMap<u64, u64>, runs: u64, shots: u64) -> BTreeMap<u64, u64> {
    let (mut seen, mut given) = (0, 0);
    counts.into_iter().map(|(bits, n)| {
        seen += n;
        let upto = (seen as u128 * shots as u128 / runs.max(1) as u128) as u64;
        let n = upto - given;
        given = upto;
        (bits, n)
    }).filter(|(_, n)| *n > 0).collect()
}

/// Does `work`, which looks at the flag it is given: it goes up after `seconds`, or with `stop`.
fn within<T>(seconds: f64, stop: &AtomicBool, work: impl FnOnce(&AtomicBool) -> T) -> T {
    let (flag, over) = (AtomicBool::new(false), AtomicBool::new(false));
    let until = Instant::now() + Duration::from_secs_f64(seconds);
    std::thread::scope(|scope| {
        let watcher = scope.spawn(|| {
            while !over.load(Ordering::Relaxed) {
                if stop.load(Ordering::Relaxed) || Instant::now() >= until {
                    return flag.store(true, Ordering::Relaxed);
                }
                std::thread::park_timeout(Duration::from_millis(20));
            }
        });
        // Also after a panic, or the watcher would go on until the time is up.
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&flag)));
        over.store(true, Ordering::Relaxed);
        watcher.thread().unpark();
        done.unwrap_or_else(|e| std::panic::resume_unwind(e))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_is_followed_and_stopped_by_its_ticket() {
        let outcome = with_ticket("work-test", "It was stopped.", 0, |work| {
            work.watch.begin(Stage::Writing, 4, 0);
            work.watch.finish_one();
            let p = progress("work-test");
            assert_eq!((p["stage"].as_str(), p["done"].as_u64(), p["total"].as_u64()), (Some("writing"), Some(1), Some(4)));
            stop("work-test", "IBM").unwrap();
            work.check()?;
            unreachable!("it goes on after being stopped")
        });
        assert_eq!(outcome.unwrap_err(), "It was stopped.");
        assert!(progress("work-test").is_null());
        assert!(stop("work-test", "IBM").is_err());
        let sent = with_ticket("work-sent", "", 0, |work| { work.commit()?; stop("work-sent", "IBM") });
        assert!(sent.unwrap_err().contains("already on its way to IBM"));
    }

    #[test]
    fn a_long_translation_waits_for_the_other_and_can_be_stopped_meanwhile() {
        let long = Size { ops: LONG, ..Size::default() };
        let (first, second) = (Work::default(), Work::default());
        let held = first.turn(&long).unwrap();
        assert!(held.is_some() && second.turn(&Size::default()).unwrap().is_none());
        std::thread::scope(|s| {
            let waiting = s.spawn(|| second.turn(&long).map(|_| ()));
            std::thread::sleep(Duration::from_millis(80));
            assert!(!waiting.is_finished());
            assert!(second.halt());
            assert!(waiting.join().unwrap().is_err());
        });
    }

    #[test]
    fn long_circuits_are_shown_in_part() {
        assert_eq!(excerpt("cz $1, $2;\n"), "cz $1, $2;\n");
        let long = "cz $1, $2;\n".repeat(200_000);
        let shown = excerpt(&long);
        assert!(shown.len() < (1 << 20) + 100 && shown.ends_with("lines more, not shown here"));
    }
}
