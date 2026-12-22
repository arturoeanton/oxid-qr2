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
    scratch_re: Vec<f32>,
    scratch_im: Vec<f32>,
    /// log2 of the cache-blocking tile, in amplitudes (0 = disabled).
    tile_bits: usize,
    /// Gates applied since the last norm correction.
    since_renorm: usize,
}

/// How often, in gates, the norm is corrected (see [`CpuSoaBackend::renormalize`]).
const RENORM_EVERY: usize = 1024;

/// Applies a batch of unitaries to `(re, im)`, grouping local streaks into tiles.
pub fn apply_batch_tiled(re: &mut [f32], im: &mut [f32], ops: &[&OpKind], tile_bits: usize) {
    let n_bits = re.len().trailing_zeros() as usize;
    let local = |op: &OpKind| tile_bits > 0 && tile_bits < n_bits && (max_qubit(op) as usize) < tile_bits;
    let mut i = 0;
    while i < ops.len() {
        let mut j = i;
        while j < ops.len() && local(ops[j]) {
            j += 1;
        }
        if j - i >= 2 {
            let run = &ops[i..j];
            let tile = 1usize << tile_bits;
            re.par_chunks_mut(tile).zip(im.par_chunks_mut(tile)).for_each(|(r, m)| {
                for op in run {
                    apply_unitary(r, m, op, false);
                }
            });
            i = j;
        } else {
            apply_unitary(re, im, ops[i], true);
            i += 1;
        }
    }
}

/// Full telemetry from a pair of slices (shared with Metal).
pub fn snapshot_slices(re: &[f32], im: &[f32], n: usize, top_k: usize) -> Snapshot {
    let mut norm = 1.0;
    let qubits = (0..n)
        .map(|k| {
            let [p0, p1, re10, im10] = reduced_density(re, im, k, true);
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
        Ok(CpuSoaBackend { n, re, im: vec![0f32; len], scratch_re: Vec::new(), scratch_im: Vec::new(), tile_bits, since_renorm: 0 })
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
        let [p0, p1, ..] = reduced_density(&self.re, &self.im, 0, true);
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
    /// with `x_source = a⁻¹ · x_dest mod N`. Each thread writes its own chunk of the
    /// new array and only reads from the old one: no races.
    pub fn apply_modmul(&mut self, a: u64, n: u64, targets: &[u32], cmask: usize) -> Result<(), EngineError> {
        let a_inv = mod_inv(a, n).ok_or_else(|| EngineError(format!("mod_mul: gcd({a}, {n}) != 1")))?;
        if a % n == 1 {
            return Ok(());
        }
        let len = self.re.len();
        self.scratch_re.resize(len, 0.0);
        self.scratch_im.resize(len, 0.0);
        let contiguous = targets.windows(2).all(|w| w[1] == w[0] + 1);
        let shift = targets[0] as usize;
        let nt = targets.len();
        let tmask = mask_of(targets);
        let small = n < (1 << 32);
        let targets: Vec<usize> = targets.iter().map(|&t| t as usize).collect();
        let (re, im) = (&self.re, &self.im);
        self.scratch_re.par_chunks_mut(CHUNK).zip(self.scratch_im.par_chunks_mut(CHUNK)).enumerate().for_each(|(ci, (r, i))| {
            let base = ci * CHUNK;
            // Last (x, a⁻¹·x mod n) computed: if the next x is the following integer,
            // the product takes one addition instead of a `%` (expensive).
            let mut last: Option<(u64, u64)> = None;
            for j in 0..r.len() {
                let idx = base + j;
                let mut src = idx;
                if idx & cmask == cmask {
                    let x = if contiguous {
                        ((idx & tmask) >> shift) as u64
                    } else {
                        targets.iter().enumerate().fold(0u64, |x, (k, &t)| x | (((idx >> t) & 1) as u64) << k)
                    };
                    if x < n {
                        let y64 = match last {
                            Some((px, py)) if x == px + 1 => {
                                let y = py + a_inv;
                                if y >= n { y - n } else { y }
                            }
                            _ if small => (a_inv * x) % n,
                            _ => mul_mod(a_inv, x, n),
                        };
                        last = Some((x, y64));
                        let y = y64 as usize;
                        let bits = if contiguous { y << shift } else { (0..nt).fold(0usize, |b, k| b | ((y >> k) & 1) << targets[k]) };
                        src = (idx & !tmask) | bits;
                    }
                }
                r[j] = re[src];
                i[j] = im[src];
            }
        });
        std::mem::swap(&mut self.re, &mut self.scratch_re);
        std::mem::swap(&mut self.im, &mut self.scratch_im);
        Ok(())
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
        self.re.par_iter_mut().for_each(|v| *v = 0.0);
        self.im.par_iter_mut().for_each(|v| *v = 0.0);
        self.re[0] = 1.0;
        self.since_renorm = 0;
    }
    fn apply(&mut self, op: &OpKind) -> Result<(), EngineError> {
        if !fits(op, self.n) {
            return Err(reject_non_gate(op));
        }
        apply_unitary(&mut self.re, &mut self.im, op, true);
        self.renormalize(1);
        Ok(())
    }
    fn apply_batch(&mut self, ops: &[&OpKind]) -> Result<(), EngineError> {
        if let Some(bad) = ops.iter().find(|op| !fits(op, self.n)) {
            return Err(reject_non_gate(bad));
        }
        apply_batch_tiled(&mut self.re, &mut self.im, ops, self.tile_bits);
        self.renormalize(ops.len());
        Ok(())
    }
    fn prob_one(&mut self, q: usize) -> f64 {
        let [p0, p1, ..] = reduced_density(&self.re, &self.im, q, true);
        p1 / (p0 + p1).max(1e-300)
    }
    fn collapse(&mut self, q: usize, outcome: u8) {
        let [p0, p1, ..] = reduced_density(&self.re, &self.im, q, true);
        collapse(&mut self.re, &mut self.im, q, outcome, if outcome == 0 { p0 } else { p1 }, true);
    }
    fn snapshot(&mut self, top_k: usize) -> Snapshot {
        snapshot_slices(&self.re, &self.im, self.n, top_k)
    }
    fn norm_sqr(&mut self) -> f64 {
        let [p0, p1, ..] = reduced_density(&self.re, &self.im, 0, true);
        p0 + p1
    }
    fn amplitude(&mut self, basis: u64) -> C64 {
        C64::new(self.re[basis as usize] as f64, self.im[basis as usize] as f64)
    }
    fn sample_basis(&mut self, draws: &[f64]) -> Option<Vec<u64>> {
        Some(crate::kernels::sample_sorted(&self.re, &self.im, draws))
    }
    fn memory_bytes(&self) -> usize {
        (self.re.len() + self.im.len() + self.scratch_re.len() + self.scratch_im.len()) * 4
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
    fn memory_bytes(&self) -> usize {
        self.0.memory_bytes()
    }
}
