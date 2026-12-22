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

use crate::simd::V;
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

/// Runs `f` on eight pairs of amplitudes at a time: `f(re_lo, im_lo, re_hi, im_hi)`.
/// The eight streams of a gate on a low qubit are interleaved in memory; they
/// are separated and put back inside the registers. Needs at least 16 amplitudes.
#[inline(always)]
fn vector_pairs(re: &mut [f32], im: &mut [f32], t: usize, par: bool, f: impl Fn([V; 4]) -> [V; 4] + Sync + Send) {
    #[inline(always)]
    fn low<const T: usize>(re: &mut [f32], im: &mut [f32], f: &impl Fn([V; 4]) -> [V; 4]) {
        for (r, i) in re.as_chunks_mut::<8>().0.as_chunks_mut::<2>().0.iter_mut().zip(im.as_chunks_mut::<8>().0.as_chunks_mut::<2>().0) {
            let (rl, rh) = V::split::<T>(V::load(&r[0]), V::load(&r[1]));
            let (il, ih) = V::split::<T>(V::load(&i[0]), V::load(&i[1]));
            let [rl, il, rh, ih] = f([rl, il, rh, ih]);
            let ((r0, r1), (i0, i1)) = (V::join::<T>(rl, rh), V::join::<T>(il, ih));
            r0.store(&mut r[0]);
            r1.store(&mut r[1]);
            i0.store(&mut i[0]);
            i1.store(&mut i[1]);
        }
    }
    if t >= 3 {
        return drive_pairs(re, im, t, par, |_, rl, il, rh, ih| {
            let it = rl.as_chunks_mut::<8>().0.iter_mut().zip(il.as_chunks_mut::<8>().0).zip(rh.as_chunks_mut::<8>().0.iter_mut().zip(ih.as_chunks_mut::<8>().0));
            for ((a, b), (c, d)) in it {
                let [x, y, z, w] = f([V::load(a), V::load(b), V::load(c), V::load(d)]);
                x.store(a);
                y.store(b);
                z.store(c);
                w.store(d);
            }
        });
    }
    drive_chunks(re, im, par, |r, i| match t {
        0 => low::<0>(r, i, &f),
        1 => low::<1>(r, i, &f),
        _ => low::<2>(r, i, &f),
    });
}

/// Hands out consecutive chunks of the state.
fn drive_chunks(re: &mut [f32], im: &mut [f32], par: bool, f: impl Fn(&mut [f32], &mut [f32]) + Sync + Send) {
    if par && re.len() > SEQ_MAX {
        re.par_chunks_mut(CHUNK).zip(im.par_chunks_mut(CHUNK)).for_each(|(r, i)| f(r, i));
    } else {
        f(re, im);
    }
}

/// Real and imaginary parts of four amplitudes, in the order of `Quad`.
type Vectors = [V; 8];

/// Like [`vector_pairs`] for a gate on two qubits `lo < hi`. Needs at least 32
/// amplitudes.
#[inline(always)]
fn vector_quads(re: &mut [f32], im: &mut [f32], lo: usize, hi: usize, par: bool, f: impl OnQuads) {
    /// Sixteen numbers with bit `hi` = 0 and the sixteen with bit `hi` = 1.
    #[inline(always)]
    fn both<const L: usize>(r: [V; 4], i: [V; 4], f: &impl OnQuads) -> ([V; 4], [V; 4]) {
        let ((r0, r1), (r2, r3)) = (V::split::<L>(r[0], r[1]), V::split::<L>(r[2], r[3]));
        let ((i0, i1), (i2, i3)) = (V::split::<L>(i[0], i[1]), V::split::<L>(i[2], i[3]));
        let [r0, r1, r2, r3, i0, i1, i2, i3] = f.on([r0, r1, r2, r3, i0, i1, i2, i3]);
        let ((a, b), (c, d)) = (V::join::<L>(r0, r1), V::join::<L>(r2, r3));
        let ((e, g), (h, k)) = (V::join::<L>(i0, i1), V::join::<L>(i2, i3));
        ([a, b, c, d], [e, g, h, k])
    }
    #[inline(always)]
    fn far<const L: usize>(r0: &mut [f32], i0: &mut [f32], r1: &mut [f32], i1: &mut [f32], f: &impl OnQuads) {
        let it = r0.as_chunks_mut::<8>().0.as_chunks_mut::<2>().0.iter_mut().zip(i0.as_chunks_mut::<8>().0.as_chunks_mut::<2>().0);
        let it = it.zip(r1.as_chunks_mut::<8>().0.as_chunks_mut::<2>().0.iter_mut().zip(i1.as_chunks_mut::<8>().0.as_chunks_mut::<2>().0));
        for ((a, b), (c, d)) in it {
            let (r, i) = both::<L>([V::load(&a[0]), V::load(&a[1]), V::load(&c[0]), V::load(&c[1])], [V::load(&b[0]), V::load(&b[1]), V::load(&d[0]), V::load(&d[1])], f);
            r[0].store(&mut a[0]);
            r[1].store(&mut a[1]);
            r[2].store(&mut c[0]);
            r[3].store(&mut c[1]);
            i[0].store(&mut b[0]);
            i[1].store(&mut b[1]);
            i[2].store(&mut d[0]);
            i[3].store(&mut d[1]);
        }
    }
    #[inline(always)]
    fn near<const L: usize, const H: usize>(re: &mut [f32], im: &mut [f32], f: &impl OnQuads) {
        for (r, i) in re.as_chunks_mut::<8>().0.as_chunks_mut::<4>().0.iter_mut().zip(im.as_chunks_mut::<8>().0.as_chunks_mut::<4>().0) {
            let open = |x: &[[f32; 8]; 4]| {
                let ((a, c), (b, d)) = (V::split::<H>(V::load(&x[0]), V::load(&x[1])), V::split::<H>(V::load(&x[2]), V::load(&x[3])));
                [a, b, c, d]
            };
            let (vr, vi) = both::<L>(open(r), open(i), f);
            let close = |v: [V; 4], x: &mut [[f32; 8]; 4]| {
                let ((a, b), (c, d)) = (V::join::<H>(v[0], v[2]), V::join::<H>(v[1], v[3]));
                a.store(&mut x[0]);
                b.store(&mut x[1]);
                c.store(&mut x[2]);
                d.store(&mut x[3]);
            };
            close(vr, r);
            close(vi, i);
        }
    }
    if lo >= 3 {
        drive_quads(re, im, lo, hi, par, |q: Quad| {
            let n = q[0].len() / 8;
            let [r0, r1, r2, r3, i0, i1, i2, i3] = q.map(|s| &mut s.as_chunks_mut::<8>().0[..n]);
            for j in 0..n {
                let v = [V::load(&r0[j]), V::load(&r1[j]), V::load(&r2[j]), V::load(&r3[j]), V::load(&i0[j]), V::load(&i1[j]), V::load(&i2[j]), V::load(&i3[j])];
                let v = f.on(v);
                v[0].store(&mut r0[j]);
                v[1].store(&mut r1[j]);
                v[2].store(&mut r2[j]);
                v[3].store(&mut r3[j]);
                v[4].store(&mut i0[j]);
                v[5].store(&mut i1[j]);
                v[6].store(&mut i2[j]);
                v[7].store(&mut i3[j]);
            }
        });
    } else if hi >= 4 {
        drive_pairs(re, im, hi, par, |_, r0, i0, r1, i1| match lo {
            0 => far::<0>(r0, i0, r1, i1, &f),
            1 => far::<1>(r0, i0, r1, i1, &f),
            _ => far::<2>(r0, i0, r1, i1, &f),
        });
    } else {
        drive_chunks(re, im, par, |r, i| match (lo, hi) {
            (0, 1) => near::<0, 1>(r, i, &f),
            (0, 2) => near::<0, 2>(r, i, &f),
            (0, _) => near::<0, 3>(r, i, &f),
            (1, 2) => near::<1, 2>(r, i, &f),
            (1, _) => near::<1, 3>(r, i, &f),
            _ => near::<2, 3>(r, i, &f),
        });
    }
}

/// States smaller than this do not fill the vectors of [`vector_quads`].
const TINY: usize = 32;

fn is_zero(c: C64) -> bool {
    c.re == 0.0 && c.im == 0.0
}

/// 1-qubit gate with a control mask. Picks the cheapest kernel according to
/// the structure of the matrix.
pub fn gate1(re: &mut [f32], im: &mut [f32], m: &Mat2, t: usize, cmask: usize, par: bool) {
    let [[m00, m01], [m10, m11]] = *m;
    let f = |c: C64| (c.re as f32, c.im as f32);
    let ((ar, ai), (br, bi), (cr, ci), (dr, di)) = (f(m00), f(m01), f(m10), f(m11));
    let diagonal = is_zero(m01) && is_zero(m10);
    let flip = is_zero(m00) && is_zero(m11) && m01 == C64::ONE && m10 == C64::ONE;
    let big = re.len() >= TINY;
    if big && cmask.is_power_of_two() && (cmask.trailing_zeros() < 3 || t < 3) {
        // With the control or the target that low, the runs of amplitudes are
        // shorter than a vector: as a gate on two qubits it does vectorize.
        return gate2(re, im, cmask.trailing_zeros() as usize, t, &mat4_controlled(m, true), par);
    }
    if big && cmask == 0 && !(flip && t >= 3) {
        if diagonal && m00 == C64::ONE {
            // `phase(θ)`, `Z`, `S`, `T`: only the |1> half changes.
            return if t >= 3 {
                drive_pairs(re, im, t, par, |_, _, _, rh, ih| multiply(rh, ih, m11))
            } else {
                vector_pairs(re, im, t, par, |[xr, xi, yr, yi]| [xr, xi, yr.times(dr).minus(yi, di), yi.times(dr).plus(yr, di)])
            };
        }
        if diagonal {
            return vector_pairs(re, im, t, par, |[xr, xi, yr, yi]| [xr.times(ar).minus(xi, ai), xi.times(ar).plus(xr, ai), yr.times(dr).minus(yi, di), yi.times(dr).plus(yr, di)]);
        }
        if [ai, bi, ci, di] == [0.0; 4] {
            // Real matrices (`h`, `ry`): half the work.
            return vector_pairs(re, im, t, par, |[xr, xi, yr, yi]| [xr.times(ar).plus(yr, br), xi.times(ar).plus(yi, br), xr.times(cr).plus(yr, dr), xi.times(cr).plus(yi, dr)]);
        }
        return vector_pairs(re, im, t, par, |[xr, xi, yr, yi]| {
            [
                xr.times(ar).minus(xi, ai).plus(yr, br).minus(yi, bi),
                xi.times(ar).plus(xr, ai).plus(yi, br).plus(yr, bi),
                xr.times(cr).minus(xi, ci).plus(yr, dr).minus(yi, di),
                xi.times(cr).plus(xr, ci).plus(yi, dr).plus(yr, di),
            ]
        });
    }
    drive_pairs(re, im, t, par, |base, rl, il, rh, ih| {
        control_runs(base, rl.len(), cmask, |s, e| {
            let (rl, il, rh, ih) = (&mut rl[s..e], &mut il[s..e], &mut rh[s..e], &mut ih[s..e]);
            if flip {
                // X / CNOT / Toffoli: pure permutation, it is a memory swap.
                rl.swap_with_slice(rh);
                il.swap_with_slice(ih);
            } else if diagonal {
                if m00 != C64::ONE {
                    multiply(rl, il, m00);
                }
                multiply(rh, ih, m11);
            } else {
                for (((a, b), c), d) in rl.iter_mut().zip(il).zip(rh).zip(ih) {
                    let (xr, xi, yr, yi) = (*a, *b, *c, *d);
                    *a = ar * xr - ai * xi + br * yr - bi * yi;
                    *b = ar * xi + ai * xr + br * yi + bi * yr;
                    *c = cr * xr - ci * xi + dr * yr - di * yi;
                    *d = cr * xi + ci * xr + dr * yi + di * yr;
                }
            }
        });
    });
}

/// Multiplies amplitudes by a number.
fn multiply(re: &mut [f32], im: &mut [f32], c: C64) {
    let (cr, ci) = (c.re as f32, c.im as f32);
    for (a, b) in re.iter_mut().zip(im) {
        let (x, y) = (*a, *b);
        *a = cr * x - ci * y;
        *b = cr * y + ci * x;
    }
}

/// Dense 4×4 gate on `(a, b)` (basis index `bit_a + 2·bit_b`).
pub fn gate2(re: &mut [f32], im: &mut [f32], a: usize, b: usize, m: &Mat4, par: bool) {
    // Normalize to (lo, hi) with lo < hi.
    let m = if a < b { *m } else { mat4_swap_qubits(m) };
    let (lo, hi) = (a.min(b), a.max(b));
    let mr = m.map(|row| row.map(|c| c.re as f32));
    let mi = m.map(|row| row.map(|c| c.im as f32));
    if re.len() < TINY {
        return drive_quads(re, im, lo, hi, par, |q: Quad| {
            let [r0, r1, r2, r3, i0, i1, i2, i3] = q;
            for j in 0..r0.len() {
                let (vr, vi) = ([r0[j], r1[j], r2[j], r3[j]], [i0[j], i1[j], i2[j], i3[j]]);
                let real = |k: usize| (0..4).map(|c| mr[k][c] * vr[c] - mi[k][c] * vi[c]).sum::<f32>();
                let imaginary = |k: usize| (0..4).map(|c| mr[k][c] * vi[c] + mi[k][c] * vr[c]).sum::<f32>();
                (r0[j], r1[j], r2[j], r3[j]) = (real(0), real(1), real(2), real(3));
                (i0[j], i1[j], i2[j], i3[j]) = (imaginary(0), imaginary(1), imaginary(2), imaginary(3));
            }
        });
    }
    // Entries of `row` that may be different from zero: many fused matrices are
    // diagonal, or do not mix the values of one of the two qubits.
    let only = |keep: fn(usize, usize) -> bool| (0..16).all(|i| keep(i >> 2, i & 3) || is_zero(m[i >> 2][i & 3]));
    if only(|r, c| r == c) {
        vector_quads(re, im, lo, hi, par, Matrix::<DIAGONAL> { mr, mi });
    } else if only(|r, c| r >> 1 == c >> 1) {
        vector_quads(re, im, lo, hi, par, Matrix::<KEEPS_HIGH> { mr, mi });
    } else if only(|r, c| r & 1 == c & 1) {
        vector_quads(re, im, lo, hi, par, Matrix::<KEEPS_LOW> { mr, mi });
    } else {
        vector_quads(re, im, lo, hi, par, Matrix::<FULL> { mr, mi });
    }
}

/// What [`vector_quads`] does to each group of four amplitudes. It is a trait and
/// not a closure to be able to demand that it is inlined: it is the inner loop.
trait OnQuads: Sync + Send {
    fn on(&self, v: Vectors) -> Vectors;
}

/// Shapes of a 4×4 matrix. With `KEEPS_HIGH` the high qubit keeps its value: there
/// is one 2×2 matrix for each. The same, with the low one, for `KEEPS_LOW`.
const DIAGONAL: u8 = 0;
const KEEPS_HIGH: u8 = 1;
const KEEPS_LOW: u8 = 2;
const FULL: u8 = 3;

struct Matrix<const SHAPE: u8> {
    mr: [[f32; 4]; 4],
    mi: [[f32; 4]; 4],
}

impl<const SHAPE: u8> Matrix<SHAPE> {
    /// `Σ m[row][col] · v[col]` over the columns that the shape allows.
    #[inline(always)]
    fn row(&self, v: &Vectors, row: usize) -> (V, V) {
        let (a, b) = (&self.mr[row], &self.mi[row]);
        let (mut r, mut i) = (v[row].times(a[row]).minus(v[4 + row], b[row]), v[4 + row].times(a[row]).plus(v[row], b[row]));
        let mut add = |c: usize| {
            r = r.plus(v[c], a[c]).minus(v[4 + c], b[c]);
            i = i.plus(v[4 + c], a[c]).plus(v[c], b[c]);
        };
        if SHAPE & 1 != 0 {
            add(row ^ 1);
        }
        if SHAPE & 2 != 0 {
            add(row ^ 2);
        }
        if SHAPE == FULL {
            add(row ^ 3);
        }
        (r, i)
    }
}

impl<const SHAPE: u8> OnQuads for Matrix<SHAPE> {
    #[inline(always)]
    fn on(&self, v: Vectors) -> Vectors {
        let (a, b, c, d) = (self.row(&v, 0), self.row(&v, 1), self.row(&v, 2), self.row(&v, 3));
        [a.0, b.0, c.0, d.0, a.1, b.1, c.1, d.1]
    }
}

struct Exchange;
impl OnQuads for Exchange {
    #[inline(always)]
    fn on(&self, [r0, r1, r2, r3, i0, i1, i2, i3]: Vectors) -> Vectors {
        [r0, r2, r1, r3, i0, i2, i1, i3]
    }
}

/// Exchanges two qubits: a quarter of the amplitudes trades places with another.
fn exchange(re: &mut [f32], im: &mut [f32], a: usize, b: usize, par: bool) {
    let (lo, hi) = (a.min(b), a.max(b));
    if lo < 3 && re.len() >= TINY {
        vector_quads(re, im, lo, hi, par, Exchange);
    } else {
        drive_quads(re, im, lo, hi, par, |[_, r1, r2, _, _, i1, i2, _]: Quad| {
            r1.swap_with_slice(r2);
            i1.swap_with_slice(i2);
        });
    }
}

/// Reduced density matrix of qubit `k` by partial trace.
///
/// `ρ_k[s][s'] = Σ_rest ψ(s, rest) · conj(ψ(s', rest))`. Each `(lo, hi)` pair
/// from the driver is precisely `(ψ(0,rest), ψ(1,rest))` for a fixed `rest`,
/// so it is enough to accumulate `|lo|²`, `|hi|²` and `conj(lo)·hi`.
pub fn reduced_density(re: &[f32], im: &[f32], k: usize, par: bool) -> Sum4 {
    /// Adds up in `f32`, eight sums side by side, and passes to `f64` often enough
    /// not to lose digits.
    #[inline(always)]
    fn total<const N: usize>(items: impl Iterator<Item = [V; 4]>, zero: V) -> Sum4 {
        let mut out = [0f64; 4];
        let mut acc = [zero; 4];
        let mut left = N;
        for [ar, ai, br, bi] in items {
            acc[0] = acc[0].plus_product(ar, ar).plus_product(ai, ai);
            acc[1] = acc[1].plus_product(br, br).plus_product(bi, bi);
            acc[2] = acc[2].plus_product(ar, br).plus_product(ai, bi); // Re(conj(a)·b)
            acc[3] = acc[3].plus_product(ar, bi).minus_product(ai, br); // Im(conj(a)·b)
            left -= 1;
            if left == 0 {
                out = add4(out, acc.map(V::sum));
                (acc, left) = ([zero; 4], N);
            }
        }
        add4(out, acc.map(V::sum))
    }
    fn near<const K: usize>(re: &[f32], im: &[f32]) -> Sum4 {
        let pairs = re.as_chunks::<8>().0.as_chunks::<2>().0.iter().zip(im.as_chunks::<8>().0.as_chunks::<2>().0);
        total::<16>(pairs.map(|(r, i)| {
            let ((ar, br), (ai, bi)) = (V::split::<K>(V::load(&r[0]), V::load(&r[1])), V::split::<K>(V::load(&i[0]), V::load(&i[1])));
            [ar, ai, br, bi]
        }), V::load(&[0.0; 8]))
    }
    if re.len() < TINY {
        return fold_pairs(re, im, k, false, |rl, il, rh, ih| {
            let mut acc = [0f64; 4];
            for (((a, b), c), d) in rl.iter().zip(il).zip(rh).zip(ih) {
                let (ar, ai, br, bi) = (*a as f64, *b as f64, *c as f64, *d as f64);
                acc = add4(acc, [ar * ar + ai * ai, br * br + bi * bi, ar * br + ai * bi, ar * bi - ai * br]);
            }
            acc
        });
    }
    if k < 3 {
        let near = [near::<0>, near::<1>, near::<2>][k];
        return if par && re.len() > SEQ_MAX {
            re.par_chunks(CHUNK).zip(im.par_chunks(CHUNK)).map(|(r, i)| near(r, i)).reduce(|| [0.0; 4], add4)
        } else {
            near(re, im)
        };
    }
    fold_pairs(re, im, k, par, |rl, il, rh, ih| {
        let eights = rl.as_chunks::<8>().0.iter().zip(il.as_chunks::<8>().0).zip(rh.as_chunks::<8>().0.iter().zip(ih.as_chunks::<8>().0));
        total::<16>(eights.map(|((a, b), (c, d))| [V::load(a), V::load(b), V::load(c), V::load(d)]), V::load(&[0.0; 8]))
    })
}

/// `|re|² + |im|²` of eight amplitudes at a time, added up side by side: a single
/// sum would have to wait for each addition.
fn weights(re: &[f32], im: &[f32]) -> [f64; 8] {
    let mut acc = [0f64; 8];
    for (a, b) in re.as_chunks::<8>().0.iter().zip(im.as_chunks::<8>().0) {
        for l in 0..8 {
            acc[l] += a[l] as f64 * a[l] as f64 + b[l] as f64 * b[l] as f64;
        }
    }
    acc
}

/// Probability of 0 and of 1 in qubit `k` (not normalized): like
/// [`reduced_density`], without the coherences.
pub fn populations(re: &[f32], im: &[f32], k: usize, par: bool) -> [f64; 2] {
    if re.len() < 8 {
        let [p0, p1, ..] = reduced_density(re, im, k, par);
        return [p0, p1];
    }
    if k >= 3 {
        let [p0, p1, ..] = fold_pairs(re, im, k, par, |rl, il, rh, ih| [weights(rl, il).iter().sum(), weights(rh, ih).iter().sum(), 0.0, 0.0]);
        return [p0, p1];
    }
    // The lowest qubits tell apart the eight sums.
    let add = |a: [f64; 8], b: [f64; 8]| std::array::from_fn(|l| a[l] + b[l]);
    let lanes: [f64; 8] = if par && re.len() > SEQ_MAX {
        re.par_chunks(CHUNK).zip(im.par_chunks(CHUNK)).map(|(r, i)| weights(r, i)).reduce(|| [0.0; 8], add)
    } else {
        weights(re, im)
    };
    [0, 1].map(|bit| (0..8).filter(|l| l >> k & 1 == bit).map(|l| lanes[l]).sum())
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
    if let (&[q], &[a, b, c, d]) = (qubits, m) {
        return gate1(re, im, &[[a, b], [c, d]], q as usize, 0, par);
    }
    if let &[a, b] = qubits {
        return gate2(re, im, a as usize, b as usize, &std::array::from_fn(|r| std::array::from_fn(|c| m[4 * r + c])), par);
    }
    let dim = 1usize << k;
    let mut sorted: Vec<usize> = qubits.iter().map(|&q| q as usize).collect();
    sorted.sort_unstable();
    let mut offs = [0usize; 16];
    for (j, off) in offs.iter_mut().enumerate().take(dim) {
        *off = qubits.iter().enumerate().fold(0, |a, (b, &q)| a | ((j >> b) & 1) << q);
    }
    let (mr, mi): (Vec<f32>, Vec<f32>) = m.iter().map(|c| (c.re as f32, c.im as f32)).unzip();
    match k {
        3 => dense::<8>(re, im, &sorted, &offs, &mr, &mi, par),
        _ => dense::<16>(re, im, &sorted, &offs, &mr, &mi, par),
    }
}

/// Adds to `(sr, si)` the product of four columns of a `D × D` matrix by the
/// values `(vr, vi)`. `mr` and `mi` start at the first of those columns.
#[inline(never)]
fn add_columns<const D: usize>(sr: &mut [V; D], si: &mut [V; D], vr: Option<&[V; 4]>, vi: Option<&[V; 4]>, mr: &[f32], mi: &[f32]) {
    let (Some(&[r0, r1, r2, r3]), Some(&[i0, i1, i2, i3])) = (vr, vi) else { return };
    for row in 0..D {
        let (a, b) = (&mr[row * D..][..4], &mi[row * D..][..4]);
        let r = sr[row].plus(r0, a[0]).minus(i0, b[0]).plus(r1, a[1]).minus(i1, b[1]);
        let i = si[row].plus(i0, a[0]).plus(r0, b[0]).plus(i1, a[1]).plus(r1, b[1]);
        sr[row] = r.plus(r2, a[2]).minus(i2, b[2]).plus(r3, a[3]).minus(i3, b[3]);
        si[row] = i.plus(i2, a[2]).plus(r2, b[2]).plus(i3, a[3]).plus(r3, b[3]);
    }
}

/// Eight numbers at the offsets `lanes` from `at`.
///
/// # Safety
/// Every `at | lane` is inside the state and no other thread is writing it.
#[inline(always)]
unsafe fn gather(p: &DisjointPtr<f32>, at: usize, lanes: &[usize; 8]) -> V {
    unsafe {
        if lanes[7] == 7 { V::load(&*(p.at(at) as *const [f32; 8])) } else { V::load(&lanes.map(|l| *p.at(at | l))) }
    }
}

/// The inverse of [`gather`].
///
/// # Safety
/// Every `at | lane` is inside the state and no other thread is using it.
#[inline(always)]
unsafe fn scatter(p: &DisjointPtr<f32>, at: usize, lanes: &[usize; 8], v: V) {
    unsafe {
        if lanes[7] == 7 {
            v.store(&mut *(p.at(at) as *mut [f32; 8]));
        } else {
            let mut out = [0f32; 8];
            v.store(&mut out);
            lanes.iter().zip(out).for_each(|(l, x)| *p.at(at | l) = x);
        }
    }
}

/// The arithmetic of [`gatek`] for `D × D` matrices. Eight groups go at a time
/// when there are that many: `lanes` are their offsets.
fn dense<const D: usize>(re: &mut [f32], im: &mut [f32], sorted: &[usize], offs: &[usize; 16], mr: &[f32], mi: &[f32], par: bool) {
    let (n, k) = (re.len(), sorted.len());
    let (pr, pi) = (DisjointPtr::new(re), DisjointPtr::new(im));
    if n >> k < 8 {
        for g in 0..n >> k {
            let base = insert_zero_bits(g, sorted);
            let (mut vr, mut vi) = ([0f32; D], [0f32; D]);
            // SAFETY: as below, with a single group.
            unsafe {
                for j in 0..D {
                    (vr[j], vi[j]) = (*pr.at(base | offs[j]), *pi.at(base | offs[j]));
                }
                for row in 0..D {
                    let (a, b) = (&mr[row * D..][..D], &mi[row * D..][..D]);
                    *pr.at(base | offs[row]) = (0..D).map(|c| a[c] * vr[c] - b[c] * vi[c]).sum();
                    *pi.at(base | offs[row]) = (0..D).map(|c| a[c] * vi[c] + b[c] * vr[c]).sum();
                }
            }
        }
        return;
    }
    let lanes: [usize; 8] = std::array::from_fn(|g| insert_zero_bits(g, sorted));
    let body = |g: usize| {
        let base = insert_zero_bits(g << 3, sorted);
        let zero = V::load(&[0.0; 8]);
        let (mut vr, mut vi) = ([zero; D], [zero; D]);
        // SAFETY: `base` and `lanes` have zeros at the active qubits and `offs[j]`
        // only sets those bits, so the sets {base | lane | offs[j]} of different
        // groups are disjoint and all < n = 2^(bits of g + 3 + k).
        unsafe {
            for j in 0..D {
                (vr[j], vi[j]) = (gather(&pr, base | offs[j], &lanes), gather(&pi, base | offs[j], &lanes));
            }
            // Four columns at a time: as many as fit in the registers, so the
            // values are read from memory once and not once per row.
            let (mut sr, mut si) = ([zero; D], [zero; D]);
            for c in (0..D).step_by(4) {
                add_columns(&mut sr, &mut si, vr[c..].first_chunk(), vi[c..].first_chunk(), &mr[c..], &mi[c..]);
            }
            for j in 0..D {
                scatter(&pr, base | offs[j], &lanes, sr[j]);
                scatter(&pi, base | offs[j], &lanes, si[j]);
            }
        }
    };
    if par && n > SEQ_MAX {
        (0..n >> (k + 3)).into_par_iter().with_min_len(256).for_each(body);
    } else {
        (0..n >> (k + 3)).for_each(body);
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
            let (a, b, c) = (*a as usize, *b as usize, mask_of(controls));
            if c == 0 {
                return exchange(re, im, a, b, par);
            }
            // With controls, as three CNOTs: each one is a memory swap.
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
