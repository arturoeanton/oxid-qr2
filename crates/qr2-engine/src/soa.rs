//! Dense statevector backends on the CPU: [`CpuSoaBackend`] and [`HybridOracleBackend`].
//!
//! The kernels live in [`crate::kernels`]; here are the owner of the memory and
//! two high-level optimizations:
//!
//! ## Cache blocking by tiles
//! A single gate sweeps the whole state: at 26+ qubits that means reading and
//! writing GBs of DRAM to do 2 multiplications per amplitude. But a gate on
//! qubits `< T` only mixes amplitudes **within** each contiguous block of
//! `2^T`. So a *streak* of local gates can be applied tile by tile: a tile is
//! brought into L2 (4–16 MB), ALL the gates of the streak are applied to it, and
//! only then do we move on to the next one. RAM is traversed once per streak
//! instead of once per gate, and each rayon thread works on its own tile
//! (`par_chunks_mut`: no races).

use crate::kernels::*;
use crate::telemetry::{QubitTelemetry, Snapshot};
use crate::{BackendKind, EngineError, StateBackend};
use qr2_lang::math::*;
use qr2_lang::OpKind;
use rayon::prelude::*;

/// Exact dense statevector: `2^n` complex amplitudes in two flat `Vec<f32>`,
/// indexed only with bit arithmetic.
pub struct CpuSoaBackend {
    n: usize,
    re: Vec<f32>,
    im: Vec<f32>,
    /// Work buffers for the oracle permutation (reused).
    /// Probabilities of the qubit just looked at: a measurement asks for them
    /// and collapses right after. Forgotten as soon as the state changes.
    known: Option<(usize, [f64; 2])>,
    /// Collapses not yet written to memory.
    pending: Projection,
    /// Copy of the amplitudes that `apply_modmul` moves, as (re, im) pairs.
    scratch: Vec<[f32; 2]>,
    /// log2 of the cache-blocking tile, in amplitudes (0 = disabled).
    tile_bits: usize,
    /// Gates applied since the last norm correction.
    since_renorm: usize,
}

/// How often, in gates, the norm is corrected (see [`CpuSoaBackend::renormalize`]).
const RENORM_EVERY: usize = 1024;

/// Full telemetry from a pair of slices (shared with Metal).
pub fn snapshot_slices(re: &[f32], im: &[f32], top_k: usize) -> Snapshot {
    let mut norm = 1.0;
    let qubits = crate::sweep::densities(re, im)
        .into_iter()
        .map(|[p0, p1, re10, im10]| {
            norm = p0 + p1;
            QubitTelemetry::from_rho(p0, p1, re10, im10)
        })
        .collect();
    Snapshot { qubits, top: top_states(re, im, top_k), fidelity: 1.0, norm_sqr: norm as f32, ..Default::default() }
}

impl CpuSoaBackend {
    pub fn new(n: usize, tile_bits: usize) -> Result<Self, EngineError> {
        if n == 0 || n > 34 {
            return Err(EngineError(format!("the dense statevector supports 1 to 34 qubits (requested: {n})")));
        }
        let len = 1usize << n;
        let mut re = vec![0f32; len];
        re[0] = 1.0;
        Ok(CpuSoaBackend { n, re, im: vec![0f32; len], known: None, pending: Projection::default(), scratch: Vec::new(), tile_bits, since_renorm: 0 })
    }

    /// Another state vector with the same amplitudes.
    fn twin(&mut self) -> Self {
        self.settle();
        CpuSoaBackend { n: self.n, re: self.re.clone(), im: self.im.clone(), known: None, pending: Projection::default(), scratch: Vec::new(), tile_bits: self.tile_bits, since_renorm: self.since_renorm }
    }

    /// Copies the amplitudes of `other`, which has the same size.
    fn take(&mut self, other: &mut Self) {
        other.settle();
        (self.known, self.pending, self.since_renorm) = (None, Projection::default(), other.since_renorm);
        for (to, from) in [(&mut self.re, &other.re), (&mut self.im, &other.im)] {
            if to.len() <= SEQ_MAX {
                to.copy_from_slice(from);
            } else {
                to.par_chunks_mut(CHUNK).zip(from.par_chunks(CHUNK)).for_each(|(t, f)| t.copy_from_slice(f));
            }
        }
    }

    /// Writes the pending collapses to memory. Everything that reads or changes the
    /// amplitudes calls it first.
    fn settle(&mut self) {
        self.known = None;
        std::mem::take(&mut self.pending).write(&mut self.re, &mut self.im);
    }

    /// Corrects the norm drift every [`RENORM_EVERY`] gates.
    ///
    /// A unitary matrix rounded to `f32` stops being unitary by ~10⁻⁸, and that
    /// bias always pushes the same way: after tens of thousands of gates (Shor's
    /// modular arithmetic) the norm departs from 1 in the fourth digit. Exact
    /// evolution preserves the norm, so rescaling the state does not change the
    /// physics: it only removes the bias. It costs one read pass every thousand
    /// gates.
    fn renormalize(&mut self, applied: usize) {
        self.since_renorm += applied;
        if self.since_renorm < RENORM_EVERY {
            return;
        }
        self.since_renorm = 0;
        let [p0, p1] = populations(&self.re, &self.im, 0, true);
        let norm = p0 + p1;
        if norm > 0.0 && (norm - 1.0).abs() > 1e-7 {
            let k = (1.0 / norm.sqrt()) as f32;
            self.re.par_chunks_mut(CHUNK).zip(self.im.par_chunks_mut(CHUNK)).for_each(|(r, i)| {
                r.iter_mut().for_each(|v| *v *= k);
                i.iter_mut().for_each(|v| *v *= k);
            });
        }
    }

    /// **Reversible oracle**: `|x> → |a·x mod N>` on the register `targets` as an
    /// exact permutation of amplitudes, in a single `O(2^n)` pass.
    ///
    /// It is unitary (a permutation of the basis is) and equivalent to Beauregard's
    /// circuit of thousands of gates; what is saved is *simulating* the arithmetic,
    /// not the quantum mechanics: superposition, phases, interference and collapse
    /// are still those of the full statevector.
    ///
    /// It is built by *gather*: the destination amplitude `j` comes from `π⁻¹(j)`,
    /// with `x_source = a⁻¹ · x_dest mod N`. Only the amplitudes with the controls
    /// at 1 can move: they are copied to a scratch area and read from there, so
    /// the rest of the state is not touched. The reads are scattered all over the
    /// memory and dominate the time: as (re, im) pairs there is one per amplitude.
    pub fn apply_modmul(&mut self, a: u64, n: u64, targets: &[u32], cmask: usize) -> Result<(), EngineError> {
        let a_inv = mod_inv(a, n).ok_or_else(|| EngineError(format!("mod_mul: gcd({a}, {n}) != 1")))?;
        if a % n == 1 {
            return Ok(());
        }
        self.settle();
        // Amplitudes are numbered without the control bits: `spread(j)` is the real index.
        let controls: Vec<usize> = (0..self.n).filter(|q| cmask >> q & 1 == 1).collect();
        let len = self.re.len() >> controls.len();
        let spread = |j: usize| insert_zero_bits(j, &controls) | cmask;
        let next = |idx: usize| (idx + 1) | cmask;
        let targets: Vec<usize> = targets.iter().map(|&t| t as usize - (cmask & ((1 << t) - 1)).count_ones() as usize).collect();
        let contiguous = targets.windows(2).all(|w| w[1] == w[0] + 1);
        let shift = targets[0];
        let tmask = targets.iter().fold(0usize, |m, t| m | 1 << t);
        let small = n < (1 << 32);

        self.scratch.resize(len, [0.0; 2]);
        let (re, im) = (&self.re, &self.im);
        self.scratch.par_chunks_mut(CHUNK).enumerate().for_each(|(c, chunk)| {
            let mut idx = spread(c * CHUNK);
            for pair in chunk {
                *pair = [re[idx], im[idx]];
                idx = next(idx);
            }
        });
        let scratch = &self.scratch;
        let (pr, pi) = (DisjointPtr::new(&mut self.re), DisjointPtr::new(&mut self.im));
        (0..len.div_ceil(CHUNK)).into_par_iter().for_each(|c| {
            let mut idx = spread(c * CHUNK);
            // Last (x, a⁻¹·x mod n) computed: if x repeats there is nothing to do, and if
            // it is the following integer an addition replaces the `%` (expensive).
            let (mut px, mut py) = (0u64, 0u64);
            for j in c * CHUNK..((c + 1) * CHUNK).min(len) {
                let x = if contiguous {
                    ((j & tmask) >> shift) as u64
                } else {
                    targets.iter().enumerate().fold(0u64, |x, (k, &t)| x | (((j >> t) & 1) as u64) << k)
                };
                if x < n {
                    if x == px + 1 {
                        py += a_inv;
                        py -= if py >= n { n } else { 0 };
                    } else if x != px {
                        py = if small { (a_inv * x) % n } else { mul_mod(a_inv, x, n) };
                    }
                    px = x;
                    let y = py as usize;
                    let bits = if contiguous { y << shift } else { targets.iter().enumerate().fold(0usize, |b, (k, &t)| b | ((y >> k) & 1) << t) };
                    let [r, i] = scratch[(j & !tmask) | bits];
                    // SAFETY: `spread` is injective and stays below `2^n`, so each
                    // index is written by a single iteration, and nobody reads the state.
                    unsafe {
                        *pr.at(idx) = r;
                        *pi.at(idx) = i;
                    }
                }
                idx = next(idx);
            }
        });
        Ok(())
    }
}

/// Collapses that are known but not yet written to memory.
///
/// Programs usually measure many qubits in a row. Each measurement halves the
/// amplitudes that are left, so instead of rewriting the whole state every time
/// it is enough to remember which ones survive: the next measurement only
/// reads those, and a single pass at the end erases the others.
#[derive(Default)]
pub(crate) struct Projection {
    /// Measured qubits, and their values.
    pub mask: usize,
    value: usize,
    /// Probability of what is left (sum of `|amplitude|²`).
    pub weight: f64,
}

impl Projection {
    pub fn add(&mut self, q: usize, outcome: u8, weight: f64) {
        self.mask |= 1 << q;
        self.value = self.value & !(1 << q) | (outcome as usize & 1) << q;
        self.weight = weight;
    }

    /// The mask and the value: within a piece of `size` amplitudes, and of the number of the piece.
    pub fn split(&self, size: usize) -> [(usize, usize); 2] {
        [(self.mask % size, self.value % size), (self.mask / size, self.value / size)]
    }

    /// By how much what is left is multiplied, for its norm to be 1.
    pub fn scale(&self) -> f32 {
        if self.weight > 0.0 { (1.0 / self.weight.sqrt()) as f32 } else { 0.0 }
    }

    /// Like [`populations`], over what is left.
    fn populations(&self, re: &[f32], im: &[f32], q: usize) -> [f64; 2] {
        if self.mask == 0 {
            return populations(re, im, q, true);
        }
        let [(mask, value), (high, wanted)] = self.split(CHUNK);
        let chunk = |(c, (r, i)): (usize, (&[f32], &[f32]))| {
            let mut p = [0f64; 2];
            let mut j = if c & high == wanted { value } else { r.len() };
            while j < r.len() {
                p[(c * CHUNK + j) >> q & 1] += (r[j] as f64).powi(2) + (i[j] as f64).powi(2);
                // Next index with the measured bits in place: they let the carry through.
                j = (((j | mask) + 1) & !mask) | value;
            }
            p
        };
        let add = |a: [f64; 2], b: [f64; 2]| [a[0] + b[0], a[1] + b[1]];
        if re.len() <= SEQ_MAX {
            return chunk((0, (re, im)));
        }
        re.par_chunks(CHUNK).zip(im.par_chunks(CHUNK)).enumerate().map(chunk).reduce(|| [0.0; 2], add)
    }

    fn write(self, re: &mut [f32], im: &mut [f32]) {
        if self.mask == 0 {
            return;
        }
        let scale = self.scale();
        let [(mask, value), (high, wanted)] = self.split(CHUNK);
        let chunk = |(c, (r, i)): (usize, (&mut [f32], &mut [f32]))| {
            if c & high != wanted {
                r.fill(0.0);
                i.fill(0.0);
                return;
            }
            for (j, (a, b)) in r.iter_mut().zip(i).enumerate() {
                let k = if j & mask == value { scale } else { 0.0 };
                (*a, *b) = (*a * k, *b * k);
            }
        };
        if re.len() <= SEQ_MAX {
            return chunk((0, (re, im)));
        }
        re.par_chunks_mut(CHUNK).zip(im.par_chunks_mut(CHUNK)).enumerate().for_each(chunk);
    }
}

/// Standard error for operations a pure-gate statevector does not execute.
pub fn reject_non_gate(op: &OpKind) -> EngineError {
    EngineError(match op {
        OpKind::ModMul { .. } => "this backend only runs elementary gates: `mod_mul` must be compiled with `Gates` lowering".into(),
        OpKind::Qft { .. } => "unexpanded `qft`: internal compiler error".into(),
        OpKind::Gate { .. } | OpKind::Gate2 { .. } | OpKind::GateK { .. } | OpKind::Swap { .. } => "a gate with a repeated qubit, or one that does not exist".into(),
        _ => "non-unitary operation sent to the backend".into(),
    })
}

impl StateBackend for CpuSoaBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::ExactSoa
    }
    fn num_qubits(&self) -> usize {
        self.n
    }
    fn reset(&mut self) {
        (self.known, self.pending) = (None, Projection::default());
        if self.re.len() <= SEQ_MAX {
            self.re.fill(0.0);
            self.im.fill(0.0);
        } else {
            self.re.par_chunks_mut(CHUNK).chain(self.im.par_chunks_mut(CHUNK)).for_each(|c| c.fill(0.0));
        }
        self.re[0] = 1.0;
        self.since_renorm = 0;
    }
    fn apply(&mut self, op: &OpKind) -> Result<(), EngineError> {
        if !fits(op, self.n) {
            return Err(reject_non_gate(op));
        }
        self.settle();
        apply_unitary(&mut self.re, &mut self.im, op, true);
        self.renormalize(1);
        Ok(())
    }
    fn apply_batch(&mut self, ops: &[&OpKind]) -> Result<(), EngineError> {
        if let Some(bad) = ops.iter().find(|op| !fits(op, self.n)) {
            return Err(reject_non_gate(bad));
        }
        self.settle();
        crate::sweep::apply_all(&mut self.re, &mut self.im, ops, self.tile_bits);
        self.renormalize(ops.len());
        Ok(())
    }
    fn prob_one(&mut self, q: usize) -> f64 {
        let [p0, p1] = self.pending.populations(&self.re, &self.im, q);
        self.known = Some((q, [p0, p1]));
        p1 / (p0 + p1).max(1e-300)
    }
    fn collapse(&mut self, q: usize, outcome: u8) {
        let p = match self.known.take() {
            Some((of, p)) if of == q => p,
            _ => self.pending.populations(&self.re, &self.im, q),
        };
        self.pending.add(q, outcome, p[outcome as usize & 1]);
        // An impossible outcome: erase the state now, before another one selects it again.
        if self.pending.weight <= 0.0 {
            self.settle();
        }
    }
    fn snapshot(&mut self, top_k: usize) -> Snapshot {
        self.settle();
        snapshot_slices(&self.re, &self.im, top_k)
    }
    fn norm_sqr(&mut self) -> f64 {
        self.settle();
        let [p0, p1] = populations(&self.re, &self.im, 0, true);
        p0 + p1
    }
    fn amplitude(&mut self, basis: u64) -> C64 {
        self.settle();
        C64::new(self.re[basis as usize] as f64, self.im[basis as usize] as f64)
    }
    fn sample_basis(&mut self, draws: &[f64]) -> Option<Vec<u64>> {
        self.settle();
        Some(crate::kernels::sample_sorted(&self.re, &self.im, draws))
    }
    fn fork(&mut self) -> Option<Box<dyn StateBackend>> {
        Some(Box::new(self.twin()))
    }
    fn copy_from(&mut self, other: &mut dyn StateBackend) -> bool {
        let Some(other) = (other as &mut dyn std::any::Any).downcast_mut::<Self>().filter(|o| o.n == self.n) else { return false };
        self.take(other);
        true
    }
    fn memory_bytes(&self) -> usize {
        (self.re.len() + self.im.len()) * 4 + self.scratch.len() * 8
    }
}

/// Exact statevector + in-place reversible modular arithmetic.
///
/// Everything quantum (H, phases, QFT, measurement, collapse) runs on the same
/// complex statevector as [`CpuSoaBackend`]; the only difference is that
/// `ctrl mod_mul(a, N)` is executed as an index permutation instead of being
/// decomposed into adders. Combined with the semiclassical QFT (1 recycled
/// control qubit), Shor on an `L`-bit RSA uses only `L + 1` qubits.
pub struct HybridOracleBackend(pub CpuSoaBackend);

impl HybridOracleBackend {
    pub fn new(n: usize, tile_bits: usize) -> Result<Self, EngineError> {
        Ok(HybridOracleBackend(CpuSoaBackend::new(n, tile_bits)?))
    }
}

impl StateBackend for HybridOracleBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::HybridOracle
    }
    fn num_qubits(&self) -> usize {
        self.0.n
    }
    fn reset(&mut self) {
        self.0.reset()
    }
    fn apply(&mut self, op: &OpKind) -> Result<(), EngineError> {
        match op {
            OpKind::ModMul { a, n, targets, controls } => self.0.apply_modmul(*a, *n, targets, mask_of(controls)),
            other => self.0.apply(other),
        }
    }
    fn apply_batch(&mut self, ops: &[&OpKind]) -> Result<(), EngineError> {
        // Streaks of gates go by tiles; each `mod_mul` cuts the streak.
        for part in ops.split_inclusive(|op| matches!(op, OpKind::ModMul { .. })) {
            let (gates, oracle) = match part.split_last() {
                Some((last, rest)) if matches!(last, OpKind::ModMul { .. }) => (rest, Some(*last)),
                _ => (part, None),
            };
            self.0.apply_batch(gates)?;
            if let Some(op) = oracle {
                self.apply(op)?;
            }
        }
        Ok(())
    }
    fn prob_one(&mut self, q: usize) -> f64 {
        self.0.prob_one(q)
    }
    fn collapse(&mut self, q: usize, outcome: u8) {
        self.0.collapse(q, outcome)
    }
    fn snapshot(&mut self, top_k: usize) -> Snapshot {
        self.0.snapshot(top_k)
    }
    fn norm_sqr(&mut self) -> f64 {
        self.0.norm_sqr()
    }
    fn amplitude(&mut self, basis: u64) -> C64 {
        self.0.amplitude(basis)
    }
    fn sample_basis(&mut self, draws: &[f64]) -> Option<Vec<u64>> {
        self.0.sample_basis(draws)
    }
    fn fork(&mut self) -> Option<Box<dyn StateBackend>> {
        Some(Box::new(HybridOracleBackend(self.0.twin())))
    }
    fn copy_from(&mut self, other: &mut dyn StateBackend) -> bool {
        let Some(other) = (other as &mut dyn std::any::Any).downcast_mut::<Self>().filter(|o| o.0.n == self.0.n) else { return false };
        self.0.take(&mut other.0);
        true
    }
    fn memory_bytes(&self) -> usize {
        self.0.memory_bytes()
    }
}
