//! `BlockFp16Backend`: statevector compressed with **block floating point**.
//!
//! ## The problem
//! `f32` costs 8 bytes per complex amplitude: 128 GB is enough for 33 qubits.
//! `f16` costs half as much, but its smallest normal number is
//! `2^-14 ≈ 6·10⁻⁵`: in a uniform superposition of 30 qubits each amplitude is
//! `2^-15`, and a plain `f16` is already in the subnormal range, losing
//! mantissa bits.
//!
//! ## The solution: one shared exponent per block
//! The state is split into blocks of 256 amplitudes. Each block stores
//!
//! ```text
//!   scale: f32                         (the largest |component| in the block)
//!   256 × (re: f16, im: f16)           normalized to [-1, 1]
//! ```
//!
//! that is, `4 + 4/256 ≈ 4.016` bytes per amplitude: **+1 qubit in the same RAM**.
//! Since neighbouring amplitudes tend to have similar magnitudes, the 11
//! mantissa bits of the `f16` are spent on relative precision *within* the
//! block, and the global dynamic range comes from the `f32` `scale`.
//!
//! ## How gates are applied
//! The whole state is never decompressed. For a run of consecutive gates we
//! work out which "high" qubits (≥ 8) it touches; the blocks are grouped in
//! sets of `2^h` (those that differ only in those bits), each group is
//! decompressed into a small `f32` buffer that lives in cache, **all** the
//! gates in the run are applied to it with the common SoA kernels, and it is
//! recompressed only once. This is cache blocking, and it also minimizes the
//! rounding to `f16` (each recompression introduces a relative error
//! ≲ 2.4·10⁻⁴ per component; the resulting norm drift is reported in the
//! telemetry).

use crate::kernels::*;
use crate::soa::{reject_non_gate, Projection};
use crate::telemetry::{BasisEntry, QubitTelemetry, Snapshot};
use crate::{BackendKind, EngineError, StateBackend};
use half::f16;
use half::slice::HalfFloatSliceExt;
use qr2_lang::math::C64;
use qr2_lang::OpKind;
use rayon::prelude::*;

/// log2 of the block size (256 amplitudes).
const BLOCK_BITS: usize = 8;
/// Maximum number of high qubits per run: buffers of `256 · 2^6` amplitudes = 128 KiB.
const MAX_HIGH: usize = 6;

pub struct BlockFp16Backend {
    n: usize,
    /// Actual block size: 256, or `2^n` if the state is smaller.
    block: usize,
    re: Vec<f16>,
    im: Vec<f16>,
    scale: Vec<f32>,
    /// Probabilities of the qubit just looked at: a measurement asks for them and
    /// collapses right after. Forgotten as soon as the state changes.
    known: Option<(usize, [f64; 2])>,
    /// Collapses not yet written to memory.
    pending: Projection,
}

/// `to = from · scale`. The conversion and the product go together, straight from
/// memory to memory: this and [`narrow`] are most of the time of this simulator.
#[inline]
fn widen(from: &[f16], scale: f32, to: &mut [f32]) {
    let mut done = 0;
    #[cfg(target_arch = "aarch64")]
    {
        let len = from.len().min(to.len()) & !7;
        // SAFETY: 8 numbers at a time, below the length of both slices. The
        // instructions are in every 64-bit ARM.
        unsafe {
            while done < len {
                std::arch::asm!(
                    "ldr {h:q}, [{from}]",
                    "fcvtl {a:v}.4s, {h:v}.4h",
                    "fcvtl2 {b:v}.4s, {h:v}.8h",
                    "fmul {a:v}.4s, {a:v}.4s, {k:v}.s[0]",
                    "fmul {b:v}.4s, {b:v}.4s, {k:v}.s[0]",
                    "stp {a:q}, {b:q}, [{to}]",
                    from = in(reg) from.as_ptr().add(done),
                    to = in(reg) to.as_mut_ptr().add(done),
                    k = in(vreg) scale,
                    h = out(vreg) _, a = out(vreg) _, b = out(vreg) _,
                    options(nostack, preserves_flags)
                );
                done += 8;
            }
        }
    }
    let (from, to) = (&from[done..], &mut to[done..]);
    from.convert_to_f32_slice(to);
    to.iter_mut().for_each(|v| *v *= scale);
}

/// `to = from · inv`, rounded to `f16`.
#[inline]
fn narrow(from: &[f32], inv: f32, to: &mut [f16]) {
    let mut done = 0;
    #[cfg(target_arch = "aarch64")]
    {
        let len = from.len().min(to.len()) & !7;
        // SAFETY: as in `widen`.
        unsafe {
            while done < len {
                std::arch::asm!(
                    "ldp {a:q}, {b:q}, [{from}]",
                    "fmul {a:v}.4s, {a:v}.4s, {k:v}.s[0]",
                    "fmul {b:v}.4s, {b:v}.4s, {k:v}.s[0]",
                    "fcvtn {a:v}.4h, {a:v}.4s",
                    "fcvtn2 {a:v}.8h, {b:v}.4s",
                    "str {a:q}, [{to}]",
                    from = in(reg) from.as_ptr().add(done),
                    to = in(reg) to.as_mut_ptr().add(done),
                    k = in(vreg) inv,
                    a = out(vreg) _, b = out(vreg) _,
                    options(nostack, preserves_flags)
                );
                done += 8;
            }
        }
    }
    let mut part = [0f32; 64];
    for (t, f) in to[done..].chunks_mut(64).zip(from[done..].chunks(64)) {
        part.iter_mut().zip(f).for_each(|(p, v)| *p = v * inv);
        t.convert_from_f32_slice(&part[..f.len()]);
    }
}

/// Decompresses a block: `value = f16 · scale`.
#[inline]
fn decode(src_re: &[f16], src_im: &[f16], scale: f32, re: &mut [f32], im: &mut [f32]) {
    if scale == 0.0 {
        re.fill(0.0);
        im.fill(0.0);
        return;
    }
    widen(src_re, scale, re);
    widen(src_im, scale, im);
}

/// Compresses a block and returns its new `scale` (the largest |component|).
#[inline]
fn encode(re: &[f32], im: &[f32], dst_re: &mut [f16], dst_im: &mut [f16]) -> f32 {
    // Without its sign, a float compares like the integer with the same bits; and
    // the largest integer, unlike the largest float, is found many at a time.
    let largest = |v: &[f32]| v.iter().fold(0u32, |m, x| m.max(x.to_bits() & 0x7fff_ffff));
    let scale = f32::from_bits(largest(re).max(largest(im)));
    // Below that, `1 / scale` is infinite: such a block weighs nothing.
    if scale < f32::MIN_POSITIVE {
        dst_re.fill(f16::ZERO);
        dst_im.fill(f16::ZERO);
        return 0.0;
    }
    let inv = 1.0 / scale;
    narrow(re, inv, dst_re);
    narrow(im, inv, dst_im);
    scale
}

/// Qubits of the op (controls included) with index ≥ `BLOCK_BITS`.
fn high_qubits(op: &OpKind, out: &mut Vec<usize>) {
    let mut push = |q: u32| {
        if q as usize >= BLOCK_BITS && !out.contains(&(q as usize)) {
            out.push(q as usize);
        }
    };
    match op {
        OpKind::Gate { target, controls, .. } => controls.iter().chain(std::iter::once(target)).for_each(|&q| push(q)),
        OpKind::Gate2 { a, b, .. } => [*a, *b].into_iter().for_each(&mut push),
        OpKind::GateK { qubits, .. } => qubits.iter().for_each(|&q| push(q)),
        OpKind::Swap { a, b, controls } => controls.iter().chain([a, b]).for_each(|&q| push(q)),
        _ => {}
    }
}

/// Rewrites the op's qubit indices with `f` (for the group's local buffer).
fn remap(op: &OpKind, f: &dyn Fn(u32) -> u32) -> OpKind {
    match op {
        OpKind::Gate { name, m, target, controls } => {
            OpKind::Gate { name, m: *m, target: f(*target), controls: controls.iter().map(|&c| f(c)).collect() }
        }
        OpKind::Gate2 { a, b, m } => OpKind::Gate2 { a: f(*a), b: f(*b), m: m.clone() },
        OpKind::GateK { qubits, m } => OpKind::GateK { qubits: qubits.iter().map(|&q| f(q)).collect(), m: m.clone() },
        OpKind::Swap { a, b, controls } => OpKind::Swap { a: f(*a), b: f(*b), controls: controls.iter().map(|&c| f(c)).collect() },
        other => other.clone(),
    }
}

impl BlockFp16Backend {
    pub fn new(n: usize) -> Result<Self, EngineError> {
        if n == 0 || n > 35 {
            return Err(EngineError(format!("BlockFp16 supports 1 to 35 qubits (requested: {n})")));
        }
        let len = 1usize << n;
        let block = len.min(1 << BLOCK_BITS);
        let mut s = BlockFp16Backend { n, block, re: vec![f16::ZERO; len], im: vec![f16::ZERO; len], scale: vec![0.0; len / block], known: None, pending: Projection::default() };
        s.reset();
        Ok(s)
    }

    /// A gate with many high controls: they only choose blocks, so they do not
    /// need to be in the local buffer (which would double with each one).
    fn apply_wide(&mut self, op: &OpKind) {
        let bb = self.block.trailing_zeros();
        let mut op = op.clone();
        let mut need = 0usize;
        if let OpKind::Gate { controls, .. } | OpKind::Swap { controls, .. } = &mut op {
            controls.retain(|&c| {
                if c >= bb {
                    need |= 1 << (c - bb);
                }
                c < bb
            });
        }
        let mut high = Vec::new();
        high_qubits(&op, &mut high);
        high.sort_unstable();
        self.apply_run(&[&op], &high, need);
    }

    /// Applies a run of unitaries whose high qubits (sorted) are `high`, only on
    /// the blocks whose index has all the bits of `need`.
    fn apply_run(&mut self, run: &[&OpKind], high: &[usize], need: usize) {
        let (block, h) = (self.block, high.len());
        let bb = block.trailing_zeros() as usize;
        // Global qubit → position in the local buffer: the low ones stay as they
        // are, the r-th high qubit moves to position `bb + r`.
        let local: Vec<OpKind> =
            run.iter().map(|op| remap(op, &|q| high.iter().position(|&x| x == q as usize).map_or(q, |r| (bb + r) as u32))).collect();
        // Positions of the high qubits within the BLOCK index.
        let hb: Vec<usize> = high.iter().map(|q| q - bb).collect();
        let members = 1usize << h;
        let (pre, pim, psc) = (DisjointPtr::new(&mut self.re), DisjointPtr::new(&mut self.im), DisjointPtr::new(&mut self.scale));
        let n_blocks = self.scale.len();
        (0..n_blocks >> h).into_par_iter().for_each_init(
            || (vec![0f32; block * members], vec![0f32; block * members]),
            |(lr, li), g| {
                let base = insert_zero_bits(g, &hb);
                if base & need != need {
                    return;
                }
                let block_of = |j: usize| base | hb.iter().enumerate().fold(0usize, |a, (r, &p)| a | ((j >> r) & 1) << p);
                // SAFETY: `base` has zeros in the bits `hb` and `block_of` only sets
                // those bits ⇒ distinct groups touch distinct blocks. Each block is the
                // range [b·block, (b+1)·block) of re/im and element `b` of scale, all
                // in range.
                unsafe {
                    for j in 0..members {
                        let b = block_of(j);
                        let sr = std::slice::from_raw_parts(pre.at(b * block), block);
                        let si = std::slice::from_raw_parts(pim.at(b * block), block);
                        decode(sr, si, *psc.at(b), &mut lr[j * block..(j + 1) * block], &mut li[j * block..(j + 1) * block]);
                    }
                    for op in &local {
                        apply_unitary(lr, li, op, false);
                    }
                    for j in 0..members {
                        let b = block_of(j);
                        let dr = std::slice::from_raw_parts_mut(pre.at(b * block), block);
                        let di = std::slice::from_raw_parts_mut(pim.at(b * block), block);
                        *psc.at(b) = encode(&lr[j * block..(j + 1) * block], &li[j * block..(j + 1) * block], dr, di);
                    }
                }
            },
        );
    }

    /// Walks the decompressed state group by group (read-only) and reduces.
    /// `high` are the high qubits that must end up inside the local buffer.
    fn fold_groups<R: Send, F: Fn(usize, &[f32], &[f32]) -> R + Sync>(&self, high: &[usize], f: F, reduce: impl Fn(R, R) -> R + Sync + Send, zero: impl Fn() -> R + Sync + Send) -> R {
        let block = self.block;
        let bb = block.trailing_zeros() as usize;
        let hb: Vec<usize> = high.iter().map(|q| q - bb).collect();
        let members = 1usize << hb.len();
        (0..self.scale.len() >> hb.len())
            .into_par_iter()
            .map_init(
                || (vec![0f32; block * members], vec![0f32; block * members]),
                |(lr, li), g| {
                    let base = insert_zero_bits(g, &hb);
                    for j in 0..members {
                        let b = base | hb.iter().enumerate().fold(0usize, |a, (r, &p)| a | ((j >> r) & 1) << p);
                        decode(
                            &self.re[b * block..(b + 1) * block],
                            &self.im[b * block..(b + 1) * block],
                            self.scale[b],
                            &mut lr[j * block..(j + 1) * block],
                            &mut li[j * block..(j + 1) * block],
                        );
                    }
                    f(base, lr, li)
                },
            )
            .reduce(zero, reduce)
    }

    /// Probability of 0 and of 1 of qubit `q`, over what the pending collapses leave.
    fn populations(&self, q: usize) -> [f64; 2] {
        let block = self.block;
        let [(mask, value), (high, wanted)] = self.pending.split(block);
        let add = |a: [f64; 2], b: [f64; 2]| [a[0] + b[0], a[1] + b[1]];
        (0..self.scale.len())
            .into_par_iter()
            .with_min_len(16)
            .map_init(
                || (vec![0f32; block], vec![0f32; block]),
                |(r, i), b| {
                    let mut p = [0f64; 2];
                    if b & high != wanted || self.scale[b] == 0.0 {
                        return p;
                    }
                    decode(&self.re[b * block..][..block], &self.im[b * block..][..block], self.scale[b], r, i);
                    let inside = 1usize << q < block;
                    if mask == 0 {
                        let [p0, p1] = populations(r, i, if inside { q } else { 0 }, false);
                        if inside {
                            return [p0, p1];
                        }
                        p[(b * block) >> q & 1] = p0 + p1;
                        return p;
                    }
                    let mut j = value;
                    while j < block {
                        p[(b * block + j) >> q & 1] += (r[j] as f64).powi(2) + (i[j] as f64).powi(2);
                        // Next index with the measured bits in place: they let the carry through.
                        j = (((j | mask) + 1) & !mask) | value;
                    }
                    p
                },
            )
            .reduce(|| [0.0; 2], add)
    }

    /// Writes the pending collapses to memory. Everything that reads or changes the
    /// amplitudes calls it first.
    fn settle(&mut self) {
        self.known = None;
        let pending = std::mem::take(&mut self.pending);
        if pending.mask == 0 {
            return;
        }
        let (block, scale) = (self.block, pending.scale());
        let [(mask, value), (high, wanted)] = pending.split(block);
        self.re.par_chunks_mut(block).zip(self.im.par_chunks_mut(block)).zip(self.scale.par_iter_mut()).enumerate().with_min_len(16).for_each_init(
            || (vec![0f32; block], vec![0f32; block]),
            |(lr, li), (b, ((r, i), sc))| {
                // The high qubits choose blocks: their scale is all there is to change.
                *sc = if b & high == wanted { *sc * scale } else { 0.0 };
                if mask == 0 || *sc == 0.0 {
                    return;
                }
                decode(r, i, *sc, lr, li);
                for (j, (x, y)) in lr.iter_mut().zip(li.iter_mut()).enumerate() {
                    let k = if j & mask == value { 1.0 } else { 0.0 };
                    (*x, *y) = (*x * k, *y * k);
                }
                *sc = encode(lr, li, r, i);
            },
        );
    }
}

impl StateBackend for BlockFp16Backend {
    fn kind(&self) -> BackendKind {
        BackendKind::BlockFp16
    }
    fn num_qubits(&self) -> usize {
        self.n
    }
    fn reset(&mut self) {
        (self.known, self.pending) = (None, Projection::default());
        self.re.par_iter_mut().for_each(|v| *v = f16::ZERO);
        self.im.par_iter_mut().for_each(|v| *v = f16::ZERO);
        self.scale.par_iter_mut().for_each(|v| *v = 0.0);
        self.re[0] = f16::ONE;
        self.scale[0] = 1.0;
    }
    fn apply(&mut self, op: &OpKind) -> Result<(), EngineError> {
        self.apply_batch(&[op])
    }
    fn apply_batch(&mut self, ops: &[&OpKind]) -> Result<(), EngineError> {
        if let Some(bad) = ops.iter().find(|op| !fits(op, self.n)) {
            return Err(reject_non_gate(bad));
        }
        self.settle();
        // As many gates as possible each time the state is decompressed.
        for sweep in crate::sweep::plan(ops, BLOCK_BITS, MAX_HIGH) {
            // (one with more high qubits than that comes alone)
            let mut high = Vec::new();
            high_qubits(sweep.ops[0], &mut high);
            if high.len() > MAX_HIGH { self.apply_wide(sweep.ops[0]) } else { self.apply_run(&sweep.ops, &sweep.high, 0) }
        }
        Ok(())
    }
    fn prob_one(&mut self, q: usize) -> f64 {
        let [p0, p1] = self.populations(q);
        self.known = Some((q, [p0, p1]));
        p1 / (p0 + p1).max(1e-300)
    }
    fn collapse(&mut self, q: usize, outcome: u8) {
        let p = match self.known.take() {
            Some((of, p)) if of == q => p,
            _ => self.populations(q),
        };
        self.pending.add(q, outcome, p[outcome as usize & 1]);
        // An impossible outcome: erase the state now, before another one selects it again.
        if self.pending.weight <= 0.0 {
            self.settle();
        }
    }
    fn snapshot(&mut self, top_k: usize) -> Snapshot {
        self.settle();
        let mut norm = 1.0;
        // The qubits inside a block come all from the same decompression, and the
        // others a few at a time.
        let bb = self.block.trailing_zeros() as usize;
        let add = |mut a: Vec<Sum4>, b: Vec<Sum4>| {
            a.iter_mut().zip(b).for_each(|(x, y)| *x = add4(*x, y));
            a
        };
        let view = |high: &[usize], from: usize, to: usize| {
            self.fold_groups(high, |_, r, i| (from..to).map(|k| reduced_density(r, i, k, false)).collect(), add, || vec![[0.0; 4]; to - from])
        };
        let mut densities: Vec<Sum4> = view(&[], 0, bb);
        for high in (bb..self.n).collect::<Vec<_>>().chunks(MAX_HIGH) {
            densities.extend(view(high, bb, bb + high.len()));
        }
        let qubits = densities
            .into_iter()
            .map(|[p0, p1, re10, im10]| {
                norm = p0 + p1;
                QubitTelemetry::from_rho(p0, p1, re10, im10)
            })
            .collect();
        let block = self.block;
        let merge = |mut a: Vec<BasisEntry>, b: Vec<BasisEntry>| {
            a.extend(b);
            a.sort_unstable_by(|x, y| y.prob.total_cmp(&x.prob).then(x.index.cmp(&y.index)));
            a.truncate(top_k);
            a
        };
        let top = self.fold_groups(
            &[],
            |b, r, i| {
                let mut local: Vec<BasisEntry> = (0..block)
                    .filter(|&j| r[j] * r[j] + i[j] * i[j] > negligible(self.re.len()))
                    .map(|j| BasisEntry { index: (b * block + j) as u64, prob: r[j] * r[j] + i[j] * i[j], phase: i[j].atan2(r[j]) })
                    .collect();
                local.sort_unstable_by(|x, y| y.prob.total_cmp(&x.prob).then(x.index.cmp(&y.index)));
                local.truncate(top_k);
                local
            },
            merge,
            Vec::new,
        );
        // The "fidelity" of a lossy backend is estimated from the retained norm.
        Snapshot { qubits, top, fidelity: (norm as f32).min(1.0), norm_sqr: norm as f32, ..Default::default() }
    }
    fn norm_sqr(&mut self) -> f64 {
        self.settle();
        let [p0, p1] = self.populations(0);
        p0 + p1
    }
    fn amplitude(&mut self, basis: u64) -> C64 {
        self.settle();
        let i = basis as usize;
        let s = self.scale[i / self.block] as f64;
        C64::new(self.re[i].to_f64() * s, self.im[i].to_f64() * s)
    }
    fn sample_basis(&mut self, draws: &[f64]) -> Option<Vec<u64>> {
        self.settle();
        // As `sample_sorted`: first the weight of each block, then the draws, which
        // come in order, only look inside the blocks they fall in.
        let block = self.block;
        let mut sums = vec![0f64; self.scale.len()];
        sums.par_iter_mut().enumerate().for_each_init(
            || (vec![0f32; block], vec![0f32; block]),
            |(r, i), (b, sum)| {
                decode(&self.re[b * block..][..block], &self.im[b * block..][..block], self.scale[b], r, i);
                *sum = r.iter().zip(i.iter()).map(|(x, y)| (*x as f64).powi(2) + (*y as f64).powi(2)).sum();
            },
        );
        let total: f64 = sums.iter().sum();
        let (mut b, mut before, mut out) = (0, 0.0, Vec::with_capacity(draws.len()));
        let (mut r, mut i) = (vec![0f32; block], vec![0f32; block]);
        let mut rest = draws;
        while !rest.is_empty() {
            while b + 1 < sums.len() && before + sums[b] <= rest[0] * total {
                before += sums[b];
                b += 1;
            }
            let last = b + 1 == sums.len();
            let here = if last { rest.len() } else { rest.partition_point(|u| u * total < before + sums[b]) }.max(1);
            decode(&self.re[b * block..][..block], &self.im[b * block..][..block], self.scale[b], &mut r, &mut i);
            let inside: Vec<f64> = rest[..here].iter().map(|u| ((u * total - before) / sums[b].max(1e-300)).clamp(0.0, 1.0)).collect();
            out.extend(sample_sorted(&r, &i, &inside).into_iter().map(|j| (b * block) as u64 + j));
            rest = &rest[here..];
        }
        Some(out)
    }
    fn fork(&mut self) -> Option<Box<dyn StateBackend>> {
        self.settle();
        Some(Box::new(BlockFp16Backend { n: self.n, block: self.block, re: self.re.clone(), im: self.im.clone(), scale: self.scale.clone(), known: None, pending: Projection::default() }))
    }
    fn copy_from(&mut self, other: &mut dyn StateBackend) -> bool {
        let Some(other) = (other as &mut dyn std::any::Any).downcast_mut::<Self>().filter(|o| o.n == self.n) else { return false };
        other.settle();
        (self.known, self.pending) = (None, Projection::default());
        self.re.copy_from_slice(&other.re);
        self.im.copy_from_slice(&other.im);
        self.scale.copy_from_slice(&other.scale);
        true
    }
    fn memory_bytes(&self) -> usize {
        (self.re.len() + self.im.len()) * 2 + self.scale.len() * 4
    }
}
