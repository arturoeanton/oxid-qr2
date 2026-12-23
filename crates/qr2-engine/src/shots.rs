//! Many cheap shots.
//!
//! Repeating a program K times need not cost K simulations:
//!
//! * **Sampling** — if there is no noise and all the measurements are at the
//!   end, the state just before measuring is always the same. It is simulated
//!   ONCE and K outcomes are drawn from its probability distribution (Born
//!   rule). The extra cost is one pass over the amplitudes.
//!
//! * **Parallel trajectories** — with noise, mid-circuit measurements or
//!   control flow, runs are genuinely different. But they are independent of
//!   each other, so they are spread across the cores, and the ones that have
//!   had the same history so far are simulated together ([`crate::shared`]).
//!
//! * **Pauli frames** — with the Clifford backend, if the program makes no
//!   run-time decisions, one reference run is simulated and the others are
//!   tracked as Pauli differences, 64 per word ([`crate::frames`]).
//!
//! All three strategies produce the same statistics as the naive loop (the
//! tests verify it); only the time they take changes.

use crate::machine::{create_backend, estimate_bytes, EngineConfig, Machine, NoiseModel};
use crate::rng::Rng64;
use crate::shared::{Noise, Tally, Walker};
use crate::{BackendKind, EngineError};
use qr2_lang::{OpKind, Program};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

/// Result of a batch of shots.
#[derive(Clone, Debug)]
pub struct ShotsReport {
    /// Classical bits at the end of the run (as an integer) → how many times they came up.
    pub counts: BTreeMap<u64, u64>,
    /// `"sampled"`, `"frames"` or `"trajectories"`.
    pub strategy: &'static str,
    /// Threads used.
    pub threads: usize,
    /// Injected noise errors, summed over all the shots.
    pub noise_events: u64,
    /// The lowest fidelity of the runs (1 = exact; MPS and CAMPS can truncate).
    pub fidelity: f64,
}

/// Index of the first measurement if the program can be sampled: no classical
/// control and, from the first measurement on, only plain measurements.
pub fn terminal_measurements(program: &Program) -> Option<usize> {
    let ops = &program.ops;
    if ops.iter().any(|o| o.is_classical() || o.cond.is_some()) {
        return None;
    }
    let first = ops.iter().position(|o| matches!(o.kind, OpKind::Measure { .. }))?;
    ops[first..].iter().all(|o| matches!(o.kind, OpKind::Measure { reset: false, .. } | OpKind::Breakpoint { .. })).then_some(first)
}

/// Runs the program `shots` times and counts the classical outcomes.
///
/// `max_threads = 0` uses all the cores (bounded by memory: each thread needs
/// its own state, and `ram_budget` is the total allowed).
pub fn run_shots(program: &Arc<Program>, kind: BackendKind, cfg: &EngineConfig, noise: Option<NoiseModel>, seed: u64, shots: u64, max_threads: usize, ram_budget: u64) -> Result<ShotsReport, EngineError> {
    run_shots_unless(program, kind, cfg, noise, seed, shots, max_threads, ram_budget, &AtomicBool::new(false))
}

/// Like [`run_shots`], but another thread can stop it: the runs of a program
/// with an endless `while` would never finish.
#[allow(clippy::too_many_arguments)]
pub fn run_shots_unless(program: &Arc<Program>, kind: BackendKind, cfg: &EngineConfig, noise: Option<NoiseModel>, seed: u64, shots: u64, max_threads: usize, ram_budget: u64, stop: &AtomicBool) -> Result<ShotsReport, EngineError> {
    let noise = noise.filter(|n| !n.is_ideal());
    noise.map_or(Ok(()), |n| n.check_backend(kind))?;
    let needed = estimate_bytes(kind, program.n_qubits, cfg);
    if needed > ram_budget {
        return Err(EngineError(format!("the runs need {:.2} GB of memory and {:.2} GB are allowed", needed as f64 / (1u64 << 30) as f64, ram_budget as f64 / (1u64 << 30) as f64)));
    }
    // Clifford: one reference run and 64 runs per word (see `frames`).
    if kind == BackendKind::Clifford {
        if let Some(report) = crate::frames::run_frames(program, noise, seed, shots, max_threads, stop) {
            return if stop.load(Ordering::Relaxed) { Err(EngineError("stopped".into())) } else { Ok(report) };
        }
    }
    if noise.is_none() {
        if let Some(first) = terminal_measurements(program) {
            if let Some(report) = crate::sized_for(program.n_qubits, || sampled(program, kind, cfg, seed, shots, first, stop))? {
                return Ok(report);
            }
        }
    }
    // Each run on the GPU costs several trips to it: with small states the CPU, with
    // the same precision, finishes many runs in that time.
    let kind = if kind == BackendKind::Metal && program.n_qubits < 20 { BackendKind::ExactSoa } else { kind };
    let source = noise.map_or(Noise::None, Noise::Model);
    trajectories(program, kind, cfg, source, seed, shots, max_threads, ram_budget, None, stop)
}

/// Blocks a batch of trajectories is divided into, at most.
const BLOCKS: u64 = 256;
/// Memory each thread may use for the states of runs that wait their turn.
const WAITING: u64 = 96 << 20;

/// Simulates `shots` runs that are not all alike, together while they are (see
/// [`crate::shared`]) and spread over the cores. The runs are divided into blocks and
/// the seed belongs to the block, not to the thread: the same seed gives the same
/// counts on a computer with any number of cores.
///
/// After `until` no more runs are started: the report has the ones there were time for.
#[allow(clippy::too_many_arguments)]
fn trajectories(program: &Program, kind: BackendKind, cfg: &EngineConfig, noise: Noise, seed: u64, shots: u64, max_threads: usize, ram_budget: u64, until: Option<std::time::Instant>, stop: &AtomicBool) -> Result<ShotsReport, EngineError> {
    let bytes = estimate_bytes(kind, program.n_qubits, cfg).max(1);
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    // Large dense states already use all the cores for each gate: there, one thread.
    let alone = kind == BackendKind::Metal || bytes > (8 << 20) && !matches!(kind, BackendKind::Mps | BackendKind::Camps);
    // With `states` states, up to 2^(states − 1) runs can go together (see `shared`).
    let states = (if alone { ram_budget } else { WAITING.min(ram_budget) } / bytes).clamp(1, 24);
    let mut together = 1u64 << (states - 1);
    if until.is_some() {
        // Those that start together end together: few, not to go far beyond the time.
        together = together.min(8);
    }
    // Sharing wants large blocks; spreading the work, many of them.
    let blocks = if alone { shots.div_ceil(together).min(BLOCKS) } else { shots.min(32).max((shots / 64).min(BLOCKS)) };
    let blocks = if until.is_some() { shots.div_ceil(together).min(BLOCKS) } else { blocks };
    let mut threads = if max_threads == 0 { cores } else { max_threads.min(cores) };
    threads = if alone { 1 } else { threads.min((ram_budget / (bytes * states)).max(1) as usize).min(blocks.max(1) as usize) };

    let mut seeds = Rng64::new(seed);
    let plan: Vec<(u64, u64)> = (0..blocks).map(|b| (shots / blocks + u64::from(b < shots % blocks), seeds.next_u64())).collect();
    let next = AtomicUsize::new(0);
    let work = || -> Result<Tally, EngineError> {
        let mut first = create_backend(kind, program.n_qubits, cfg)?;
        let together = if together > 1 && first.fork().is_none() { 1 } else { together };
        let mut walker = Walker::new(program, noise, first, stop);
        while let Some(&(mut left, seed)) = plan.get(next.fetch_add(1, Ordering::Relaxed)) {
            walker.reseed(seed);
            while left > 0 {
                if until.is_some_and(|t| std::time::Instant::now() >= t) {
                    return Ok(walker.finish());
                }
                let count = left.min(together);
                walker.walk(count)?;
                left -= count;
            }
        }
        Ok(walker.finish())
    };
    let parts: Vec<_> = if threads == 1 {
        vec![work()]
    } else {
        std::thread::scope(|scope| {
            // Every core has its own runs: a gate that also shared itself out among
            // all of them would only make the others wait.
            let own = || match rayon::ThreadPoolBuilder::new().num_threads(1).build() {
                Ok(pool) if 2 * threads >= cores => pool.install(work),
                _ => work(),
            };
            let handles: Vec<_> = (0..threads).map(|_| scope.spawn(own)).collect();
            handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err(EngineError("a trajectory panicked".into())))).collect()
        })
    };
    let mut all = Tally { counts: BTreeMap::new(), events: 0, fidelity: 1.0 };
    for part in parts {
        let part = part?;
        all.events += part.events;
        all.fidelity = all.fidelity.min(part.fidelity);
        for (k, v) in part.counts {
            *all.counts.entry(k).or_default() += v;
        }
    }
    Ok(ShotsReport { counts: all.counts, strategy: "trajectories", threads, noise_events: all.events, fidelity: all.fidelity })
}

/// One simulation + K draws. `None` if the backend cannot sample.
fn sampled(program: &Arc<Program>, kind: BackendKind, cfg: &EngineConfig, seed: u64, shots: u64, first: usize, stop: &AtomicBool) -> Result<Option<ShotsReport>, EngineError> {
    let backend = create_backend(kind, program.n_qubits, cfg)?;
    let mut m = Machine::new(Arc::clone(program), backend, Some(seed));
    while m.pc < first {
        if stop.load(Ordering::Relaxed) {
            return Err(EngineError("stopped".into()));
        }
        // A dense backend goes over its whole state for each batch: the longer, the better.
        // The others gain nothing from it, and this way they can be stopped.
        let most = if matches!(kind, BackendKind::Mps | BackendKind::Camps) { 256 } else { usize::MAX };
        if m.exec_batch((first - m.pc).min(most), None)? == 0 {
            m.exec_next()?;
        }
    }
    let mut rng = Rng64::new(seed ^ 0x5EED_5A3B_1E00_0001);
    let mut draws: Vec<f64> = (0..shots).map(|_| rng.next_f64()).collect();
    draws.sort_by(|a, b| a.total_cmp(b));
    let Some(states) = m.backend.sample_basis(&draws) else { return Ok(None) };
    // Each measurement copies a qubit to its classical bit.
    let wiring: Vec<(u32, u32)> = program.ops[first..].iter().filter_map(|o| if let OpKind::Measure { q, c, .. } = o.kind { Some((q, c)) } else { None }).collect();
    let mut counts = BTreeMap::new();
    for basis in states {
        let bits = wiring.iter().fold(0u64, |acc, &(q, c)| (acc & !(1u64 << c)) | (((basis >> q) & 1) << c));
        *counts.entry(bits).or_default() += 1;
    }
    Ok(Some(ShotsReport { counts, strategy: "sampled", threads: 1, noise_events: 0, fidelity: m.backend.fidelity() }))
}

/// What a qubit loses by itself in some time: its energy (T1), which takes it to
/// `|0>`, and its phase (T2).
///
/// It is the exact channel, as a mixture of rare events (falling to `|0>`, or a
/// `Z`) when T2 ≤ T1. When T2 is longer there is no such mixture, and what is
/// left of the energy loss is amplitude damping, which touches the state every time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Decay {
    /// Probability of falling to `|0>`.
    pub fall: f64,
    /// Otherwise, probability of a `Z`.
    pub flip: f64,
    /// Strength of the amplitude damping.
    pub damping: f64,
}

impl Decay {
    pub fn during(seconds: f64, t1: f64, t2: f64) -> Decay {
        // Nothing keeps its phase longer than twice its energy.
        let (t1, t2) = (t1.max(1e-9), t2.max(1e-9).min(2.0 * t1.max(1e-9)));
        let (energy, phase) = ((-seconds / t1).exp(), (-seconds / t2).exp());
        if t2 <= t1 {
            Decay { fall: 1.0 - energy, flip: (1.0 - phase / energy) / 2.0, damping: 0.0 }
        } else {
            // (1 − fall)·(1 − damping) = energy and (1 − fall)·√(1 − damping) = phase.
            Decay { fall: 1.0 - phase * phase / energy, flip: 0.0, damping: 1.0 - (energy / phase).powi(2) }
        }
    }
}

/// Noise specific to ONE program operation: what is needed to mimic a
/// particular device, where each qubit and each coupling has its own error
/// rate.
#[derive(Clone, Debug, Default)]
pub struct SiteNoise {
    /// Before the operation: what time did to each of these qubits.
    pub decay: Vec<(u32, Decay)>,
    /// After the operation: probability that its qubits receive a random
    /// non-identity Pauli (3 options with one qubit, 15 with two).
    pub depolarize: f64,
    /// In a measurement: P(record 1 | outcome 0) and P(record 0 | outcome 1).
    pub flip: [f64; 2],
}

/// Like [`run_shots`], with different noise on each operation
/// (`sites[i]` corresponds to `program.ops[i]`). Always uses trajectories.
/// Another thread can end it with `stop`.
#[allow(clippy::too_many_arguments)]
pub fn run_shots_sites(program: &Arc<Program>, kind: BackendKind, cfg: &EngineConfig, sites: &[SiteNoise], seed: u64, shots: u64, ram_budget: u64, stop: &AtomicBool) -> Result<ShotsReport, EngineError> {
    run_shots_sites_until(program, kind, cfg, sites, seed, shots, ram_budget, None, stop)
}

/// [`run_shots_sites`] with a time limit: no run starts after `until`, so the
/// counts can add up to fewer than `shots`.
#[allow(clippy::too_many_arguments)]
pub fn run_shots_sites_until(program: &Arc<Program>, kind: BackendKind, cfg: &EngineConfig, sites: &[SiteNoise], seed: u64, shots: u64, ram_budget: u64, until: Option<std::time::Instant>, stop: &AtomicBool) -> Result<ShotsReport, EngineError> {
    if sites.len() != program.ops.len() {
        return Err(EngineError(format!("the noise model describes {} operations and the program has {}", sites.len(), program.ops.len())));
    }
    trajectories(program, kind, cfg, Noise::Sites(sites), seed, shots, 0, ram_budget, until, stop)
}
