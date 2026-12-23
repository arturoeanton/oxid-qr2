//! Runs that live the same history are simulated once.
//!
//! With noise, measurements in the middle or a `while`, no two runs need be
//! alike. But they all start alike, and they stay alike until something random
//! tells them apart: a measurement that gives 0 in some and 1 in others, an
//! error that hits one of them. Until then their states are the same state.
//!
//! So instead of one run at a time, a [`Group`] of `count` runs walks through the
//! program with a single state. At every random event, how many of them get
//! each result is drawn (exactly as if each had tossed its own coin), and only
//! if there are different results is the state copied and the group split.
//!
//! * It is never more work than one at a time: `count` runs split at most
//!   `count − 1` times, and a copy costs what starting over does.
//! * It takes little memory: after a split the smaller part goes on and the
//!   larger one waits, so every state that waits has at least as many runs as all
//!   the later ones together. With `count` runs at most `log2(count)` wait.
//!
//! The groups that wait are also how the work is shared among the cores: a thread
//! with nothing to do takes one from another thread (see [`Crew`]). Each group has its
//! own random numbers, seeded by the group it comes from, so the results are the
//! same whoever simulates it.
//!
//! The measurements at the end need no states at all. From there on nothing
//! brings amplitudes together again, so each run draws one basis state, and what
//! is left (more decay, readout errors) happens to its bits.

use crate::machine::{classical_step, cond_holds, pauli_gate, NoiseModel, MAX_MEASUREMENTS, MAX_TICKS};
use crate::rng::Rng64;
use crate::shots::{Decay, SiteNoise};
use crate::{BackendKind, EngineError, StateBackend};
use qr2_lang::math::{mat2_mul, C64};
use qr2_lang::{OpKind, Program};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Instant;

/// Where the errors come from.
#[derive(Clone, Copy)]
pub(crate) enum Noise<'a> {
    None,
    /// The same rates for every gate.
    Model(NoiseModel),
    /// Its own noise for each operation.
    Sites(&'a [SiteNoise]),
}

/// What the runs add up to.
pub(crate) struct Tally {
    pub counts: BTreeMap<u64, u64>,
    pub events: u64,
    pub fidelity: f64,
}

/// What happens to some of the runs of a group at a random event.
#[derive(Clone, Copy, PartialEq)]
enum Act {
    Nothing,
    /// A Pauli on each qubit of the operation: 2 bits per qubit (0 = none, 1 = X, 2 = Y, 3 = Z).
    Errors { op: usize, code: u64 },
    /// A `Z` on this qubit.
    Flip(u32),
    /// The qubit falls to `|0>`; it was in `one`.
    Fall { q: u32, one: bool },
    /// Amplitude damping: the qubit emitted, or it was seen not to.
    Emitted(u32),
    Kept { q: u32, gamma: f64, emits: f64 },
    Measured { op: usize, outcome: u8, seen: u8 },
}

/// Runs with the same past, and therefore with the same state.
struct Group {
    backend: Box<dyn StateBackend>,
    rng: Rng64,
    count: u64,
    pc: usize,
    /// How far into the random events around operation `pc` it is.
    stage: usize,
    clbits: u64,
    vars: Vec<i64>,
    ticks: u64,
    measured: usize,
    /// The results of the last event, still to be told apart: how many runs got each one.
    split: Vec<(u64, Act)>,
}

/// Makes a new state.
pub(crate) type Make<'a> = &'a (dyn Fn() -> Result<Box<dyn StateBackend>, EngineError> + Sync);

/// The runs to make, and what the threads that make them have in common.
pub(crate) struct Crew<'a> {
    program: &'a Program,
    noise: Noise<'a>,
    /// For each operation, the qubits an error after it can fall on.
    places: Vec<Vec<u32>>,
    /// From here on there are only plain measurements.
    tail: usize,
    /// Gates that may wait to be applied together.
    longest: usize,
    fuses: bool,
    stop: &'a AtomicBool,
    /// After this moment no more runs are started.
    until: Option<Instant>,
    make: Make<'a>,
    desk: Mutex<Desk>,
    bell: Condvar,
    /// Threads waiting for work: a hint, to look at the desk only if there are any.
    idle: AtomicUsize,
}

/// Where the threads leave and find work.
struct Desk {
    /// Runs not started yet, how many start together, and where their seeds come from.
    left: u64,
    together: u64,
    seeds: Rng64,
    /// Groups somebody left for whoever has nothing to do.
    waiting: Vec<Group>,
    /// States not in use now.
    spare: Vec<Box<dyn StateBackend>>,
    working: usize,
    idle: usize,
    /// Everything is done, or something failed.
    over: bool,
}

impl<'a> Crew<'a> {
    /// `together` runs start as one group, if the backend can copy its state.
    #[allow(clippy::too_many_arguments)]
    pub fn new(program: &'a Program, noise: Noise<'a>, make: Make<'a>, seed: u64, shots: u64, together: u64, until: Option<Instant>, stop: &'a AtomicBool) -> Result<Self, EngineError> {
        let mut first = make()?;
        let together = if together > 1 && first.fork().is_none() { 1 } else { together.max(1) };
        let ops = &program.ops;
        let noisy = !matches!(noise, Noise::None);
        let places = ops.iter().map(|op| match noise {
            Noise::Model(_) if op.is_unitary() => op.noise_qubits(),
            Noise::Sites(_) if op.is_unitary() => op.qubits(),
            _ => Vec::new(),
        }).collect();
        let plain = |op: &qr2_lang::Op| op.cond.is_none() && matches!(op.kind, OpKind::Measure { reset: false, .. } | OpKind::Breakpoint { .. });
        // Not every backend can draw its basis states: those measure one qubit at a time.
        let draws = first.sample_basis(&[]).is_some();
        let tail = if draws { ops.iter().rposition(|op| !plain(op)).map_or(0, |i| i + 1) } else { usize::MAX };
        let kind = first.kind();
        let dense = matches!(kind, BackendKind::ExactSoa | BackendKind::HybridOracle | BackendKind::Metal | BackendKind::BlockFp16);
        Ok(Crew {
            program,
            noise,
            places,
            tail,
            // A dense state goes through memory once per batch: the longer, the better.
            // The others gain nothing from it, and this way they can be stopped.
            longest: if !dense { 64 } else if program.n_qubits < 20 { 4096 } else { 256 },
            // In a matrix product state every two-qubit gate is a decomposition: `cnot, rz,
            // cnot` as one gate is one instead of two, and is truncated once.
            fuses: noisy && (dense && program.n_qubits >= crate::pairs::MIN_QUBITS || kind == BackendKind::Mps),
            stop,
            until,
            make,
            desk: Mutex::new(Desk { left: shots, together, seeds: Rng64::new(seed), waiting: Vec::new(), spare: vec![first], working: 0, idle: 0, over: false }),
            bell: Condvar::new(),
            idle: AtomicUsize::new(0),
        })
    }

    /// One thread's share of the work, until there is none left. All the threads call it.
    pub fn work(&self) -> Result<Tally, EngineError> {
        /// If this thread fails, the others must not wait for it.
        struct Leaving<'c, 'a>(&'c Crew<'a>, bool);
        impl Drop for Leaving<'_, '_> {
            fn drop(&mut self) {
                if !self.1 {
                    self.0.desk().over = true;
                    self.0.bell.notify_all();
                }
            }
        }
        let mut leaving = Leaving(self, false);
        let mut walker = Walker { crew: self, waiting: Vec::new(), spare: Vec::new(), tally: Tally { counts: BTreeMap::new(), events: 0, fidelity: 1.0 } };
        while let Some(group) = self.take()? {
            walker.walk(group)?;
            let mut desk = self.desk();
            desk.working -= 1;
            if desk.working == 0 && desk.idle > 0 {
                self.bell.notify_all();
            }
        }
        leaving.1 = true;
        Ok(walker.tally)
    }

    fn desk(&self) -> MutexGuard<'_, Desk> {
        self.desk.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Something to do, waiting for it if others may still leave some. `None` at the end.
    fn take(&self) -> Result<Option<Group>, EngineError> {
        let mut desk = self.desk();
        loop {
            if desk.over {
                return Ok(None);
            }
            if let Some(group) = desk.waiting.pop() {
                desk.working += 1;
                return Ok(Some(group));
            }
            if self.until.is_some_and(|t| Instant::now() >= t) {
                desk.left = 0;
            }
            if desk.left > 0 {
                let count = desk.left.min(desk.together);
                desk.left -= count;
                let rng = Rng64::new(desk.seeds.next_u64());
                desk.working += 1;
                let spare = desk.spare.pop();
                drop(desk);
                let mut backend = match spare {
                    Some(used) => used,
                    None => (self.make)()?,
                };
                backend.reset();
                return Ok(Some(Group { backend, rng, count, pc: 0, stage: 0, clbits: 0, vars: vec![0; self.program.n_slots], ticks: 0, measured: 0, split: Vec::new() }));
            }
            if desk.working == 0 {
                return Ok(None);
            }
            desk.idle += 1;
            self.idle.store(desk.idle, Ordering::Relaxed);
            desk = self.bell.wait(desk).unwrap_or_else(|e| e.into_inner());
            desk.idle -= 1;
            self.idle.store(desk.idle, Ordering::Relaxed);
        }
    }

    /// Leaves the group that has waited the longest, which is the largest, if somebody
    /// has nothing to do.
    fn share(&self, waiting: &mut Vec<Group>) {
        if self.idle.load(Ordering::Relaxed) == 0 || waiting.is_empty() {
            return;
        }
        let mut desk = self.desk();
        if desk.idle > desk.waiting.len() {
            desk.waiting.push(waiting.remove(0));
            self.bell.notify_one();
        }
    }

    /// P(record 1 | outcome 0) and P(record 0 | outcome 1).
    fn readout(&self, op: usize) -> [f64; 2] {
        match self.noise {
            Noise::None => [0.0; 2],
            Noise::Model(m) => [m.readout; 2],
            Noise::Sites(sites) => sites[op].flip,
        }
    }
}

/// What a thread needs to simulate groups.
struct Walker<'c, 'a> {
    crew: &'c Crew<'a>,
    /// Groups that this thread left for later.
    waiting: Vec<Group>,
    /// States this thread has just used: they are still in its cache.
    spare: Vec<Box<dyn StateBackend>>,
    tally: Tally,
}

impl<'a> Walker<'_, 'a> {
    /// Takes a group to the end of the program, with all the ones it splits into
    /// except those that other threads take.
    fn walk(&mut self, group: Group) -> Result<(), EngineError> {
        self.waiting.push(group);
        while let Some(mut group) = self.waiting.pop() {
            loop {
                if group.split.len() > 1 {
                    let (small, large) = self.divide(group)?;
                    self.waiting.push(large);
                    group = small;
                    continue;
                }
                if self.advance(&mut group)? {
                    break;
                }
            }
            self.tally.fidelity = self.tally.fidelity.min(group.backend.fidelity());
            // A few for this thread; the rest, for any: the ones that take groups from
            // others would pile up states that the others are missing.
            if self.spare.len() < 2 {
                self.spare.push(group.backend);
            } else {
                self.crew.desk().spare.push(group.backend);
            }
        }
        Ok(())
    }

    /// Splits a group in two, the smaller one first.
    fn divide(&mut self, mut group: Group) -> Result<(Group, Group), EngineError> {
        // The most common result on one side; the others, on the other one.
        let most = (0..group.split.len()).max_by_key(|&i| group.split[i].0).unwrap_or(0);
        let one = vec![group.split.swap_remove(most)];
        let others = std::mem::take(&mut group.split);
        let count = others.iter().map(|(n, _)| n).sum();
        let mut spare = self.spare.pop().or_else(|| self.crew.desk().spare.pop());
        if !spare.as_mut().is_some_and(|s| s.copy_from(&mut *group.backend)) {
            spare = group.backend.fork();
        }
        let backend = spare.ok_or_else(|| EngineError("this backend cannot copy its state".into()))?;
        // The new group gets its own random numbers, whoever simulates it.
        let rng = Rng64::new(group.rng.next_u64());
        let rest = Group { backend, rng, count, split: others, vars: group.vars.clone(), ..group };
        let main = Group { count: one[0].0, split: one, ..group };
        Ok(if rest.count <= main.count { (rest, main) } else { (main, rest) })
    }

    /// Goes on until the runs of the group differ, or end (`true`).
    fn advance(&mut self, g: &mut Group) -> Result<bool, EngineError> {
        let program = self.crew.program;
        let ops = &program.ops;
        let mut batch: Vec<Gate<'a>> = Vec::new();
        let mut since_look = 0;
        loop {
            // Here and not only after a split: a run that is already alone has none.
            self.crew.share(&mut self.waiting);
            if g.split.len() > 1 {
                return Ok(false);
            }
            // A result that all the runs share does not split them.
            if let Some((_, act)) = g.split.pop() {
                self.act(g, act, &mut batch)?;
            }
            if batch.len() >= self.crew.longest {
                self.flush(g, &mut batch)?;
            }
            since_look += 1;
            if batch.is_empty() || since_look >= 4096 {
                since_look = 0;
                if self.crew.stop.load(Ordering::Relaxed) {
                    return Err(EngineError("stopped".into()));
                }
            }
            if g.pc >= self.crew.tail && g.stage == 0 {
                self.flush(g, &mut batch)?;
                if self.draw_the_end(g) {
                    return Ok(true);
                }
            }
            let at = g.pc;
            let Some(op) = ops.get(at) else {
                *self.tally.counts.entry(g.clbits).or_default() += g.count;
                return Ok(true);
            };
            let decays: &[(u32, Decay)] = if let Noise::Sites(sites) = self.crew.noise { &sites[at].decay } else { &[] };

            // 1. What time did to the qubits before the operation: two events each.
            if g.stage < 2 * decays.len() {
                let (q, d) = decays[g.stage / 2];
                let damping = g.stage % 2 == 1;
                g.stage += 1;
                if damping {
                    if d.damping > 0.0 {
                        self.damp(g, q, d.damping, &mut batch)?;
                    }
                    continue;
                }
                let falls = hits(&mut g.rng, g.count, d.fall);
                let flips = hits(&mut g.rng, g.count - falls, d.flip);
                if falls + flips == 0 {
                    continue;
                }
                self.tally.events += falls + flips;
                let mut ones = 0;
                if falls > 0 {
                    self.flush(g, &mut batch)?;
                    let p = g.backend.prob_one(q as usize);
                    ones = hits(&mut g.rng, falls, p);
                }
                self.tell_apart(g, &mut batch, [(g.count - falls - flips, Act::Nothing), (flips, Act::Flip(q)), (ones, Act::Fall { q, one: true }), (falls - ones, Act::Fall { q, one: false })])?;
                continue;
            }

            // 2. The operation.
            let after = g.stage.wrapping_sub(2 * decays.len());
            if after == 0 {
                if g.ticks >= MAX_TICKS {
                    return Err(EngineError(format!("the run exceeded {MAX_TICKS} operations: probably a `while` that never ends")));
                }
                g.ticks += 1;
                if !cond_holds(&op.cond, g.clbits) || matches!(op.kind, OpKind::Breakpoint { .. }) {
                    (g.pc, g.stage) = (at + 1, 0);
                    continue;
                }
                if op.is_classical() {
                    let next = classical_step(op, at, &mut g.clbits, &mut g.vars).map_err(|msg| EngineError(format!("line {}: {msg}", op.line)))?;
                    (g.pc, g.stage) = (next, 0);
                    continue;
                }
                if let OpKind::Measure { q, .. } = op.kind {
                    (g.pc, g.stage) = (at + 1, 0);
                    if g.measured >= MAX_MEASUREMENTS {
                        return Err(EngineError(format!("the run exceeded {MAX_MEASUREMENTS} measurements: probably a `while` that never ends")));
                    }
                    g.measured += 1;
                    self.flush(g, &mut batch)?;
                    let p = g.backend.prob_one(q as usize);
                    let ones = hits(&mut g.rng, g.count, p);
                    let flip = self.crew.readout(at);
                    let wrong = [hits(&mut g.rng, g.count - ones, flip[0]), hits(&mut g.rng, ones, flip[1])];
                    self.tally.events += wrong[0] + wrong[1];
                    let result = |outcome, seen| Act::Measured { op: at, outcome, seen };
                    self.tell_apart(g, &mut batch, [(g.count - ones - wrong[0], result(0, 0)), (wrong[0], result(0, 1)), (ones - wrong[1], result(1, 1)), (wrong[1], result(1, 0))])?;
                    continue;
                }
                push(&mut batch, Gate::Op(&op.kind));
                g.stage += 1;
                continue;
            }

            // 3. The errors after a gate.
            let qubits = &self.crew.places[at];
            let (p, trials, codes, gamma) = match self.crew.noise {
                Noise::None => (0.0, 0, 0, 0.0),
                Noise::Model(m) => (if qubits.len() == 1 { m.p1 } else { m.p2 }, if (if qubits.len() == 1 { m.p1 } else { m.p2 }) > 0.0 { qubits.len() } else { 0 }, 3, m.damping),
                // One error for the whole gate, on any of its qubits but never on none.
                Noise::Sites(sites) => (sites[at].depolarize, 1, (1u64 << (2 * qubits.len().min(31))) - 1, 0.0),
            };
            let damped = if gamma > 0.0 { qubits.len() } else { 0 };
            let event = after - 1;
            if event >= trials + damped {
                (g.pc, g.stage) = (at + 1, 0);
                continue;
            }
            g.stage += 1;
            if event >= trials {
                let q = qubits[event - trials];
                self.damp(g, q, gamma, &mut batch)?;
                continue;
            }
            let failed = hits(&mut g.rng, g.count, p);
            if failed == 0 {
                continue;
            }
            self.tally.events += failed;
            let mut parts = vec![(g.count - failed, Act::Nothing)];
            let shift = if matches!(self.crew.noise, Noise::Model(_)) { 2 * event as u32 } else { 0 };
            for _ in 0..failed {
                let act = Act::Errors { op: at, code: (1 + g.rng.next_u64() % codes) << shift };
                match parts.iter_mut().find(|(_, a)| *a == act) {
                    Some((n, _)) => *n += 1,
                    None => parts.push((1, act)),
                }
            }
            self.tell_apart(g, &mut batch, parts)?;
        }
    }

    /// Leaves the results of an event to be split, with the state up to date if there is more than one.
    fn tell_apart(&mut self, g: &mut Group, batch: &mut Vec<Gate<'a>>, parts: impl IntoIterator<Item = (u64, Act)>) -> Result<(), EngineError> {
        g.split.extend(parts.into_iter().filter(|(n, _)| *n > 0));
        if g.split.len() > 1 {
            self.flush(g, batch)?;
        }
        Ok(())
    }

    fn damp(&mut self, g: &mut Group, q: u32, gamma: f64, batch: &mut Vec<Gate<'a>>) -> Result<(), EngineError> {
        self.flush(g, batch)?;
        let emits = gamma * g.backend.prob_one(q as usize);
        if emits > 0.0 {
            let emitted = hits(&mut g.rng, g.count, emits);
            self.tally.events += emitted;
            self.tell_apart(g, batch, [(g.count - emitted, Act::Kept { q, gamma, emits }), (emitted, Act::Emitted(q))])?;
        }
        Ok(())
    }

    /// Does to the state what happened to all the runs of the group.
    fn act(&mut self, g: &mut Group, act: Act, batch: &mut Vec<Gate<'a>>) -> Result<(), EngineError> {
        let x = |q: u32| Gate::Own(pauli_gate(q, 0));
        match act {
            Act::Nothing => {}
            Act::Flip(q) => push(batch, Gate::Own(pauli_gate(q, 2))),
            Act::Errors { op, code } => {
                for (k, &q) in self.crew.places[op].iter().take(31).enumerate() {
                    if let which @ 1..=3 = (code >> (2 * k) & 3) as u8 {
                        push(batch, Gate::Own(pauli_gate(q, which - 1)));
                    }
                }
            }
            Act::Fall { q, one } => {
                self.flush(g, batch)?;
                g.backend.collapse(q as usize, one as u8);
                if one {
                    push(batch, x(q));
                }
                // What fell to |0> has nothing left to lose.
                g.stage += 1;
            }
            Act::Emitted(q) => {
                self.flush(g, batch)?;
                g.backend.collapse(q as usize, 1);
                push(batch, x(q));
            }
            Act::Kept { q, gamma, emits } => {
                let norm = (1.0 - emits).sqrt();
                let keep = |a: f64| C64::new(a / norm, 0.0);
                push(batch, Gate::Own(OpKind::Gate { name: "damp", m: [[keep(1.0), C64::ZERO], [C64::ZERO, keep((1.0 - gamma).sqrt())]], target: q, controls: vec![] }));
            }
            Act::Measured { op, outcome, seen } => {
                let OpKind::Measure { q, c, reset } = self.crew.program.ops[op].kind else { return Ok(()) };
                self.flush(g, batch)?;
                g.backend.collapse(q as usize, outcome);
                if reset && outcome == 1 {
                    push(batch, x(q));
                }
                g.clbits = g.clbits & !(1u64 << c) | (seen as u64) << c;
            }
        }
        Ok(())
    }

    fn flush(&mut self, g: &mut Group, batch: &mut Vec<Gate<'a>>) -> Result<(), EngineError> {
        if batch.is_empty() {
            return Ok(());
        }
        let ops: Vec<&OpKind> = batch.iter().map(Gate::kind).collect();
        // Noisy programs are compiled without fusion, because every gate can fail:
        // between two errors, the dense backends are better off fusing.
        if self.crew.fuses && ops.len() > 1 {
            let fused = crate::pairs::fuse(&ops, self.crew.program.n_qubits);
            g.backend.apply_batch(&fused.iter().collect::<Vec<_>>())?;
        } else {
            g.backend.apply_batch(&ops)?;
        }
        batch.clear();
        Ok(())
    }

    /// The measurements at the end: a basis state for each run, and what happens to
    /// its bits. `false` if the backend cannot draw them.
    fn draw_the_end(&mut self, g: &mut Group) -> bool {
        let ops = &self.crew.program.ops[g.pc..];
        if ops.is_empty() {
            return false;
        }
        let draws = g.rng.sorted_f64(g.count as usize);
        let Some(states) = g.backend.sample_basis(&draws) else { return false };
        let quiet = match self.crew.noise {
            Noise::None => true,
            Noise::Model(m) => m.readout <= 0.0,
            Noise::Sites(sites) => sites[g.pc..].iter().all(|s| s.decay.is_empty() && s.flip == [0.0; 2]),
        };
        if quiet {
            count_states(&states, &wiring(ops), g.clbits, &mut self.tally.counts);
            return true;
        }
        for mut basis in states {
            let mut clbits = g.clbits;
            for (i, op) in ops.iter().enumerate() {
                if let Noise::Sites(sites) = self.crew.noise {
                    for &(q, d) in &sites[g.pc + i].decay {
                        let r = g.rng.next_f64();
                        if r < d.fall {
                            basis &= !(1 << q);
                            self.tally.events += 1;
                        } else if r < d.fall + (1.0 - d.fall) * d.flip {
                            // A phase: the measurement does not see it.
                            self.tally.events += 1;
                        }
                        if d.damping > 0.0 && r >= d.fall && basis >> q & 1 == 1 && g.rng.next_f64() < d.damping {
                            basis &= !(1 << q);
                            self.tally.events += 1;
                        }
                    }
                }
                if let OpKind::Measure { q, c, .. } = op.kind {
                    let mut seen = basis >> q & 1;
                    let flip = self.crew.readout(g.pc + i)[seen as usize];
                    if flip > 0.0 && g.rng.next_f64() < flip {
                        seen ^= 1;
                        self.tally.events += 1;
                    }
                    clbits = clbits & !(1u64 << c) | seen << c;
                }
            }
            *self.tally.counts.entry(clbits).or_default() += 1;
        }
        true
    }
}

/// What each measurement copies: from which qubit to which classical bit.
pub(crate) fn wiring(ops: &[qr2_lang::Op]) -> Vec<(u32, u32)> {
    ops.iter().filter_map(|o| if let OpKind::Measure { q, c, .. } = o.kind { Some((q, c)) } else { None }).collect()
}

/// Counts what the measurements in `wiring` record in each of these basis states,
/// over the classical bits there were. The states come in order: equal ones, together.
pub(crate) fn count_states(states: &[u64], wiring: &[(u32, u32)], clbits: u64, counts: &mut BTreeMap<u64, u64>) {
    for same in states.chunk_by(|a, b| a == b) {
        let bits = wiring.iter().fold(clbits, |acc, &(q, c)| (acc & !(1u64 << c)) | (((same[0] >> q) & 1) << c));
        *counts.entry(bits).or_default() += same.len() as u64;
    }
}

/// A gate waiting to be applied.
enum Gate<'a> {
    Op(&'a OpKind),
    Own(OpKind),
}

impl Gate<'_> {
    fn kind(&self) -> &OpKind {
        match self {
            Gate::Op(k) => k,
            Gate::Own(k) => k,
        }
    }
}

/// Adds a gate; one-qubit gates in a row on the same qubit become a single one.
fn push<'a>(batch: &mut Vec<Gate<'a>>, gate: Gate<'a>) {
    let free = |kind: &OpKind| match kind {
        OpKind::Gate { m, target, controls, .. } if controls.is_empty() => Some((*m, *target)),
        _ => None,
    };
    if let (Some((m, q)), Some((before, last))) = (free(gate.kind()), batch.last().and_then(|g| free(g.kind()))) {
        if q == last {
            // `before` is applied first: the product is m · before.
            batch.pop();
            batch.push(Gate::Own(OpKind::Gate { name: "u", m: mat2_mul(&m, &before), target: q, controls: Vec::new() }));
            return;
        }
    }
    batch.push(gate);
}

/// How many of `n` independent tries with probability `p` succeed.
fn hits(rng: &mut Rng64, n: u64, p: f64) -> u64 {
    if n == 0 || p <= 0.0 {
        return 0;
    }
    if p >= 1.0 {
        return n;
    }
    if n < 8 || (0.1..=0.9).contains(&p) {
        return (0..n).filter(|_| rng.next_f64() < p).count() as u64;
    }
    if p > 0.9 {
        return n - hits(rng, n, 1.0 - p);
    }
    // Rare: jump from one success to the next.
    let (each, mut at, mut found) = ((-p).ln_1p(), 0.0, 0);
    loop {
        at += ((1.0 - rng.next_f64()).ln() / each).floor() + 1.0;
        if at > n as f64 {
            return found;
        }
        found += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mean and variance of the binomial, on the three ways of drawing it.
    #[test]
    fn hits_follow_the_binomial() {
        let mut rng = Rng64::new(3);
        for (n, p) in [(1, 0.3), (5, 0.02), (40, 0.01), (1000, 0.003), (300, 0.5), (200, 0.97), (50, 0.0999)] {
            let rounds = 40_000;
            let (mut sum, mut squares) = (0.0, 0.0);
            for _ in 0..rounds {
                let k = hits(&mut rng, n, p) as f64;
                assert!(k <= n as f64);
                sum += k;
                squares += k * k;
            }
            let (mean, var) = (sum / rounds as f64, n as f64 * p * (1.0 - p));
            assert!((mean - n as f64 * p).abs() < 5.0 * (var / rounds as f64).sqrt(), "n = {n}, p = {p}: mean {mean}");
            let seen = squares / rounds as f64 - mean * mean;
            assert!((seen / var - 1.0).abs() < 0.06, "n = {n}, p = {p}: variance {seen} instead of {var}");
        }
        assert_eq!((hits(&mut rng, 9, 0.0), hits(&mut rng, 9, 1.0), hits(&mut rng, 0, 0.5)), (0, 9, 0));
    }
}
