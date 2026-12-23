//! QBC bytecode executor: the hybrid classical-quantum "processor".
//!
//! The backend only knows how to apply unitaries and collapse; everything
//! classical lives here: program counter, register of measured bits,
//! `if (c == v)` conditions, breakpoints, and the Born rule that picks the
//! outcome of a measurement.

use crate::rng::Rng64;
use crate::{BackendKind, CpuSoaBackend, EngineError, HybridOracleBackend, MpsSvdBackend, StateBackend};
use qr2_lang::math::{gate_x, mat2_mul, C64};
use qr2_lang::{Cond, OpKind, Program};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// An ordinary operation was executed.
    Advanced,
    Breakpoint { msg: String, line: u32 },
    Measured { qubit: u32, clbit: u32, outcome: u8 },
    Finished,
}

/// Is the Metal GPU available? (always `false` outside macOS)
pub fn metal_available() -> bool {
    #[cfg(target_os = "macos")]
    {
        crate::MetalZeroCopyBackend::available()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Engine parameters that can be adjusted live from the UI.
#[derive(Clone, Copy, Debug)]
pub struct EngineConfig {
    /// Maximum bond dimension (MPS / CAMPS).
    pub chi_max: usize,
    /// Relative weight `λ²/Σλ²` below which the SVD truncates.
    pub svd_cutoff: f64,
    /// log2 of the cache-blocking tile, in amplitudes (0 = off).
    /// 19 ≈ 4 MB, 21 ≈ 16 MB (8 bytes per amplitude).
    pub tile_bits: usize,
    /// MPS in CAMPS mode: Cliffords are absorbed into a tableau.
    pub camps: bool,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig { chi_max: 64, svd_cutoff: 1e-12, tile_bits: crate::sweep::AUTO, camps: false }
    }
}

/// Bytes a backend will allocate for `n` qubits, **before** allocating them.
/// This is what the IDE's "RAM Guard" queries (`2^n × bytes per amplitude` for
/// the dense ones; worst-case bounds for MPS and tableau). Saturates at `u64::MAX`.
pub fn estimate_bytes(kind: BackendKind, n: usize, cfg: &EngineConfig) -> u64 {
    let amps = |bytes_per_amp: u64| if n >= 60 { u64::MAX } else { (1u64 << n).saturating_mul(bytes_per_amp) };
    let n64 = n as u64;
    let tableau = 2 * (2 * n64 + 1) * n64.div_ceil(64) * 8;
    // Each MPS tensor is at most χ × 2 × χ f64 complexes, and χ never exceeds 2^(n/2).
    let chi = (cfg.chi_max as u64).min(1u64 << (n / 2).min(32));
    let mps = chi.saturating_mul(chi).saturating_mul(32).saturating_mul(n64);
    match kind {
        BackendKind::ExactSoa | BackendKind::Metal => amps(8),
        // The oracle permutes out of place: it needs a second statevector.
        BackendKind::HybridOracle => amps(16),
        // 2 × f16 per amplitude + one `scale: f32` every 256.
        BackendKind::BlockFp16 => amps(4).saturating_add(amps(4) / 256),
        BackendKind::Mps if !cfg.camps => mps,
        BackendKind::Mps | BackendKind::Camps => mps.saturating_add(tableau),
        BackendKind::Clifford => tableau,
    }
}

pub fn create_backend(kind: BackendKind, n_qubits: usize, cfg: &EngineConfig) -> Result<Box<dyn StateBackend>, EngineError> {
    Ok(match kind {
        BackendKind::ExactSoa => Box::new(CpuSoaBackend::new(n_qubits, cfg.tile_bits)?),
        BackendKind::HybridOracle => Box::new(HybridOracleBackend::new(n_qubits, cfg.tile_bits)?),
        BackendKind::Mps if !cfg.camps => Box::new(MpsSvdBackend::new(n_qubits, cfg.chi_max, cfg.svd_cutoff)?),
        BackendKind::Mps | BackendKind::Camps => Box::new(crate::CampsBackend::new(n_qubits, cfg.chi_max, cfg.svd_cutoff)?),
        BackendKind::Clifford => Box::new(crate::CliffordTableauBackend::new(n_qubits)?),
        BackendKind::BlockFp16 => Box::new(crate::BlockFp16Backend::new(n_qubits)?),
        #[cfg(target_os = "macos")]
        BackendKind::Metal => Box::new(crate::MetalZeroCopyBackend::new(n_qubits)?),
        #[cfg(not(target_os = "macos"))]
        other => return Err(EngineError(format!("backend {other:?} not available on this platform"))),
    })
}

fn cond_holds(cond: &Option<Cond>, clbits: u64) -> bool {
    cond.as_ref().is_none_or(|c| c.bits.iter().enumerate().fold(0u64, |v, (i, &b)| v | ((clbits >> b) & 1) << i) == c.value)
}

/// Executes one operation of the **classical** machine (a control-flow marker
/// or an assignment) and returns the next program counter.
///
/// It is a pure function of the classical state: real execution uses it, and
/// so does the debugger, which walks through it as a "dry run" to find out
/// which path the program took without simulating the qubits again.
fn classical_step(op: &qr2_lang::Op, pc: usize, clbits: &mut u64, vars: &mut [i64]) -> Result<usize, String> {
    use qr2_lang::{Dest, Flow};
    match &op.kind {
        OpKind::Flow { kind, cond, target, .. } => {
            let holds = match cond {
                Some(c) => c.eval(*clbits, vars)? != 0,
                None => true,
            };
            Ok(match kind {
                // False condition: jump past the closing marker.
                Flow::While | Flow::If if !holds => *target as usize + 1,
                Flow::While | Flow::If | Flow::EndIf => pc + 1,
                // End of the body: evaluate the condition again.
                Flow::EndWhile => *target as usize,
                // End of the true branch: skip the `else` branch.
                Flow::Else => *target as usize + 1,
            })
        }
        OpKind::Assign { dest, value } => {
            let v = value.eval(*clbits, vars)?;
            match dest {
                Dest::Var(slot) => vars[*slot as usize] = v,
                Dest::Elem { base, len, index } => {
                    let i = index.eval(*clbits, vars)?;
                    if i < 0 || i >= *len as i64 {
                        return Err(format!("index {i} out of range (the array has {len} elements)"));
                    }
                    vars[*base as usize + i as usize] = v;
                }
                Dest::Bits { start, size } => {
                    let mask = if *size >= 64 { u64::MAX } else { (1u64 << size) - 1 };
                    *clbits = (*clbits & !(mask << start)) | ((v as u64 & mask) << start);
                }
            }
            Ok(pc + 1)
        }
        _ => Ok(pc + 1),
    }
}

pub struct Machine {
    pub program: Arc<Program>,
    pub backend: Box<dyn StateBackend>,
    /// Index of the next operation to execute.
    pub pc: usize,
    /// Classical bits (bit `i` = clbit `i`).
    pub clbits: u64,
    /// Classical runtime memory: the program's `int` variables.
    pub vars: Vec<i64>,
    /// Source line of the last executed operation (0 = none).
    pub last_line: u32,
    /// Operations executed since creation (to measure throughput).
    pub ops_done: u64,
    /// Operations consumed in THIS run. Without loops it matches `pc`; with a
    /// `while`, `pc` goes back and `ticks` does not. It is the "clock" of the
    /// backwards debugger.
    pub ticks: u64,
    rng: Rng64,
    /// State of the generator at the start of this run (see [`Machine::rewind_to`]).
    rng0: Rng64,
    /// Journal of this run's collapses, in order: the only part of an execution
    /// that cannot be computed again.
    journal: Vec<Recorded>,
    /// When repeating a run: the collapses that must come out the same as before.
    forced: std::collections::VecDeque<Recorded>,
    /// Active noise model (`None` = ideal simulation).
    noise: Option<NoiseModel>,
    /// Separate generator for the noise: this way errors do not shift the sequence
    /// of the measurements, and rewinding repeats exactly the same ones.
    noise_rng: Rng64,
    noise_rng0: Rng64,
    /// Errors injected in this run (gates + readouts).
    pub noise_events: u64,
}

/// Noise model based on **quantum trajectories**.
///
/// A real device does not apply `U`: it applies `U` and, every so often, an
/// error. The exact description is a density matrix (2^n × 2^n: twice the
/// qubits in memory). The alternative used by large simulators is to *draw*:
/// after each gate a biased coin is tossed and, if it comes up, one specific
/// error is applied. Each run is one possible "trajectory"; the average of many
/// reproduces the density matrix. It costs no extra memory and works the same
/// on every backend.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoiseModel {
    /// Depolarization after a 1-qubit gate: with this probability the qubit
    /// receives a random X, Y or Z.
    pub p1: f64,
    /// Same, for each qubit of a gate on 2 or more qubits (the noisiest ones).
    pub p2: f64,
    /// Readout error: probability of recording the opposite of the measured bit.
    pub readout: f64,
    /// Amplitude damping: probability that a qubit in `|1>` decays to `|0>`
    /// during a gate that touches it (`1 − e^(−t/T1)` for a gate that lasts `t`).
    pub damping: f64,
}

impl NoiseModel {
    pub fn is_ideal(&self) -> bool {
        self.p1 <= 0.0 && self.p2 <= 0.0 && self.readout <= 0.0 && self.damping <= 0.0
    }

    /// Decay is not a Pauli error: the backends that only follow Clifford
    /// circuits cannot represent the state it leaves.
    pub fn check_backend(&self, kind: BackendKind) -> Result<(), EngineError> {
        if self.damping > 0.0 && matches!(kind, BackendKind::Clifford | BackendKind::Camps) {
            return Err(EngineError("Amplitude damping does not work on the Clifford and CAMPS backends, because decay is not a Clifford operation. Set it to 0 or choose another backend, such as CPU SoA or MPS.".into()));
        }
        Ok(())
    }
}

/// Error number `which` (0 = X, 1 = Y, 2 = Z) on qubit `q`.
fn pauli_gate(q: u32, which: u8) -> OpKind {
    let (name, m) = match which {
        0 => ("x", gate_x()),
        1 => ("y", qr2_lang::math::gate_y()),
        _ => ("z", qr2_lang::math::gate_z()),
    };
    OpKind::Gate { name, m, target: q, controls: vec![] }
}

/// A collapse that already happened: a program measurement or a user click.
#[derive(Clone, Copy, Debug)]
struct Recorded {
    /// Value of `ticks` right before the collapse.
    tick: u64,
    q: u32,
    /// Physical outcome (what the state collapsed to).
    outcome: u8,
    /// What was recorded in the classical bit (differs if there was a readout error).
    seen: u8,
    reset: bool,
    manual: bool,
}

/// Cap on the operations of a run without pauses: cuts off infinite loops.
pub const MAX_TICKS: u64 = 2_000_000_000;
/// Same for the measurements: each one is remembered, to be able to go back.
pub const MAX_MEASUREMENTS: usize = 20_000_000;

impl Machine {
    pub fn new(program: Arc<Program>, backend: Box<dyn StateBackend>, seed: Option<u64>) -> Self {
        let rng = seed.map(Rng64::new).unwrap_or_else(Rng64::from_entropy);
        let vars = vec![0; program.n_slots];
        Machine { program, backend, pc: 0, clbits: 0, vars, last_line: 0, ops_done: 0, ticks: 0, rng0: rng.clone(), noise: None, noise_rng0: Rng64::new(rng.clone().next_u64()), noise_rng: Rng64::new(rng.clone().next_u64()), noise_events: 0, rng, journal: Vec::new(), forced: Default::default() }
    }

    /// The same generators that a new machine with this seed would have.
    /// Takes effect on the next [`Machine::reset`].
    pub(crate) fn reseed(&mut self, seed: u64) {
        self.rng = Rng64::new(seed);
        self.noise_rng = Rng64::new(self.rng.clone().next_u64());
    }

    /// Returns the whole state (quantum and classical) to the beginning.
    fn clear(&mut self) {
        self.backend.reset();
        self.pc = 0;
        self.clbits = 0;
        self.vars.iter_mut().for_each(|v| *v = 0);
        self.last_line = 0;
        self.ticks = 0;
        self.noise_events = 0;
    }

    /// Enables (or disables, with `None`) the noise model. Every gate is a place
    /// where an error can occur; as long as the draw yields none, gates keep
    /// being executed in batches (see
    /// `exec_batch`).
    pub fn set_noise(&mut self, noise: Option<NoiseModel>) {
        self.noise = noise.filter(|n| !n.is_ideal());
    }

    pub fn noise(&self) -> Option<NoiseModel> {
        self.noise
    }

    /// Draws a depolarization error on each qubit the gate touched. Returns the
    /// ones that came up: (qubit, 0 = X · 1 = Y · 2 = Z).
    /// The order of the draws is always the same, whether gates are executed one
    /// at a time or in batches: same seed, same errors.
    fn draw_errors(&mut self, qubits: &[u32]) -> Vec<(u32, u8)> {
        let Some(noise) = self.noise else { return Vec::new() };
        let p = if qubits.len() == 1 { noise.p1 } else { noise.p2 };
        let mut out = Vec::new();
        if p <= 0.0 {
            return out;
        }
        for &q in qubits {
            if self.noise_rng.next_f64() < p {
                out.push((q, (self.noise_rng.next_u64() % 3) as u8));
            }
        }
        out
    }

    fn apply_errors(&mut self, errors: &[(u32, u8)]) -> Result<(), EngineError> {
        for &(q, pauli) in errors {
            self.backend.apply(&pauli_gate(q, pauli))?;
            self.noise_events += 1;
        }
        Ok(())
    }

    fn inject(&mut self, qubits: &[u32]) -> Result<(), EngineError> {
        let errors = self.draw_errors(qubits);
        self.apply_errors(&errors)?;
        self.damp(qubits)
    }

    /// Amplitude damping on each of `qubits`, as a quantum trajectory. The
    /// qubit emits (and falls to `|0>`) with probability `γ·P(1)`. If it does
    /// not, the state changes too: seeing no emission makes `|1>` less likely,
    /// so its amplitude shrinks by `√(1−γ)` and everything is renormalized.
    fn damp(&mut self, qubits: &[u32]) -> Result<(), EngineError> {
        let gamma = self.noise.map_or(0.0, |n| n.damping);
        if gamma <= 0.0 {
            return Ok(());
        }
        for &q in qubits {
            // Always one draw, so that the sequence does not depend on the state.
            let draw = self.noise_rng.next_f64();
            self.noise_events += u64::from(self.damp_one(q, gamma, draw)?);
        }
        Ok(())
    }

    /// Amplitude damping of one qubit, with its `draw`. `true` if it emitted.
    pub(crate) fn damp_one(&mut self, q: u32, gamma: f64, draw: f64) -> Result<bool, EngineError> {
        let emits = gamma * self.backend.prob_one(q as usize);
        if emits <= 0.0 {
            return Ok(false);
        }
        let (name, m) = if draw < emits {
            self.backend.collapse(q as usize, 1);
            ("x", gate_x())
        } else {
            let norm = (1.0 - emits).sqrt();
            let keep = |a: f64| C64::new(a / norm, 0.0);
            ("damp", [[keep(1.0), C64::ZERO], [C64::ZERO, keep((1.0 - gamma).sqrt())]])
        };
        self.backend.apply(&OpKind::Gate { name, m, target: q, controls: vec![] })?;
        Ok(draw < emits)
    }

    /// The qubit falls to `|0>`, whatever it was, and nobody records what it was.
    pub(crate) fn fall(&mut self, q: u32, draw: f64) -> Result<(), EngineError> {
        let one = draw < self.backend.prob_one(q as usize);
        self.backend.collapse(q as usize, u8::from(one));
        if one {
            self.backend.apply(&OpKind::Gate { name: "x", m: gate_x(), target: q, controls: vec![] })?;
        }
        Ok(())
    }

    pub fn reset(&mut self) {
        self.clear();
        // New run, new timeline.
        self.noise_rng0 = self.noise_rng.clone();
        self.rng0 = self.rng.clone();
        self.journal.clear();
        self.forced.clear();
    }

    pub fn finished(&self) -> bool {
        self.pc >= self.program.ops.len()
    }

    /// Projective measurement in the computational basis.
    ///
    /// Born rule: the outcome is `1` with probability `p1 = ρ11`. The state then
    /// *collapses*: it is projected onto the outcome and renormalized. With `reset`
    /// the qubit is returned to `|0>` (if the outcome was 1, X is applied) so it can
    /// be recycled: this is the basis of the semiclassical QFT.
    ///
    /// Called from outside, it is a *manual* collapse (the click on a qubit in the
    /// IDE): it is recorded so it can be reproduced when rewinding.
    pub fn measure(&mut self, q: usize, reset: bool) -> Result<u8, EngineError> {
        self.collapse_recorded(q, reset, true)
    }

    /// Collapses and records. If a run is being repeated and this collapse already
    /// happened, the same outcome comes out (but the generator advances anyway, so
    /// that whatever follows uses the same sequence).
    fn collapse_recorded(&mut self, q: usize, reset: bool, manual: bool) -> Result<u8, EngineError> {
        if self.journal.len() >= MAX_MEASUREMENTS {
            return Err(EngineError(format!("the run exceeded {MAX_MEASUREMENTS} measurements: probably a `while` that never ends")));
        }
        let tick = self.ticks;
        let replayed = match self.forced.front() {
            Some(r) if r.tick == tick && r.manual == manual && r.q == q as u32 => self.forced.pop_front(),
            _ => None,
        };
        let draw = self.rng.next_f64();
        let outcome = match replayed {
            Some(r) => r.outcome,
            None => (draw < self.backend.prob_one(q)) as u8,
        };
        self.backend.collapse(q, outcome);
        if reset && outcome == 1 {
            self.backend.apply(&OpKind::Gate { name: "x", m: gate_x(), target: q as u32, controls: vec![] })?;
        }
        self.journal.push(Recorded { tick, q: q as u32, outcome, seen: outcome, reset, manual });
        Ok(outcome)
    }

    /// Walks the **classical** part of the run up to `goal` without touching the
    /// quantum state (measurement outcomes come from the journal) and returns where
    /// the last statement started and where the last breakpoint stopped, both
    /// strictly before `goal`.
    fn trace(&self, goal: u64) -> (u64, u64) {
        let ops = &self.program.ops;
        let (mut pc, mut tick, mut clbits, mut vars) = (0usize, 0u64, 0u64, vec![0i64; self.vars.len()]);
        let (mut statement, mut breakpoint, mut group) = (0u64, 0u64, None);
        let mut past = self.journal.iter().filter(|r| !r.manual).peekable();
        while tick < goal && pc < ops.len() {
            let op = &ops[pc];
            if group != Some(op.group) {
                group = Some(op.group);
                statement = tick;
            }
            let mut next = pc + 1;
            if cond_holds(&op.cond, clbits) {
                match &op.kind {
                    OpKind::Measure { c, .. } => {
                        if let Some(r) = past.next_if(|r| r.tick == tick) {
                            clbits = (clbits & !(1u64 << c)) | (r.seen as u64) << c;
                        }
                    }
                    OpKind::Breakpoint { .. } if tick + 1 < goal => breakpoint = tick + 1,
                    OpKind::Flow { .. } | OpKind::Assign { .. } => {
                        // If this failed here, it would already have failed in the real run.
                        next = classical_step(op, pc, &mut clbits, &mut vars).unwrap_or(next);
                    }
                    _ => {}
                }
            }
            pc = next;
            tick += 1;
        }
        (statement, breakpoint)
    }

    /// Time (`ticks`) at which the statement before the current point started
    /// (or the current statement, if the machine stopped in the middle of one).
    pub fn prev_statement(&self) -> u64 {
        self.trace(self.ticks).0
    }

    /// Time at which the machine stopped at the previous breakpoint (0 if there is none).
    pub fn prev_breakpoint(&self) -> u64 {
        self.trace(self.ticks).1
    }

    /// **Time travel**: leaves the machine as it was when it had executed `target`
    /// operations (a moment it has already gone through).
    ///
    /// A gate could be undone by applying its inverse, but a measurement cannot,
    /// and the approximate backends (truncated MPS, FP16) are not reversible
    /// either. What does work for all seven backends is *repeating*: go back to
    /// `|00…0>` and re-execute up to `target`. The only thing that cannot be
    /// recomputed, the outcome of each collapse, comes from the journal: the same
    /// outcome is forced instead of being drawn. The generator is rewound and
    /// consumes one number per collapse, just like the first time, so whatever
    /// comes after `target` follows the same sequence.
    ///
    /// It costs time proportional to `target` and no memory.
    pub fn rewind_to(&mut self, target: u64) -> Result<(), EngineError> {
        let target = target.min(self.ticks);
        let past = std::mem::take(&mut self.journal);
        self.forced = past.into_iter().filter(|r| r.tick < target).collect();
        self.clear();
        self.rng = self.rng0.clone();
        self.noise_rng = self.noise_rng0.clone();
        let result = self.replay(target);
        self.forced.clear();
        result
    }

    fn replay(&mut self, target: u64) -> Result<(), EngineError> {
        while self.ticks < target && !self.finished() {
            // Manual collapses made while the machine was stopped here.
            while let Some(r) = self.forced.front().copied().filter(|r| r.manual && r.tick == self.ticks) {
                self.collapse_recorded(r.q as usize, r.reset, true)?;
            }
            // Unitaries go in a batch, without going past the next pending collapse.
            let limit = self.forced.front().map(|r| r.tick).filter(|&t| t > self.ticks).unwrap_or(target).min(target);
            if self.exec_batch((limit - self.ticks) as usize, None)? == 0 {
                self.exec_next()?;
            }
        }
        Ok(())
    }

    /// Executes exactly one bytecode operation.
    pub fn exec_next(&mut self) -> Result<Event, EngineError> {
        let program = Arc::clone(&self.program);
        let Some(op) = program.ops.get(self.pc) else { return Ok(Event::Finished) };
        if self.ticks >= MAX_TICKS {
            return Err(EngineError(format!("the run exceeded {MAX_TICKS} operations: probably a `while` that never ends")));
        }
        let at = self.pc;
        self.last_line = op.line;
        let outcome = self.exec_op(op, at);
        // An operation that failed was not executed: the machine stays before
        // it, so running again reports the same error instead of skipping it.
        match outcome {
            Ok(_) => {
                self.ops_done += 1;
                self.ticks += 1;
            }
            Err(_) => self.pc = at,
        }
        outcome
    }

    fn exec_op(&mut self, op: &qr2_lang::Op, at: usize) -> Result<Event, EngineError> {
        self.pc = at + 1;
        // Classical control: the op only runs if the measured bits match.
        if !self.cond_holds(&op.cond) {
            return Ok(Event::Advanced);
        }
        if op.is_classical() {
            // Control flow and assignments: they only change the classical state.
            self.pc = classical_step(op, at, &mut self.clbits, &mut self.vars).map_err(|msg| EngineError(format!("line {}: {msg}", op.line)))?;
            return Ok(Event::Advanced);
        }
        self.exec_quantum(op)
    }

    fn exec_quantum(&mut self, op: &qr2_lang::Op) -> Result<Event, EngineError> {
        match &op.kind {
            OpKind::Breakpoint { msg } => Ok(Event::Breakpoint { msg: msg.clone(), line: op.line }),
            OpKind::Measure { q, c, reset } => {
                let mut outcome = self.collapse_recorded(*q as usize, *reset, false)?;
                // Readout error: the state collapsed correctly, but the opposite bit is recorded.
                if self.noise.is_some_and(|n| n.readout > 0.0 && self.noise_rng.next_f64() < n.readout) {
                    outcome ^= 1;
                    self.noise_events += 1;
                    if let Some(last) = self.journal.last_mut() {
                        last.seen = outcome;
                    }
                }
                self.clbits = (self.clbits & !(1u64 << c)) | (outcome as u64) << c;
                Ok(Event::Measured { qubit: *q, clbit: *c, outcome })
            }
            unitary => {
                self.backend.apply(unitary)?;
                self.inject(&op.noise_qubits())?;
                Ok(Event::Advanced)
            }
        }
    }

    /// Does the op's classical control hold (or does it have none)?
    pub(crate) fn cond_holds(&self, cond: &Option<Cond>) -> bool {
        cond_holds(cond, self.clbits)
    }

    /// Gathers the streak of unitaries starting at `pc` (up to `max`, and
    /// optionally only from group `group`) and hands it to the backend as a single
    /// batch. Returns how many ops it consumed (0 = the next op cannot be
    /// batched: a measurement or a breakpoint).
    ///
    /// Feed-forward: there are no measurements within a streak, so the classical
    /// bits do not change and each `if (creg == v)` is resolved right here: the op
    /// either joins the batch or is skipped. In addition, consecutive 1-qubit gates
    /// on the same qubit are multiplied into a single 2×2. In the semiclassical
    /// QFT that turns the k phase corrections of bit k (k sweeps of the full
    /// state) into ONE sweep.
    ///
    /// With noise: after each gate in the batch its errors are drawn, just as when
    /// executing one at a time. An error is one more gate, a Pauli, and joins the
    /// batch. Amplitude damping acts after every gate and depends on the state, so
    /// with it each batch is one gate.
    pub(crate) fn exec_batch(&mut self, max: usize, group: Option<u32>) -> Result<usize, EngineError> {
        let noisy = self.noise.is_some();
        let damped = self.noise.is_some_and(|n| n.damping > 0.0);
        let mut touched: Vec<u32> = Vec::new();
        let mut events = 0;
        let program = Arc::clone(&self.program);
        let ops = &program.ops;
        let mut end = self.pc;
        // Each batch entry is either a program op (`Ok(index)`) or a freshly
        // computed product (`Err(index into merged)`).
        let mut order: Vec<Result<usize, usize>> = Vec::new();
        let mut merged: Vec<OpKind> = Vec::new();
        while end < ops.len() && end - self.pc < max && ops[end].is_unitary() && group.is_none_or(|g| ops[end].group == g) {
            let op = &ops[end];
            end += 1;
            if !self.cond_holds(&op.cond) {
                continue;
            }
            let mut errors = if noisy { self.draw_errors(&op.noise_qubits()) } else { Vec::new() };
            events += errors.len() as u64;
            let mut add_errors = |order: &mut Vec<Result<usize, usize>>, merged: &mut Vec<OpKind>| {
                for (q, pauli) in errors.drain(..) {
                    order.push(Err(merged.len()));
                    merged.push(pauli_gate(q, pauli));
                }
            };
            if damped {
                touched = op.noise_qubits();
                order.push(Ok(end - 1));
                add_errors(&mut order, &mut merged);
                break;
            }
            let free_1q = |kind: &OpKind| match kind {
                OpKind::Gate { m, target, controls, .. } if controls.is_empty() => Some((*m, *target)),
                _ => None,
            };
            if let Some((m, target)) = free_1q(&op.kind) {
                let previous = order.last().and_then(|e| free_1q(match e {
                    Ok(i) => &ops[*i].kind,
                    Err(i) => &merged[*i],
                }));
                if let Some((before, _)) = previous.filter(|(_, t)| *t == target) {
                    // `before` is applied first: the product is m · before.
                    let product = OpKind::Gate { name: "u", m: mat2_mul(&m, &before), target, controls: Vec::new() };
                    match order.last_mut() {
                        Some(Err(i)) => merged[*i] = product,
                        Some(slot) => {
                            merged.push(product);
                            *slot = Err(merged.len() - 1);
                        }
                        None => unreachable!("`previous` comes from the last entry"),
                    }
                    add_errors(&mut order, &mut merged);
                    continue;
                }
            }
            order.push(Ok(end - 1));
            add_errors(&mut order, &mut merged);
        }
        let count = end - self.pc;
        if count > 0 {
            let batch: Vec<&OpKind> = order.iter().map(|e| match e {
                Ok(i) => &ops[*i].kind,
                Err(i) => &merged[*i],
            }).collect();
            // Noisy programs are compiled without fusion, because every gate can fail:
            // once the errors are drawn, the dense backends are better off fusing.
            let dense = matches!(self.backend.kind(), BackendKind::ExactSoa | BackendKind::HybridOracle | BackendKind::Metal | BackendKind::BlockFp16);
            if noisy && dense && batch.len() > 1 && self.program.n_qubits >= crate::pairs::MIN_QUBITS {
                let fused = crate::pairs::fuse(&batch, self.program.n_qubits);
                self.backend.apply_batch(&fused.iter().collect::<Vec<_>>())?;
            } else {
                self.backend.apply_batch(&batch)?;
            }
            self.ops_done += count as u64;
            self.ticks += count as u64;
            self.last_line = ops[end - 1].line;
            self.pc = end;
            self.noise_events += events;
            self.damp(&touched)?;
        }
        Ok(count)
    }

    /// Executes a complete *statement* (all the ops of the same group).
    /// If a breakpoint shows up, it returns immediately.
    pub fn step_statement(&mut self) -> Result<Event, EngineError> {
        if self.finished() {
            return Ok(Event::Finished);
        }
        let group = self.program.ops[self.pc].group;
        while !self.finished() && self.program.ops[self.pc].group == group {
            if self.exec_batch(4096, Some(group))? > 0 {
                continue;
            }
            if let ev @ Event::Breakpoint { .. } = self.exec_next()? {
                return Ok(ev);
            }
        }
        Ok(if self.finished() { Event::Finished } else { Event::Advanced })
    }

    /// Runs until the next breakpoint or until `budget` is exhausted (so that the
    /// session can interleave telemetry and handle commands).
    pub fn run_slice(&mut self, budget: std::time::Duration, stop_at_breakpoints: bool) -> Result<Event, EngineError> {
        let start = std::time::Instant::now();
        loop {
            if self.exec_batch(64, None)? == 0 {
                match self.exec_next()? {
                    Event::Finished => return Ok(Event::Finished),
                    ev @ Event::Breakpoint { .. } if stop_at_breakpoints => return Ok(ev),
                    _ => {}
                }
            }
            if self.finished() {
                return Ok(Event::Finished);
            }
            if start.elapsed() >= budget {
                return Ok(Event::Advanced);
            }
        }
    }

    /// Runs the whole program, ignoring breakpoints.
    pub fn run_to_end(&mut self) -> Result<(), EngineError> {
        self.run_unless(&AtomicBool::new(false))
    }

    /// Like [`Machine::run_to_end`], but another thread can stop it.
    pub fn run_unless(&mut self, stop: &AtomicBool) -> Result<(), EngineError> {
        while !self.finished() {
            if stop.load(Ordering::Relaxed) {
                return Err(EngineError("stopped".into()));
            }
            if self.exec_batch(64, None)? == 0 {
                self.exec_next()?;
            }
        }
        Ok(())
    }

    /// Integer value of a classical register.
    pub fn creg(&self, name: &str) -> Option<u64> {
        self.program.creg_value(name, self.clbits)
    }
}
