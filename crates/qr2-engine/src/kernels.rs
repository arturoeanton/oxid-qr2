//! Statevector kernels with a **Struct of Arrays** layout and lock-free parallelism.
//!
//! ## Why SoA and not `Vec<Complex<f32>>` (AoS)
//! With AoS the memory looks like `re0 im0 re1 im1 …`. A 128-bit NEON register
//! loads 4 `f32`: two *interleaved* complexes, and multiplying requires
//! de-interleaving them (shuffles) on every iteration. With SoA (separate
//! `re[]` and `im[]`) one register loads 4 contiguous real parts and another 4
//! imaginary ones: the complex product is purely vertical `mul`/`fma`, which
//! LLVM auto-vectorizes without help. Besides, many gates (X, CNOT, swap)
//! only *move* amplitudes: in SoA that is one `memcpy` per array.
//!
//! ## Single precision end to end
//! Amplitudes are stored in `f32` (half the RAM ⇒ +1 qubit) and the
//! matrix×amplitude products are also done in `f32`: this way a NEON register
//! processes 4 amplitudes per instruction instead of 2, with no conversions.
//! This is what high-performance simulators do in `complex64` mode. The
//! error per gate is on the order of one ULP (~10⁻⁷) and is unbiased, so
//! after thousands of gates the norm drift stays below 10⁻⁵ (the IDE shows
//! it live). Sums that *accumulate* over the whole state (probabilities,
//! norm) are done in `f64`.
//!
//! ## How it is parallelized without data races
//! A gate on qubit `t` mixes amplitude `i` (bit `t` = 0) with `i + 2^t`. The
//! array is split into blocks of `2^{t+1}`; each block is divided with
//! `split_at_mut` into a low half and a high half, which are *disjoint* `&mut`:
//! the compiler proves the absence of races.
//! * **low stride** (small blocks): `rayon` distributes *whole blocks* among threads.
//! * **high stride** (a few giant blocks): parallelism goes *inside* the
//!   block, distributing aligned chunks of both halves.

//!
//! All kernels are free functions over a pair of slices `(re, im)`: the same
//! code serves the full state ([`crate::soa`]), a *tile* that fits in cache
//! (cache blocking), a group of decompressed blocks
//! ([`crate::fp16`]) and the memory shared with the GPU
//! ([`crate::metal`]).

use crate::telemetry::BasisEntry;
use qr2_lang::math::*;
use qr2_lang::OpKind;
use rayon::prelude::*;

/// Chunk size for distributing work: 16 Ki amplitudes = 64 KiB per array (fits in L1/L2).
pub const CHUNK: usize = 1 << 14;
/// Below this it is not worth waking up the thread pool.
pub const SEQ_MAX: usize = 1 << 14;
/// Minimum number of blocks to parallelize "by blocks" when they are larger than `CHUNK`.
const MIN_PAR_BLOCKS: usize = 16;

// ---------------------------------------------------------------------------
// Drivers: they walk the array handing out pairs (low half, high half)
// ---------------------------------------------------------------------------

/// Calls `f(base, re_lo, im_lo, re_hi, im_hi)` for disjoint chunks that cover
/// the whole state. Element `j` of `*_lo` is the amplitude with global index
/// `base + j` (bit `t` = 0) and its partner `base + j + 2^t` is element `j` of
/// `*_hi`. `base` is always a multiple of the chunk length.
pub fn drive_pairs<F>(re: &mut [f32], im: &mut [f32], t: usize, par: bool, f: F)
where
    F: Fn(usize, &mut [f32], &mut [f32], &mut [f32], &mut [f32]) + Sync + Send,
{
    let n = re.len();
    let half = 1usize << t;
    let block = half << 1;
    let seq = |base: usize, r: &mut [f32], i: &mut [f32]| {
        for (bi, (rb, ib)) in r.chunks_mut(block).zip(i.chunks_mut(block)).enumerate() {
            let (rl, rh) = rb.split_at_mut(half);
            let (il, ih) = ib.split_at_mut(half);
            f(base + bi * block, rl, il, rh, ih);
        }
    };
    if !par || n <= SEQ_MAX {
        seq(0, re, im);
    } else if block <= CHUNK || n / block >= MIN_PAR_BLOCKS {
        // Low stride: each thread receives one or more complete blocks.
        let c = block.max(CHUNK);
        re.par_chunks_mut(c).zip(im.par_chunks_mut(c)).enumerate().for_each(|(ci, (r, i))| seq(ci * c, r, i));
    } else {
        // High stride: a few huge blocks; parallelize inside each one.
        for (bi, (rb, ib)) in re.chunks_mut(block).zip(im.chunks_mut(block)).enumerate() {
            let (rl, rh) = rb.split_at_mut(half);
            let (il, ih) = ib.split_at_mut(half);
            (rl.par_chunks_mut(CHUNK), il.par_chunks_mut(CHUNK), rh.par_chunks_mut(CHUNK), ih.par_chunks_mut(CHUNK))
                .into_par_iter()
                .enumerate()
                .for_each(|(ci, (a, b, c, d))| f(bi * block + ci * CHUNK, a, b, c, d));
        }
    }
}

pub type Sum4 = [f64; 4];
pub fn add4(a: Sum4, b: Sum4) -> Sum4 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3]]
}

/// Read-only version of [`drive_pairs`] that reduces by adding 4 `f64` accumulators.
pub fn fold_pairs<F>(re: &[f32], im: &[f32], t: usize, par: bool, f: F) -> Sum4
where
    F: Fn(&[f32], &[f32], &[f32], &[f32]) -> Sum4 + Sync + Send,
{
    let n = re.len();
    let half = 1usize << t;
    let block = half << 1;
    let seq = |r: &[f32], i: &[f32]| {
        let mut acc = [0.0; 4];
        for (rb, ib) in r.chunks(block).zip(i.chunks(block)) {
            let (rl, rh) = rb.split_at(half);
            let (il, ih) = ib.split_at(half);
            acc = add4(acc, f(rl, il, rh, ih));
        }
        acc
    };
    if !par || n <= SEQ_MAX {
        seq(re, im)
    } else if block <= CHUNK || n / block >= MIN_PAR_BLOCKS {
        let c = block.max(CHUNK);
        re.par_chunks(c).zip(im.par_chunks(c)).map(|(r, i)| seq(r, i)).reduce(|| [0.0; 4], add4)
    } else {
        let mut acc = [0.0; 4];
        for (rb, ib) in re.chunks(block).zip(im.chunks(block)) {
            let (rl, rh) = rb.split_at(half);
            let (il, ih) = ib.split_at(half);
            let part = (rl.par_chunks(CHUNK), il.par_chunks(CHUNK), rh.par_chunks(CHUNK), ih.par_chunks(CHUNK))
                .into_par_iter()
                .map(|(a, b, c, d)| f(a, b, c, d))
                .reduce(|| [0.0; 4], add4);
            acc = add4(acc, part);
        }
        acc
    }
}

/// Walks, within a chunk `[base, base+len)`, the contiguous runs of indices
/// whose control bits (`cmask`) are all 1.
/// Without controls it is a single run: the inner loop stays vectorizable.
#[inline]
fn control_runs(base: usize, len: usize, cmask: usize, mut body: impl FnMut(usize, usize)) {
    let hi = cmask & !(len - 1);
    if base & hi != hi {
        return; // a "high" control is 0 for the whole chunk: nothing to do
    }
    let lo = cmask & (len - 1);
    if lo == 0 {
        body(0, len);
        return;
    }
    let run = 1usize << lo.trailing_zeros();
    let mut s = 0;
    while s < len {
        if s & lo == lo {
            body(s, s + run);
        }
        s += run;
    }
}

/// The 8 halves of an amplitude quartet for a 2-qubit gate `(lo, hi)`: index
/// `bit_lo + 2·bit_hi`, first the real parts and then the imaginary ones.
type Quad<'a> = [&'a mut [f32]; 8];

fn quads_inner<F: Fn(Quad)>(r0: &mut [f32], i0: &mut [f32], r1: &mut [f32], i1: &mut [f32], hl: usize, f: &F) {
    let it = r0.chunks_mut(2 * hl).zip(i0.chunks_mut(2 * hl)).zip(r1.chunks_mut(2 * hl)).zip(i1.chunks_mut(2 * hl));
    for (((a, b), c), d) in it {
        let (a0, a1) = a.split_at_mut(hl);
        let (b0, b1) = b.split_at_mut(hl);
        let (c0, c1) = c.split_at_mut(hl);
        let (d0, d1) = d.split_at_mut(hl);
        f([a0, a1, c0, c1, b0, b1, d0, d1]);
    }
}

fn quads_seq<F: Fn(Quad)>(re: &mut [f32], im: &mut [f32], hl: usize, hh: usize, f: &F) {
    for (rb, ib) in re.chunks_mut(2 * hh).zip(im.chunks_mut(2 * hh)) {
        let (r0, r1) = rb.split_at_mut(hh);
        let (i0, i1) = ib.split_at_mut(hh);
        quads_inner(r0, i0, r1, i1, hl, f);
    }
}

/// Driver for 2-qubit gates `lo < hi`: same principle as [`drive_pairs`] but
/// with two levels of `split_at_mut` (three regimes, depending on how high
/// both strides are).
fn drive_quads<F>(re: &mut [f32], im: &mut [f32], lo: usize, hi: usize, par: bool, f: F)
where
    F: Fn(Quad) + Sync + Send,
{
    let n = re.len();
    let (hl, hh) = (1usize << lo, 1usize << hi);
    let block = 2 * hh;
    if !par || n <= SEQ_MAX {
        quads_seq(re, im, hl, hh, &f);
    } else if block <= CHUNK || n / block >= MIN_PAR_BLOCKS {
        let c = block.max(CHUNK);
        re.par_chunks_mut(c).zip(im.par_chunks_mut(c)).for_each(|(r, i)| quads_seq(r, i, hl, hh, &f));
    } else {
        for (rb, ib) in re.chunks_mut(block).zip(im.chunks_mut(block)) {
            let (r0, r1) = rb.split_at_mut(hh);
            let (i0, i1) = ib.split_at_mut(hh);
            if 2 * hl <= CHUNK || hh / (2 * hl) >= MIN_PAR_BLOCKS {
                let c = (2 * hl).max(CHUNK);
                (r0.par_chunks_mut(c), i0.par_chunks_mut(c), r1.par_chunks_mut(c), i1.par_chunks_mut(c))
                    .into_par_iter()
                    .for_each(|(a, b, c, d)| quads_inner(a, b, c, d, hl, &f));
            } else {
                // Both qubits high: 8 large halves, all chunked in parallel.
                let it = r0.chunks_mut(2 * hl).zip(i0.chunks_mut(2 * hl)).zip(r1.chunks_mut(2 * hl)).zip(i1.chunks_mut(2 * hl));
                for (((a, b), c), d) in it {
                    let (a0, a1) = a.split_at_mut(hl);
                    let (b0, b1) = b.split_at_mut(hl);
                    let (c0, c1) = c.split_at_mut(hl);
                    let (d0, d1) = d.split_at_mut(hl);
                    (
                        a0.par_chunks_mut(CHUNK),
                        a1.par_chunks_mut(CHUNK),
                        c0.par_chunks_mut(CHUNK),
                        c1.par_chunks_mut(CHUNK),
                        b0.par_chunks_mut(CHUNK),
                        b1.par_chunks_mut(CHUNK),
                        d0.par_chunks_mut(CHUNK),
                        d1.par_chunks_mut(CHUNK),
                    )
                        .into_par_iter()
                        .for_each(|(p0, p1, p2, p3, p4, p5, p6, p7)| f([p0, p1, p2, p3, p4, p5, p6, p7]));
                }
            }
        }
    }
}

/// 1-qubit gate with a control mask. Picks the cheapest kernel according to
/// the structure of the matrix.
pub fn gate1(re: &mut [f32], im: &mut [f32], m: &Mat2, t: usize, cmask: usize, par: bool) {
    let [[m00, m01], [m10, m11]] = *m;
    let zero = |c: C64| c.re == 0.0 && c.im == 0.0;
    if zero(m01) && zero(m10) {
        // --- Diagonal: does not mix amplitudes, only multiplies them by a phase.
        let scale_lo = m00 != C64::ONE;
        let mul = |r: &mut [f32], i: &mut [f32], c: C64| {
            let (cr, ci) = (c.re as f32, c.im as f32);
            for (a, b) in r.iter_mut().zip(i.iter_mut()) {
                let (x, y) = (*a, *b);
                *a = cr * x - ci * y;
                *b = cr * y + ci * x;
            }
        };
        drive_pairs(re, im, t, par, |base, rl, il, rh, ih| {
            control_runs(base, rl.len(), cmask, |s, e| {
                if scale_lo {
                    mul(&mut rl[s..e], &mut il[s..e], m00);
                }
                // `phase(θ)`, `Z`, `S`, `T`: the |0> half is not even touched.
                mul(&mut rh[s..e], &mut ih[s..e], m11);
            });
        });
    } else if zero(m00) && zero(m11) && m01 == C64::ONE && m10 == C64::ONE {
        // --- X / CNOT / Toffoli: pure permutation, it is a memory swap.
        drive_pairs(re, im, t, par, |base, rl, il, rh, ih| {
            control_runs(base, rl.len(), cmask, |s, e| {
                rl[s..e].swap_with_slice(&mut rh[s..e]);
                il[s..e].swap_with_slice(&mut ih[s..e]);
            });
        });
    } else {
        // --- General 2×2: (a, b) → (m00·a + m01·b, m10·a + m11·b).
        // Four contiguous `f32` streams with no dependencies between iterations:
        // LLVM vectorizes it 4 amplitudes at a time.
        let f = |c: C64| (c.re as f32, c.im as f32);
        let ((ar_, ai_), (br_, bi_), (cr_, ci_), (dr_, di_)) = (f(m00), f(m01), f(m10), f(m11));
        drive_pairs(re, im, t, par, |base, rl, il, rh, ih| {
            control_runs(base, rl.len(), cmask, |s, e| {
                let (rl, il, rh, ih) = (&mut rl[s..e], &mut il[s..e], &mut rh[s..e], &mut ih[s..e]);
                let n = rl.len();
                let (il, rh, ih) = (&mut il[..n], &mut rh[..n], &mut ih[..n]);
                for j in 0..n {
                    let (xr, xi, yr, yi) = (rl[j], il[j], rh[j], ih[j]);
                    rl[j] = ar_ * xr - ai_ * xi + br_ * yr - bi_ * yi;
                    il[j] = ar_ * xi + ai_ * xr + br_ * yi + bi_ * yr;
                    rh[j] = cr_ * xr - ci_ * xi + dr_ * yr - di_ * yi;
                    ih[j] = cr_ * xi + ci_ * xr + dr_ * yi + di_ * yr;
                }
            });
        });
    }
}


/// Dense 4×4 gate on `(a, b)` (basis index `bit_a + 2·bit_b`).
pub fn gate2(re: &mut [f32], im: &mut [f32], a: usize, b: usize, m: &Mat4, par: bool) {
    // Normalize to (lo, hi) with lo < hi.
    let m = if a < b { *m } else { mat4_swap_qubits(m) };
    let (lo, hi) = (a.min(b), a.max(b));
    // The matrix, split into `f32` real and imaginary parts. Zeros are kept as
    // exact zeros: many fused 4×4 matrices are sparse.
    let (mut mr, mut mi) = ([[0f32; 4]; 4], [[0f32; 4]; 4]);
    for row in 0..4 {
        for col in 0..4 {
            mr[row][col] = m[row][col].re as f32;
            mi[row][col] = m[row][col].im as f32;
        }
    }
    drive_quads(re, im, lo, hi, par, |q: Quad| {
        let [r0, r1, r2, r3, i0, i1, i2, i3] = q;
        let n = r0.len();
        // Same length for all eight streams: with no bounds checks, the loop stays
        // vectorizable (each iteration is independent of the others).
        let (r1, r2, r3, i0, i1, i2, i3) = (&mut r1[..n], &mut r2[..n], &mut r3[..n], &mut i0[..n], &mut i1[..n], &mut i2[..n], &mut i3[..n]);
        for j in 0..n {
            let vr = [r0[j], r1[j], r2[j], r3[j]];
            let vi = [i0[j], i1[j], i2[j], i3[j]];
            let row = |k: usize| {
                let (a, b) = (&mr[k], &mi[k]);
                (
                    a[0] * vr[0] - b[0] * vi[0] + a[1] * vr[1] - b[1] * vi[1] + a[2] * vr[2] - b[2] * vi[2] + a[3] * vr[3] - b[3] * vi[3],
                    a[0] * vi[0] + b[0] * vr[0] + a[1] * vi[1] + b[1] * vr[1] + a[2] * vi[2] + b[2] * vr[2] + a[3] * vi[3] + b[3] * vr[3],
                )
            };
            let (o0, o1, o2, o3) = (row(0), row(1), row(2), row(3));
            r0[j] = o0.0;
            i0[j] = o0.1;
            r1[j] = o1.0;
            i1[j] = o1.1;
            r2[j] = o2.0;
            i2[j] = o2.1;
            r3[j] = o3.0;
            i3[j] = o3.1;
        }
    });
}


/// Reduced density matrix of qubit `k` by partial trace.
///
/// `ρ_k[s][s'] = Σ_rest ψ(s, rest) · conj(ψ(s', rest))`. Each `(lo, hi)` pair
/// from the driver is precisely `(ψ(0,rest), ψ(1,rest))` for a fixed `rest`,
/// so it is enough to accumulate `|lo|²`, `|hi|²` and `conj(lo)·hi`.
pub fn reduced_density(re: &[f32], im: &[f32], k: usize, par: bool) -> Sum4 {
    fold_pairs(re, im, k, par, |rl, il, rh, ih| {
        let (mut p0, mut p1, mut re10, mut im10) = (0f64, 0f64, 0f64, 0f64);
        for (((a, b), c), d) in rl.iter().zip(il).zip(rh).zip(ih) {
            let (ar, ai, br, bi) = (*a as f64, *b as f64, *c as f64, *d as f64);
            p0 += ar * ar + ai * ai;
            p1 += br * br + bi * bi;
            re10 += ar * br + ai * bi; // Re(conj(a)·b)
            im10 += ar * bi - ai * br; // Im(conj(a)·b)
        }
        [p0, p1, re10, im10]
    })
}


/// Probability below which a basis state of `len` is not worth listing. In a
/// uniform superposition of many qubits every one of them is tiny.
pub fn negligible(len: usize) -> f32 {
    (0.1 / len as f32).min(1e-9)
}

pub fn top_states(re: &[f32], im: &[f32], k: usize) -> Vec<BasisEntry> {
    if k == 0 {
        return vec![];
    }
    // Each chunk keeps its k best; they are merged afterwards.
    let merge = |mut a: Vec<(f32, usize)>, b: Vec<(f32, usize)>| {
        a.extend(b);
        a.sort_unstable_by(|x, y| y.0.total_cmp(&x.0).then(x.1.cmp(&y.1)));
        a.truncate(k);
        a
    };
    let best = re
        .par_chunks(CHUNK)
        .zip(im.par_chunks(CHUNK))
        .enumerate()
        .map(|(ci, (r, i))| {
            let mut local: Vec<(f32, usize)> = Vec::with_capacity(k + 1);
            let mut floor = negligible(re.len());
            for j in 0..r.len() {
                let p = r[j] * r[j] + i[j] * i[j];
                if p > floor {
                    local.push((p, ci * CHUNK + j));
                    if local.len() > 4 * k {
                        local.sort_unstable_by(|x, y| y.0.total_cmp(&x.0));
                        local.truncate(k);
                        floor = local[k - 1].0;
                    }
                }
            }
            local.sort_unstable_by(|x, y| y.0.total_cmp(&x.0).then(x.1.cmp(&y.1)));
            local.truncate(k);
            local
        })
        .reduce(Vec::new, merge);
    best.into_iter()
        .map(|(p, idx)| BasisEntry { index: idx as u64, prob: p, phase: im[idx].atan2(re[idx]) })
        .collect()
}


/// Pointer that can be shared between threads, for kernels whose accesses are
/// disjoint **by arithmetic construction** (not expressible with `split_at_mut`).
#[derive(Clone, Copy)]
pub struct DisjointPtr<T>(*mut T);
// SAFETY: the user guarantees that different threads touch different indices.
unsafe impl<T> Send for DisjointPtr<T> {}
unsafe impl<T> Sync for DisjointPtr<T> {}
impl<T> DisjointPtr<T> {
    pub fn new(slice: &mut [T]) -> Self {
        DisjointPtr(slice.as_mut_ptr())
    }
    /// # Safety
    /// `i` must be in range and no other thread may access `i` at the same time.
    #[inline]
    pub unsafe fn at(&self, i: usize) -> *mut T {
        self.0.add(i)
    }
}

/// Inserts a 0 bit at each position in `sorted` (ascending): turns the group
/// number `g` into the base index whose active qubits are 0.
#[inline]
pub fn insert_zero_bits(mut g: usize, sorted: &[usize]) -> usize {
    for &q in sorted {
        let low = g & ((1usize << q) - 1);
        g = ((g >> q) << (q + 1)) | low;
    }
    g
}

/// Dense unitary on `k ≤ 4` arbitrary qubits in **a single sweep**.
///
/// Flat, purely bitwise 1D indexing: group `g` gathers the `2^k` amplitudes
/// `base(g) | offs[j]`, they are multiplied by the matrix and written back.
/// There is no `reshape` and there are no multidimensional views.
pub fn gatek(re: &mut [f32], im: &mut [f32], qubits: &[u32], m: &[C64], par: bool) {
    let k = qubits.len();
    assert!((1..=4).contains(&k), "gatek supports 1 to 4 qubits");
    let dim = 1usize << k;
    let n = re.len();
    let mut sorted: Vec<usize> = qubits.iter().map(|&q| q as usize).collect();
    sorted.sort_unstable();
    let mut offs = [0usize; 16];
    for (j, off) in offs.iter_mut().enumerate().take(dim) {
        *off = qubits.iter().enumerate().fold(0, |a, (b, &q)| a | ((j >> b) & 1) << q);
    }
    let (pr, pi) = (DisjointPtr::new(re), DisjointPtr::new(im));
    let (mr, mi): (Vec<f32>, Vec<f32>) = m.iter().map(|c| (c.re as f32, c.im as f32)).unzip();
    let body = |g: usize| {
        let base = insert_zero_bits(g, &sorted);
        let (mut vr, mut vi) = ([0f32; 16], [0f32; 16]);
        // SAFETY: `base` has zeros at the active qubits and `offs[j]` only sets
        // those bits, so the sets {base(g) | offs[j]} of different groups are
        // disjoint and all < n = 2^(bits of g + k).
        unsafe {
            for j in 0..dim {
                vr[j] = *pr.at(base | offs[j]);
                vi[j] = *pi.at(base | offs[j]);
            }
            for row in 0..dim {
                let (a, b) = (&mr[row * dim..(row + 1) * dim], &mi[row * dim..(row + 1) * dim]);
                let (mut sr, mut si) = (0f32, 0f32);
                for col in 0..dim {
                    sr += a[col] * vr[col] - b[col] * vi[col];
                    si += a[col] * vi[col] + b[col] * vr[col];
                }
                *pr.at(base | offs[row]) = sr;
                *pi.at(base | offs[row]) = si;
            }
        }
    };
    if par && n > SEQ_MAX {
        (0..n >> k).into_par_iter().with_min_len(2048).for_each(body);
    } else {
        (0..n >> k).for_each(body);
    }
}

pub fn mask_of(qubits: &[u32]) -> usize {
    qubits.iter().fold(0usize, |m, &q| m | (1usize << q))
}

/// Highest qubit index the op touches (controls included).
pub fn max_qubit(op: &OpKind) -> u32 {
    match op {
        OpKind::Gate { target, controls, .. } => controls.iter().copied().fold(*target, u32::max),
        OpKind::Gate2 { a, b, .. } => *a.max(b),
        OpKind::GateK { qubits, .. } => qubits.iter().copied().max().unwrap_or(0),
        OpKind::Swap { a, b, controls } => controls.iter().copied().fold(*a.max(b), u32::max),
        _ => u32::MAX,
    }
}

/// Are all its qubits different and below `n`? The kernels below take it for granted.
pub fn fits(op: &OpKind, n: usize) -> bool {
    let mut qubits: Vec<u32> = match op {
        OpKind::Gate { target, controls, .. } => controls.iter().chain([target]).copied().collect(),
        OpKind::Gate2 { a, b, .. } => vec![*a, *b],
        OpKind::GateK { qubits, .. } => qubits.clone(),
        OpKind::Swap { a, b, controls } => controls.iter().chain([a, b]).copied().collect(),
        _ => return false,
    };
    qubits.sort_unstable();
    qubits.windows(2).all(|w| w[0] != w[1]) && qubits.last().is_none_or(|&q| (q as usize) < n)
}

/// Applies a bytecode unitary to `(re, im)`. With `par = false` it runs on the
/// current thread: this is what cache blocking uses on a tile.
pub fn apply_unitary(re: &mut [f32], im: &mut [f32], op: &OpKind, par: bool) {
    match op {
        OpKind::Gate { m, target, controls, .. } => gate1(re, im, m, *target as usize, mask_of(controls), par),
        OpKind::Gate2 { a, b, m } => gate2(re, im, *a as usize, *b as usize, m, par),
        OpKind::GateK { qubits, m } => gatek(re, im, qubits, m, par),
        OpKind::Swap { a, b, controls } => {
            // SWAP = 3 CNOTs; each one is a memory swap over ¼ of the state.
            let (a, b, c) = (*a as usize, *b as usize, mask_of(controls));
            let x = gate_x();
            gate1(re, im, &x, b, c | 1 << a, par);
            gate1(re, im, &x, a, c | 1 << b, par);
            gate1(re, im, &x, b, c | 1 << a, par);
        }
        _ => unreachable!("apply_unitary: filter with `fits` first"),
    }
}

/// Projects qubit `q` onto `outcome` and renormalizes by `1/√p`.
pub fn collapse(re: &mut [f32], im: &mut [f32], q: usize, outcome: u8, p: f64, par: bool) {
    let s = if p > 0.0 { (1.0 / p.sqrt()) as f32 } else { 0.0 };
    drive_pairs(re, im, q, par, |_, rl, il, rh, ih| {
        let (keep_r, keep_i, kill_r, kill_i) = if outcome == 0 { (rl, il, rh, ih) } else { (rh, ih, rl, il) };
        keep_r.iter_mut().for_each(|v| *v *= s);
        keep_i.iter_mut().for_each(|v| *v *= s);
        kill_r.fill(0.0);
        kill_i.fill(0.0);
    });
}

/// Draws basis indices with probability `|ψ_i|²`, one for each number in
/// `draws` (uniform in [0, 1) and sorted in ascending order).
///
/// This is the inverse of the cumulative distribution, done in two levels to
/// avoid walking the state serially: first each block is summed in parallel,
/// and then each draw only walks inside its own block. Since the draws come
/// sorted, it is all a single forward pass.
pub fn sample_sorted(re: &[f32], im: &[f32], draws: &[f64]) -> Vec<u64> {
    const BLOCK: usize = 1 << 14;
    let prob = |i: usize| (re[i] as f64).powi(2) + (im[i] as f64).powi(2);
    let sums: Vec<f64> = re.par_chunks(BLOCK).zip(im.par_chunks(BLOCK)).map(|(r, i)| r.iter().zip(i).map(|(a, b)| (*a as f64).powi(2) + (*b as f64).powi(2)).sum()).collect();
    let total: f64 = sums.iter().sum();
    let mut out = Vec::with_capacity(draws.len());
    // `before`: cumulative probability before the block; `inside`: within it, before `at`.
    let (mut block, mut before, mut at, mut inside) = (0usize, 0.0f64, 0usize, 0.0f64);
    for &u in draws {
        let target = u * total;
        while block + 1 < sums.len() && before + sums[block] <= target {
            before += sums[block];
            block += 1;
            at = 0;
            inside = 0.0;
        }
        let (base, len) = (block * BLOCK, BLOCK.min(re.len() - block * BLOCK));
        while at + 1 < len && before + inside + prob(base + at) <= target {
            inside += prob(base + at);
            at += 1;
        }
        out.push((base + at) as u64);
    }
    out
}
