//! **Matrix Product State** backend with SVD truncation.
//!
//! ## The idea
//! A state of `n` qubits has `2^n` amplitudes `ψ(s_0, …, s_{n-1})`. An MPS
//! factorizes them as a product of matrices, one per qubit:
//!
//! ```text
//!   ψ(s_0,…,s_{n-1}) = A_0[s_0] · A_1[s_1] · … · A_{n-1}[s_{n-1}]
//! ```
//!
//! where `A_k[s]` is a `χ_k × χ_{k+1}` matrix. Each site is a tensor of
//! shape `[χ_L, 2, χ_R]` and total memory is `O(n·χ²)` instead of `O(2^n)`.
//!
//! ## What χ is and why it is sometimes enough
//! If the chain is cut between qubits `k` and `k+1`, the state admits the
//! **Schmidt decomposition** `|ψ> = Σ_i λ_i |L_i>|R_i>`. The `λ_i` are exactly
//! the *singular values* of `ψ` seen as a (left × right) matrix; their
//! squares are the eigenvalues of the reduced density matrix of each half.
//! The number of `λ_i ≠ 0` is the bond dimension `χ`, and the entanglement
//! entropy of the cut is
//! `S = −Σ λ_i² log2 λ_i²`.
//!
//! * 60-qubit GHZ: `χ = 2`, `S = 1` bit at every cut → a few KB.
//! * Shor's modular arithmetic: `χ` grows exponentially → the MPS stops compressing.
//!
//! ## Truncation
//! After each 2-qubit gate an SVD of the two-site tensor is computed and the
//! smallest `λ_i` are discarded (those that do not fit in `χ_max` or whose
//! relative weight `λ_i²/Σλ²` is below `ε`). By Eckart–Young this is the best
//! possible approximation of rank `χ`; the discarded weight `ε_trunc = Σ_disc λ_i²`
//! accumulates in the **retained fidelity** `F = Π (1 − ε_trunc)`.
//!
//! Only one of the two factors of the SVD is needed, and it comes from a smaller
//! problem (see `left_half`).
//!
//! ## Canonical form
//! An *orthogonality center* is maintained: the sites to its left are
//! left-isometries and those to its right are right-isometries. With that, (1)
//! the local SVD gives the true Schmidt coefficients, and (2) the reduced density
//! matrix of a qubit is read from the central tensor without contracting the rest.

use crate::telemetry::{BasisEntry, BondInfo, QubitTelemetry, Snapshot};
use crate::{BackendKind, EngineError, StateBackend};
use nalgebra::{Complex, DMatrix, DVector};
use qr2_lang::math::{mat4_controlled, mat4_swap, mat4_swap_qubits, Mat2, Mat4, C64};
use crate::pauli::{literal_matrix, PauliString};
use crate::rng::Rng64;
use qr2_lang::OpKind;
use rayon::prelude::*;

type C = Complex<f64>;

/// Single-site tensor, shape `[dl, 2, dr]`, flat index `(l·2 + s)·dr + r`.
///
/// With that ordering the same data can be read, without copying, as a *row-major*
/// matrix `(dl·2) × dr` (grouping the physical index to the left) or `dl × (2·dr)`
/// (grouping it to the right): precisely the two reshapes the SVD needs.
#[derive(Clone)]
struct Site {
    dl: usize,
    dr: usize,
    a: Vec<C>,
}

impl Site {
    fn mat_left(&self) -> DMatrix<C> {
        DMatrix::from_row_slice(self.dl * 2, self.dr, &self.a)
    }
    fn mat_right(&self) -> DMatrix<C> {
        DMatrix::from_row_slice(self.dl, 2 * self.dr, &self.a)
    }
    fn from_left(m: &DMatrix<C>) -> Site {
        Site { dl: m.nrows() / 2, dr: m.ncols(), a: row_major(m) }
    }
    fn from_right(m: &DMatrix<C>) -> Site {
        Site { dl: m.nrows(), dr: m.ncols() / 2, a: row_major(m) }
    }
}

fn row_major(m: &DMatrix<C>) -> Vec<C> {
    let mut v = Vec::with_capacity(m.nrows() * m.ncols());
    for i in 0..m.nrows() {
        for j in 0..m.ncols() {
            v.push(m[(i, j)]);
        }
    }
    v
}

/// SVD `M = U · diag(s) · V†` with singular values sorted from largest to smallest.
///
/// The library's algorithm is fast, but when a singular value is almost zero
/// (common here: the state barely entangles the two halves) it sometimes
/// returns factors that do not multiply back to `M`. So the result is checked,
/// and in that case computed again with [`svd_jacobi`].
fn svd_sorted(m: DMatrix<C>) -> (DMatrix<C>, Vec<f64>, DMatrix<C>) {
    // The library would iterate forever: better an error that can be read.
    assert!(m.iter().all(|x| x.re.is_finite() && x.im.is_finite()), "the state has values that are not numbers");
    let original = m.clone();
    let svd = m.svd(true, true);
    let (Some(u), Some(vt)) = (svd.u, svd.v_t) else { return svd_jacobi(original) };
    let s: Vec<f64> = svd.singular_values.iter().copied().collect();
    if !svd_holds(&original, &u, &s, &vt) {
        return svd_jacobi(original);
    }
    let mut order: Vec<usize> = (0..s.len()).collect();
    order.sort_by(|&a, &b| s[b].total_cmp(&s[a]));
    if order.iter().enumerate().all(|(i, &o)| i == o) {
        return (u, s, vt);
    }
    let u2 = DMatrix::from_fn(u.nrows(), s.len(), |i, j| u[(i, order[j])]);
    let vt2 = DMatrix::from_fn(s.len(), vt.ncols(), |i, j| vt[(order[i], j)]);
    (u2, order.iter().map(|&o| s[o]).collect(), vt2)
}

/// `A · B`. The library does it on one core and with little use of the vector
/// registers, and here products are half of the work.
fn product(a: &DMatrix<C>, b: &DMatrix<C>) -> DMatrix<C> {
    let (rows, inner) = (a.nrows(), a.ncols());
    let mut out = DMatrix::<C>::zeros(rows, b.ncols());
    // Each column of the result is a combination of columns of `A`, taken four at a time.
    let column = |(out, b): (&mut [C], &[C])| {
        for (four, x) in a.as_slice().chunks(4 * rows).zip(b.chunks(4)) {
            if let &[x0, x1, x2, x3] = x {
                let (a0, rest) = four.split_at(rows);
                let (a1, rest) = rest.split_at(rows);
                let (a2, a3) = rest.split_at(rows);
                for ((((o, p), q), r), s) in out.iter_mut().zip(a0).zip(a1).zip(a2).zip(a3) {
                    o.re += p.re * x0.re - p.im * x0.im + q.re * x1.re - q.im * x1.im + r.re * x2.re - r.im * x2.im + s.re * x3.re - s.im * x3.im;
                    o.im += p.re * x0.im + p.im * x0.re + q.re * x1.im + q.im * x1.re + r.re * x2.im + r.im * x2.re + s.re * x3.im + s.im * x3.re;
                }
            } else {
                for (col, x) in four.chunks(rows).zip(x) {
                    out.iter_mut().zip(col).for_each(|(o, p)| *o += p * x);
                }
            }
        }
    };
    if rows * inner * b.ncols() < 1 << 18 {
        out.as_mut_slice().chunks_mut(rows).zip(b.as_slice().chunks(inner)).for_each(column);
    } else {
        out.as_mut_slice().par_chunks_mut(rows).zip(b.as_slice().par_chunks(inner)).with_min_len(4).for_each(column);
    }
    out
}

/// The left half of the SVD: `U` and the singular values of `M`, sorted from
/// largest to smallest. It is all that is needed to split a matrix in two:
/// the other factor is `U† · M`.
///
/// They are the eigenvectors of `M · M†`, several times cheaper to find than an
/// SVD. The price is that singular values below `1e-8` of the largest come out
/// as noise: with `eps` (relative weight, that is, squared) that low, or if the
/// result does not hold, the SVD is computed.
fn left_half(m: &DMatrix<C>, eps: f64) -> (DMatrix<C>, Vec<f64>) {
    if eps >= 1e-13 && m.nrows() > 2 {
        let gram = product(m, &m.adjoint());
        if let Some((values, u)) = eigen(gram, m.ncols()) {
            let s: Vec<f64> = values.iter().map(|v| v.max(0.0).sqrt()).collect();
            if half_holds(m, &u, &s) {
                return (u, s);
            }
        }
    }
    let (u, s, _) = svd_sorted(m.clone());
    (u, s)
}

/// The `count` largest eigenvalues of a Hermitian matrix, in order, and their
/// eigenvectors (columns). `None` if it does not converge.
///
/// The library reduces the matrix to a real tridiagonal one, and the implicit QL
/// iteration ends the job. The iteration is written here because it takes most
/// of the time: its rotations are real and act on rows that are contiguous in
/// memory, while the library's act on the complex eigenvectors.
fn eigen(m: DMatrix<C>, count: usize) -> Option<(Vec<f64>, DMatrix<C>)> {
    let n = m.nrows();
    let (q, mut d, off) = m.symmetric_tridiagonalize().unpack();
    let mut e: Vec<f64> = off.iter().copied().chain([0.0]).collect();
    // Row `i`: the eigenvector of `d[i]` in the basis of the columns of `q`.
    let mut z = vec![0f64; n * n];
    (0..n).for_each(|i| z[i * n + i] = 1.0);
    for l in 0..n {
        for round in 0.. {
            // First negligible coupling from `l` on: the block up to it is independent.
            let end = (l..n - 1).find(|&k| e[k].abs() <= f64::EPSILON * (d[k].abs() + d[k + 1].abs())).unwrap_or(n - 1);
            if end == l {
                break;
            }
            if round == 60 {
                return None;
            }
            // Wilkinson's shift, and the chase of the bulge from the bottom up.
            let g = (d[l + 1] - d[l]) / (2.0 * e[l]);
            let mut g = d[end] - d[l] + e[l] / (g + g.hypot(1.0).copysign(g));
            let (mut sin, mut cos, mut shift) = (1.0, 1.0, 0.0);
            let mut whole = true;
            for i in (l..end).rev() {
                let (f, b) = (sin * e[i], cos * e[i]);
                let r = f.hypot(g);
                e[i + 1] = r;
                if r == 0.0 {
                    d[i + 1] -= shift;
                    e[end] = 0.0;
                    whole = false;
                    break;
                }
                (sin, cos) = (f / r, g / r);
                g = d[i + 1] - shift;
                let r = (d[i] - g) * sin + 2.0 * cos * b;
                shift = sin * r;
                d[i + 1] = g + shift;
                g = cos * r - b;
                let (upper, lower) = z[i * n..(i + 2) * n].split_at_mut(n);
                for (x, y) in upper.iter_mut().zip(lower) {
                    (*x, *y) = (cos * *x - sin * *y, sin * *x + cos * *y);
                }
            }
            if whole {
                d[l] -= shift;
                e[l] = g;
                e[end] = 0.0;
            }
        }
    }
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| d[b].total_cmp(&d[a]));
    order.truncate(count);
    // Back to the original basis: each eigenvector is a combination of columns of `q`.
    let z = DMatrix::from_fn(n, order.len(), |k, j| C::new(z[order[j] * n + k], 0.0));
    let u = product(&q, &z);
    Some((order.iter().map(|&o| d[o]).collect(), u))
}

/// Checks [`left_half`] on one arbitrary vector: `U` is an isometry and
/// `U · diag(s²) · U† = M · M†`.
fn half_holds(m: &DMatrix<C>, u: &DMatrix<C>, s: &[f64]) -> bool {
    let mut rng = Rng64::new(0x5EED);
    let mut arbitrary = |n: usize| DVector::from_fn(n, |_, _| C::new(rng.next_f64() - 0.5, rng.next_f64() - 0.5));
    let x = arbitrary(m.nrows());
    let y = u.ad_mul(&x);
    let y = DVector::from_iterator(s.len(), y.iter().zip(s).map(|(v, s)| v * (*s * *s)));
    let residual = (m * m.ad_mul(&x) - u * y).norm();
    let z = arbitrary(s.len());
    let skew = (u.ad_mul(&(u * &z)) - &z).norm();
    // Written so that a NaN counts as a failure.
    residual <= 1e-13 * m.norm_squared().max(1e-300) * x.norm() && skew <= 1e-12 * z.norm()
}

/// Is `M = U · diag(s) · V†`, with `U` an isometry? Both sides are applied to
/// one arbitrary vector, which costs far less than multiplying the matrices.
fn svd_holds(m: &DMatrix<C>, u: &DMatrix<C>, s: &[f64], vt: &DMatrix<C>) -> bool {
    let mut rng = crate::rng::Rng64::new(0x5EED);
    let mut arbitrary = |n: usize| DVector::from_fn(n, |_, _| C::new(rng.next_f64() - 0.5, rng.next_f64() - 0.5));
    let x = arbitrary(m.ncols());
    let y = DVector::from_iterator(s.len(), (vt * &x).iter().zip(s).map(|(v, s)| v * *s));
    let scale = m.norm() * x.norm();
    let residual = (m * &x - u * y).norm();
    let z = arbitrary(s.len());
    let skew = (u.ad_mul(&(u * &z)) - &z).norm();
    // Written so that a NaN counts as a failure.
    residual <= 1e-12 * scale.max(1e-300) && skew <= 1e-11 * z.norm()
}

/// SVD by one-sided Jacobi rotations: slower, and accurate for every matrix.
/// Pairs of columns are rotated until all are perpendicular; their lengths are
/// then the singular values. The null ones are left out.
fn svd_jacobi(m: DMatrix<C>) -> (DMatrix<C>, Vec<f64>, DMatrix<C>) {
    if m.nrows() < m.ncols() {
        let (u, s, vt) = svd_jacobi(m.adjoint());
        return (vt.adjoint(), s, u.adjoint());
    }
    let n = m.ncols();
    let mut a = m;
    let mut v = DMatrix::<C>::identity(n, n);
    for _ in 0..60 {
        let mut rotated = false;
        for p in 0..n {
            for q in p + 1..n {
                let (app, aqq) = (a.column(p).norm_squared(), a.column(q).norm_squared());
                let apq = a.column(p).dotc(&a.column(q));
                let size = apq.norm();
                if size <= 1e-15 * (app * aqq).sqrt() {
                    continue;
                }
                rotated = true;
                // The phase makes the product real; then it is the 2×2 real case.
                let phase = apq / size;
                let zeta = (aqq - app) / (2.0 * size);
                let t = if zeta >= 0.0 { 1.0 } else { -1.0 } / (zeta.abs() + (1.0 + zeta * zeta).sqrt());
                let c = 1.0 / (1.0 + t * t).sqrt();
                let sn = c * t;
                for w in [&mut a, &mut v] {
                    for i in 0..w.nrows() {
                        let (x, y) = (w[(i, p)], w[(i, q)] * phase.conj());
                        w[(i, p)] = x * c - y * sn;
                        w[(i, q)] = x * sn + y * c;
                    }
                }
            }
        }
        if !rotated {
            break;
        }
    }
    let mut lengths: Vec<(f64, usize)> = (0..n).map(|j| (a.column(j).norm(), j)).collect();
    lengths.sort_by(|x, y| y.0.total_cmp(&x.0));
    let largest = lengths[0].0;
    let rank = lengths.iter().filter(|(s, _)| *s > 1e-14 * largest).count().max(1);
    lengths.truncate(rank);
    let u = DMatrix::from_fn(a.nrows(), rank, |i, j| if lengths[j].0 > 0.0 { a[(i, lengths[j].1)] / lengths[j].0 } else { C::new((i == j) as u8 as f64, 0.0) });
    let vt = DMatrix::from_fn(rank, n, |i, j| v[(j, lengths[i].1)].conj());
    (u, lengths.iter().map(|l| l.0).collect(), vt)
}

#[derive(Clone)]
pub struct MpsSvdBackend {
    n: usize,
    sites: Vec<Site>,
    /// Schmidt coefficients `λ_i` of each cut `k | k+1`.
    lambdas: Vec<Vec<f64>>,
    center: usize,
    chi_max: usize,
    /// Relative weight threshold `λ²/Σλ²` below which truncation happens.
    eps: f64,
    fidelity: f64,
    /// The `lambdas` are out of date (see `apply_1q`).
    stale: bool,
    /// The bonds may be wider than needed (see `collapse`).
    loose: bool,
    /// Largest χ the state ever needed (for the report).
    pub peak_chi: usize,
}

impl MpsSvdBackend {
    pub fn new(n: usize, chi_max: usize, svd_cutoff: f64) -> Result<Self, EngineError> {
        if n == 0 || n > 4096 {
            return Err(EngineError(format!("MPS: invalid number of qubits ({n})")));
        }
        let mut s = MpsSvdBackend {
            n,
            sites: vec![],
            lambdas: vec![],
            center: 0,
            chi_max: chi_max.max(1),
            eps: svd_cutoff.clamp(1e-16, 1e-2),
            fidelity: 1.0,
            stale: false,
            loose: false,
            peak_chi: 1,
        };
        s.reset();
        Ok(s)
    }

    pub fn fidelity(&self) -> f64 {
        self.fidelity
    }
    pub fn max_chi(&self) -> usize {
        self.lambdas.iter().map(|l| l.len()).max().unwrap_or(1)
    }

    /// How many singular values to keep and how much weight is discarded.
    fn truncation(&self, s: &[f64], limit: usize) -> (usize, f64, f64) {
        let total: f64 = s.iter().map(|x| x * x).sum();
        let mut keep = 0;
        let mut kept = 0.0;
        for &x in s {
            if keep >= limit || (keep > 0 && x * x < self.eps * total) {
                break;
            }
            kept += x * x;
            keep += 1;
        }
        (keep.max(1), kept, total)
    }

    /// Counts a truncation in the fidelity. Returns the factor that restores the norm.
    fn cut(&mut self, kept: f64, total: f64) -> f64 {
        if kept <= 0.0 || kept >= total {
            return 1.0;
        }
        self.fidelity *= kept / total;
        (total / kept).sqrt()
    }

    /// Moves the orthogonality center one site to the right: `A_i = U`
    /// (left-isometry) and `diag(λ)·V†` is absorbed into `A_{i+1}`.
    fn shift_right(&mut self) {
        let i = self.center;
        let m = self.sites[i].mat_left();
        let (u, s) = left_half(&m, self.eps);
        let (r, kept, total) = self.truncation(&s, usize::MAX);
        // What is cut is accounted for, and the rest keeps the norm.
        let grow = self.cut(kept, total);
        let norm = kept.sqrt().max(1e-300);
        let u = u.columns(0, r).into_owned();
        let next = product(&product(&u.adjoint(), &m).scale(grow), &self.sites[i + 1].mat_right());
        self.sites[i] = Site::from_left(&u);
        self.sites[i + 1] = Site::from_right(&next);
        self.lambdas[i] = s[..r].iter().map(|x| x / norm).collect();
        self.center = i + 1;
    }

    /// Mirror image: `A_i = V†` (right-isometry) and `U·diag(λ)` goes into `A_{i-1}`.
    fn shift_left(&mut self) {
        let i = self.center;
        let m = self.sites[i].mat_right().adjoint();
        let (v, s) = left_half(&m, self.eps);
        let (r, kept, total) = self.truncation(&s, usize::MAX);
        // What is cut is accounted for, and the rest keeps the norm.
        let grow = self.cut(kept, total);
        let norm = kept.sqrt().max(1e-300);
        let v = v.columns(0, r).into_owned();
        let prev = product(&self.sites[i - 1].mat_left(), &product(&m.adjoint(), &v).scale(grow));
        self.sites[i] = Site::from_right(&v.adjoint());
        self.sites[i - 1] = Site::from_left(&prev);
        self.lambdas[i - 1] = s[..r].iter().map(|x| x / norm).collect();
        self.center = i - 1;
    }

    /// Moves the center one site to the right with **QR** instead of SVD.
    ///
    /// Merely *moving* the orthogonality requires no singular values: `A_i = Q·R`
    /// leaves `Q` isometric and `R` is absorbed into the neighbor. QR is several
    /// times cheaper than SVD and changes neither the state nor the `λ` (moving the
    /// gauge does not alter the Schmidt decomposition). The SVD is reserved for the
    /// only place where **truncation** is needed: the cut a gate has just
    /// acted on.
    fn shift_right_qr(&mut self) {
        let i = self.center;
        let qr = self.sites[i].mat_left().qr();
        let next = product(&qr.r(), &self.sites[i + 1].mat_right());
        self.sites[i] = Site::from_left(&qr.q());
        self.sites[i + 1] = Site::from_right(&next);
        self.center = i + 1;
    }

    /// Mirror image (LQ decomposition via QR of the adjoint): `A_i = R†·Q†`.
    fn shift_left_qr(&mut self) {
        let i = self.center;
        let qr = self.sites[i].mat_right().adjoint().qr();
        let prev = product(&self.sites[i - 1].mat_left(), &qr.r().adjoint());
        self.sites[i] = Site::from_right(&qr.q().adjoint());
        self.sites[i - 1] = Site::from_left(&prev);
        self.center = i - 1;
    }

    fn move_center(&mut self, k: usize) {
        while self.center < k {
            self.shift_right_qr();
        }
        while self.center > k {
            self.shift_left_qr();
        }
    }

    fn apply_1q(&mut self, k: usize, m: &Mat2) {
        // A unitary on the physical index breaks no isometry: it is applied in
        // place, without moving the center or computing an SVD.
        // Damping is not unitary: the entanglement spectra change too.
        self.stale |= (m[0][0].norm_sqr() + m[1][0].norm_sqr() - 1.0).abs() > 1e-9;
        let site = &mut self.sites[k];
        let g = |c: C64| C::new(c.re, c.im);
        let (m00, m01, m10, m11) = (g(m[0][0]), g(m[0][1]), g(m[1][0]), g(m[1][1]));
        for l in 0..site.dl {
            for r in 0..site.dr {
                let (i0, i1) = ((l * 2) * site.dr + r, (l * 2 + 1) * site.dr + r);
                let (a, b) = (site.a[i0], site.a[i1]);
                site.a[i0] = m00 * a + m01 * b;
                site.a[i1] = m10 * a + m11 * b;
            }
        }
    }

    /// 4×4 gate on the neighboring sites `(i, i+1)`; basis index
    /// `s_i + 2·s_{i+1}`. This is the heart of the algorithm (TEBD):
    /// contract two sites → apply the gate → SVD → truncate.
    fn apply_2q_adjacent(&mut self, i: usize, m: &Mat4) {
        if self.center < i {
            self.move_center(i);
        } else if self.center > i + 1 {
            self.move_center(i + 1);
        }
        let (dl, dr) = (self.sites[i].dl, self.sites[i + 1].dr);
        // θ[(l, s1), (s2, r)] = Σ_m A[l, s1, m] · B[m, s2, r]
        let mut theta = product(&self.sites[i].mat_left(), &self.sites[i + 1].mat_right());
        let g: Vec<C> = m.iter().flatten().map(|c| C::new(c.re, c.im)).collect();
        for l in 0..dl {
            for r in 0..dr {
                let mut v = [C::new(0.0, 0.0); 4];
                for (idx, item) in v.iter_mut().enumerate() {
                    *item = theta[(l * 2 + (idx & 1), (idx >> 1) * dr + r)];
                }
                for row in 0..4 {
                    let mut acc = C::new(0.0, 0.0);
                    for col in 0..4 {
                        acc += g[row * 4 + col] * v[col];
                    }
                    theta[(l * 2 + (row & 1), (row >> 1) * dr + r)] = acc;
                }
            }
        }
        // From the narrow side: the matrix to diagonalize is smaller.
        let leftwards = dr < dl;
        let theta = if leftwards { theta.adjoint() } else { theta };
        let (u, s) = left_half(&theta, self.eps);
        let (keep, kept, total) = self.truncation(&s, self.chi_max);
        if total > 0.0 {
            self.fidelity *= kept / total;
        }
        let norm = kept.sqrt().max(1e-300);
        let u = u.columns(0, keep).into_owned();
        // The rest of the state, in the new basis: it becomes the center.
        let rest = product(&u.adjoint(), &theta).unscale(norm);
        if leftwards {
            self.sites[i] = Site::from_left(&rest.adjoint());
            self.sites[i + 1] = Site::from_right(&u.adjoint());
        } else {
            self.sites[i] = Site::from_left(&u);
            self.sites[i + 1] = Site::from_right(&rest);
        }
        self.lambdas[i] = s[..keep].iter().map(|x| x / norm).collect();
        self.center = if leftwards { i } else { i + 1 };
        self.peak_chi = self.peak_chi.max(keep);
    }

    /// 4×4 gate on arbitrary `(a, b)` (index `bit_a + 2·bit_b`).
    /// An MPS can only act on neighbors: for distant qubits, one is brought next to
    /// the other with a chain of SWAPs, the gate is applied and the chain is undone.
    fn apply_2q(&mut self, a: usize, b: usize, m: &Mat4) {
        if self.loose {
            self.refresh();
        }
        let (lo, hi) = (a.min(b), a.max(b));
        let m = if a < b { *m } else { mat4_swap_qubits(m) };
        let sw = mat4_swap();
        for j in (lo + 1..hi).rev() {
            self.apply_2q_adjacent(j, &sw);
        }
        self.apply_2q_adjacent(lo, &m);
        for j in lo + 1..hi {
            self.apply_2q_adjacent(j, &sw);
        }
    }

    /// `ρ_k` read from the central tensor: `ρ[s][s'] = Σ_{l,r} A[l,s,r]·conj(A[l,s',r])`.
    fn rho_at_center(&self) -> [f64; 4] {
        let site = &self.sites[self.center];
        let (mut p0, mut p1, mut re10, mut im10) = (0.0, 0.0, 0.0, 0.0);
        for l in 0..site.dl {
            for r in 0..site.dr {
                let a = site.a[(l * 2) * site.dr + r];
                let b = site.a[(l * 2 + 1) * site.dr + r];
                p0 += a.norm_sqr();
                p1 += b.norm_sqr();
                let c = a.conj() * b;
                re10 += c.re;
                im10 += c.im;
            }
        }
        [p0, p1, re10, im10]
    }

    /// Samples the qubits from `k` on for the runs in `draws` (sorted, in [0, 1)),
    /// which agree on the ones before (`basis`). `left` is the contraction of those.
    ///
    /// With the center at site 0 everything to the right contracts to the
    /// identity, so the probability of each value is the norm of a vector. Runs
    /// with the same beginning share that work: it is done once per branch.
    fn descend(&self, k: usize, left: Vec<C>, mut draws: Vec<f64>, basis: u64, rng: &mut Rng64, out: &mut Vec<u64>) {
        if k == self.n {
            out.resize(out.len() + draws.len(), basis);
            return;
        }
        if k % 24 == 23 {
            // Each level uses up some bits of the draws: new ones before they run out.
            draws.iter_mut().for_each(|u| *u = rng.next_f64());
            draws.sort_unstable_by(f64::total_cmp);
        }
        let site = &self.sites[k];
        let next = |s: usize| {
            let mut v = vec![C::new(0.0, 0.0); site.dr];
            for (l, x) in left.iter().enumerate() {
                for (o, a) in v.iter_mut().zip(&site.a[(l * 2 + s) * site.dr..][..site.dr]) {
                    *o += x * a;
                }
            }
            v
        };
        let weight = |v: &[C]| v.iter().map(|c| c.norm_sqr()).sum::<f64>();
        let (zero, one) = (next(0), next(1));
        let (w0, w1) = (weight(&zero), weight(&one));
        let p0 = w0 / (w0 + w1).max(1e-300);
        let cut = if w1 == 0.0 { draws.len() } else { draws.partition_point(|u| *u < p0) };
        let ones: Vec<f64> = draws[cut..].iter().map(|u| ((u - p0) / (1.0 - p0)).clamp(0.0, 1.0)).collect();
        draws.truncate(cut);
        draws.iter_mut().for_each(|u| *u /= p0);
        for (v, w, some, bit) in [(zero, w0, draws, 0), (one, w1, ones, 1u64)] {
            if !some.is_empty() {
                let scale = 1.0 / w.sqrt();
                self.descend(k + 1, v.into_iter().map(|c| c * scale).collect(), some, basis | bit << k, rng, out);
            }
        }
    }

    /// Full sweep that recomputes all the `λ` (needed after a collapse, which can
    /// destroy entanglement far from the measured qubit).
    pub(crate) fn refresh(&mut self) {
        (self.stale, self.loose) = (false, false);
        while self.center < self.n - 1 {
            self.shift_right();
        }
        while self.center > 0 {
            self.shift_left();
        }
    }

    /// `dl × dr` matrix of site `k` with the physical index fixed at `s`.
    fn slice(&self, k: usize, s: usize) -> DMatrix<C> {
        let site = &self.sites[k];
        DMatrix::from_fn(site.dl, site.dr, |l, r| site.a[(l * 2 + s) * site.dr + r])
    }

    /// `<φ| P |φ>` for a Pauli string `P`.
    ///
    /// Thanks to the canonical form, everything outside the span
    /// `[min(start, center), max(end, center)]` contracts to the identity: only
    /// one `χ×χ` transfer matrix is multiplied per site of the span.
    pub(crate) fn pauli_expectation(&self, p: &PauliString) -> C64 {
        let (first, last) = p.span().unwrap_or((self.center, self.center));
        let (lo, hi) = (first.min(self.center), last.max(self.center));
        let mut env = DMatrix::<C>::identity(self.sites[lo].dl, self.sites[lo].dl);
        for k in lo..=hi {
            let (x, z) = if k < self.n { p.get(k) } else { (false, false) };
            let lit = literal_matrix(x, z);
            let a = [self.slice(k, 0), self.slice(k, 1)];
            // env'[r, r'] = Σ env[l, l'] · (P·A)[l, s', r] · conj(A[l', s', r'])
            let t = [env.transpose() * &a[0], env.transpose() * &a[1]];
            let mut next = DMatrix::<C>::zeros(self.sites[k].dr, self.sites[k].dr);
            for (s2, a_conj) in a.iter().enumerate() {
                let g = |c: C64| C::new(c.re, c.im);
                let pa = &t[0] * g(lit[s2][0]) + &t[1] * g(lit[s2][1]);
                next += pa.transpose() * a_conj.conjugate();
            }
            env = next;
        }
        let tr = env.trace();
        C64::new(tr.re, tr.im) * p.phase_c64()
    }

    /// Applies `Σ_j c_j · P_j` (a sum of Pauli strings) to the state and recompresses.
    ///
    /// The sum is an **MPO of bond dimension K** (one channel per term): each site
    /// of the span multiplies its χ by K, and then a QR → SVD sweep returns the MPS
    /// to canonical form, truncating to `χ_max`. This is the operation CAMPS uses
    /// to apply non-Clifford gates and measurements (the projector `(I ± P)/2` is
    /// a sum of two strings).
    pub(crate) fn apply_pauli_sum(&mut self, terms: &[(C64, PauliString)]) {
        let k_terms = terms.len();
        let spans: Vec<(usize, usize)> = terms.iter().filter_map(|(_, p)| p.span()).collect();
        let g = |c: C64| C::new(c.re, c.im);
        let coef: Vec<C> = terms.iter().map(|(c, p)| g(*c * p.phase_c64())).collect();
        let Some(first) = spans.iter().map(|s| s.0).min() else {
            // Only identities: a global scalar.
            let total: C = coef.iter().sum();
            self.sites[self.center].a.iter_mut().for_each(|a| *a *= total);
            self.normalize_center();
            return;
        };
        let last = spans.iter().map(|s| s.1).max().unwrap_or(first);
        self.move_center(first);
        for k in first..=last {
            let (kl, kr) = (if k == first { 1 } else { k_terms }, if k == last { 1 } else { k_terms });
            let old = &self.sites[k];
            let (dl, dr) = (old.dl * kl, old.dr * kr);
            let mut a = vec![C::new(0.0, 0.0); dl * 2 * dr];
            for (j, (_, p)) in terms.iter().enumerate() {
                let (x, z) = p.get(k);
                let lit = literal_matrix(x, z);
                let wgt = if k == first { coef[j] } else { C::new(1.0, 0.0) };
                // Channel j enters through (l, j) and leaves through (r, j); at the edges
                // of the span the K channels merge into a single bond.
                let (jl, jr) = (if kl == 1 { 0 } else { j }, if kr == 1 { 0 } else { j });
                for l in 0..old.dl {
                    for r in 0..old.dr {
                        let (a0, a1) = (old.a[(l * 2) * old.dr + r], old.a[(l * 2 + 1) * old.dr + r]);
                        for s in 0..2 {
                            let v = g(lit[s][0]) * a0 + g(lit[s][1]) * a1;
                            a[((l * kl + jl) * 2 + s) * dr + (r * kr + jr)] += wgt * v;
                        }
                    }
                }
            }
            self.sites[k] = Site { dl, dr, a };
        }
        // Forward with QR (no truncation) so that the center ends up at `last`…
        while self.center < last {
            self.shift_right_qr();
        }
        // …and back with SVD: now each cut sees its true Schmidt coefficients and
        // the truncation is optimal (Eckart–Young).
        while self.center > first {
            let i = self.center;
            let m = self.sites[i].mat_right().adjoint();
            let (v, s) = left_half(&m, self.eps);
            let (keep, kept, total) = self.truncation(&s, self.chi_max);
            if total > 0.0 {
                self.fidelity *= kept / total;
            }
            let norm = kept.sqrt().max(1e-300);
            let v = v.columns(0, keep).into_owned();
            let prev = product(&self.sites[i - 1].mat_left(), &product(&m.adjoint(), &v).unscale(norm));
            self.sites[i] = Site::from_right(&v.adjoint());
            self.sites[i - 1] = Site::from_left(&prev);
            self.lambdas[i - 1] = s[..keep].iter().map(|x| x / norm).collect();
            self.peak_chi = self.peak_chi.max(keep);
            self.center = i - 1;
        }
        self.normalize_center();
    }

    /// Brings the norm to 1 by scaling the central tensor (the entire norm lives there).
    fn normalize_center(&mut self) {
        let site = &mut self.sites[self.center];
        let norm = site.a.iter().map(|c| c.norm_sqr()).sum::<f64>().sqrt();
        if norm > 0.0 {
            site.a.iter_mut().for_each(|a| *a /= norm);
        }
    }

    /// Schmidt spectra per cut (entropy and χ) for the telemetry.
    pub(crate) fn bond_report(&self) -> (Vec<BondInfo>, Vec<f32>, u16) {
        let bonds: Vec<BondInfo> = self
            .lambdas
            .iter()
            .map(|l| {
                let s: f64 = l.iter().map(|x| x * x).filter(|p| *p > 1e-300).map(|p| -p * p.log2()).sum();
                BondInfo { entropy: s.max(0.0) as f32, chi: l.len() as u32 }
            })
            .collect();
        // Schmidt spectrum of the most entangled cut.
        let best = (0..bonds.len()).max_by(|&a, &b| bonds[a].entropy.total_cmp(&bonds[b].entropy).then(b.cmp(&a))).unwrap_or(0);
        let spectrum = self.lambdas.get(best).map(|l| l.iter().take(64).map(|x| *x as f32).collect()).unwrap_or_default();
        (bonds, spectrum, best as u16)
    }

    /// Contracts the MPS into a dense statevector (only for small `n`: tests and exact top-K).
    pub fn to_statevector(&self) -> Vec<C64> {
        assert!(self.n <= 24, "to_statevector only for n <= 24");
        // psi[idx · χ + r]: partial amplitudes of the first k qubits.
        let mut psi: Vec<C> = vec![C::new(1.0, 0.0)];
        let mut chi = 1;
        for (k, site) in self.sites.iter().enumerate() {
            let len = 1usize << k;
            let mut next = vec![C::new(0.0, 0.0); len * 2 * site.dr];
            for idx in 0..len {
                for l in 0..chi {
                    let p = psi[idx * chi + l];
                    if p.re == 0.0 && p.im == 0.0 {
                        continue;
                    }
                    for s in 0..2 {
                        let row = &site.a[(l * 2 + s) * site.dr..(l * 2 + s + 1) * site.dr];
                        let out = &mut next[(idx | s << k) * site.dr..(idx | s << k) * site.dr + site.dr];
                        for (o, a) in out.iter_mut().zip(row) {
                            *o += p * a;
                        }
                    }
                }
            }
            psi = next;
            chi = site.dr;
        }
        psi.into_iter().map(|c| C64::new(c.re, c.im)).collect()
    }

    /// Top-K for many qubits: `2^60` cannot be enumerated, so the MPS is
    /// **sampled** (perfect site-by-site sampling with the center at 0), and for
    /// each bit string seen its exact probability and phase are known.
    fn sample_top(&self, k: usize, samples: usize) -> Vec<BasisEntry> {
        debug_assert_eq!(self.center, 0);
        let mut rng = crate::rng::Rng64::new(0x5E_ED0F_0A1D);
        let mut seen: std::collections::HashMap<u64, (f64, f64)> = std::collections::HashMap::new();
        for _ in 0..samples {
            let mut v: Vec<C> = vec![C::new(1.0, 0.0)];
            let mut prob = 1.0f64;
            let mut index = 0u64;
            for (q, site) in self.sites.iter().enumerate() {
                // v_s = v · A[s]; since what remains to the right is isometric,
                // |v_s|² is directly the conditional probability of `s`.
                let mut cand = [vec![C::new(0.0, 0.0); site.dr], vec![C::new(0.0, 0.0); site.dr]];
                for (s, c) in cand.iter_mut().enumerate() {
                    for (l, vl) in v.iter().enumerate() {
                        let row = &site.a[(l * 2 + s) * site.dr..(l * 2 + s + 1) * site.dr];
                        for (o, a) in c.iter_mut().zip(row) {
                            *o += vl * a;
                        }
                    }
                }
                let p: [f64; 2] = [cand[0].iter().map(|c| c.norm_sqr()).sum(), cand[1].iter().map(|c| c.norm_sqr()).sum()];
                let tot = (p[0] + p[1]).max(1e-300);
                let s = if rng.next_f64() * tot < p[0] { 0 } else { 1 };
                let ps = (p[s] / tot).max(1e-300);
                prob *= ps;
                if q < 64 {
                    index |= (s as u64) << q;
                }
                let scale = 1.0 / p[s].sqrt().max(1e-150);
                v = cand[s].iter().map(|c| c * scale).collect();
            }
            seen.entry(index).or_insert((prob, v[0].im.atan2(v[0].re)));
        }
        let mut out: Vec<BasisEntry> =
            seen.into_iter().map(|(index, (p, ph))| BasisEntry { index, prob: p as f32, phase: ph as f32 }).collect();
        out.sort_by(|a, b| b.prob.total_cmp(&a.prob).then(a.index.cmp(&b.index)));
        out.truncate(k);
        out
    }
}

impl StateBackend for MpsSvdBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Mps
    }
    fn num_qubits(&self) -> usize {
        self.n
    }
    fn reset(&mut self) {
        // |00…0> is a product state: all the bonds have χ = 1.
        let zero = Site { dl: 1, dr: 1, a: vec![C::new(1.0, 0.0), C::new(0.0, 0.0)] };
        self.sites = vec![zero; self.n];
        self.lambdas = vec![vec![1.0]; self.n.saturating_sub(1)];
        self.center = 0;
        self.fidelity = 1.0;
        self.stale = false;
        self.loose = false;
        self.peak_chi = 1;
    }
    fn apply(&mut self, op: &OpKind) -> Result<(), EngineError> {
        match op {
            OpKind::Gate { m, target, controls, .. } => match controls.as_slice() {
                [] => self.apply_1q(*target as usize, m),
                [c] => self.apply_2q(*c as usize, *target as usize, &mat4_controlled(m, true)),
                _ => return Err(EngineError("MPS: gate on more than 2 qubits (compile with `arity2`)".into())),
            },
            OpKind::Gate2 { a, b, m } => self.apply_2q(*a as usize, *b as usize, m),
            OpKind::Swap { a, b, controls } if controls.is_empty() => self.apply_2q(*a as usize, *b as usize, &mat4_swap()),
            OpKind::Swap { .. } => return Err(EngineError("MPS: controlled swap was not decomposed".into())),
            OpKind::ModMul { .. } => {
                return Err(EngineError("MPS cannot run `mod_mul` as an oracle: it is a non-local permutation".into()))
            }
            _ => return Err(EngineError("operation not supported by the MPS backend".into())),
        }
        Ok(())
    }
    fn prob_one(&mut self, q: usize) -> f64 {
        self.move_center(q);
        let [p0, p1, ..] = self.rho_at_center();
        p1 / (p0 + p1).max(1e-300)
    }
    fn collapse(&mut self, q: usize, outcome: u8) {
        self.move_center(q);
        let [p0, p1, ..] = self.rho_at_center();
        let p = if outcome == 0 { p0 } else { p1 };
        let scale = if p > 0.0 { 1.0 / p.sqrt() } else { 0.0 };
        let site = &mut self.sites[q];
        for l in 0..site.dl {
            for r in 0..site.dr {
                for s in 0..2 {
                    let idx = (l * 2 + s) * site.dr + r;
                    site.a[idx] = if s == outcome as usize { site.a[idx] * scale } else { C::new(0.0, 0.0) };
                }
            }
        }
        // The projector killed entire branches: the bonds may have excess χ. It is
        // removed before the next gate, once for all the measurements in a row.
        self.loose = true;
    }
    fn snapshot(&mut self, top_k: usize) -> Snapshot {
        if self.stale || self.loose {
            self.refresh();
        }
        // Right → left sweep reading ρ_k at each center; it ends at 0.
        self.move_center(self.n - 1);
        let mut qubits = vec![QubitTelemetry::default(); self.n];
        let mut norm = 1.0;
        for k in (0..self.n).rev() {
            self.move_center(k);
            let [p0, p1, re10, im10] = self.rho_at_center();
            norm = p0 + p1;
            qubits[k] = QubitTelemetry::from_rho(p0, p1, re10, im10);
        }
        let top = if top_k == 0 {
            vec![]
        } else if self.n <= 16 {
            let psi = self.to_statevector();
            let mut all: Vec<BasisEntry> = psi
                .iter()
                .enumerate()
                .filter(|(_, c)| c.norm_sqr() > 1e-12)
                .map(|(i, c)| BasisEntry { index: i as u64, prob: c.norm_sqr() as f32, phase: c.arg() as f32 })
                .collect();
            all.sort_by(|a, b| b.prob.total_cmp(&a.prob).then(a.index.cmp(&b.index)));
            all.truncate(top_k);
            all
        } else {
            self.sample_top(top_k, 384)
        };
        let (bonds, spectrum, best) = self.bond_report();
        Snapshot {
            qubits,
            top,
            bonds,
            spectrum,
            spectrum_bond: best,
            fidelity: self.fidelity as f32,
            norm_sqr: norm as f32,
        }
    }
    fn norm_sqr(&mut self) -> f64 {
        let [p0, p1, ..] = self.rho_at_center();
        p0 + p1
    }
    fn amplitude(&mut self, basis: u64) -> C64 {
        let mut v: Vec<C> = vec![C::new(1.0, 0.0)];
        for (q, site) in self.sites.iter().enumerate() {
            let s = if q < 64 { ((basis >> q) & 1) as usize } else { 0 };
            let mut next = vec![C::new(0.0, 0.0); site.dr];
            for (l, vl) in v.iter().enumerate() {
                let row = &site.a[(l * 2 + s) * site.dr..(l * 2 + s + 1) * site.dr];
                for (o, a) in next.iter_mut().zip(row) {
                    *o += vl * a;
                }
            }
            v = next;
        }
        C64::new(v[0].re, v[0].im)
    }
    fn fidelity(&self) -> f64 {
        self.fidelity
    }
    fn sample_basis(&mut self, draws: &[f64]) -> Option<Vec<u64>> {
        if self.n > 64 || draws.is_empty() {
            return (self.n <= 64).then(Vec::new);
        }
        self.move_center(0);
        let mut out = Vec::with_capacity(draws.len());
        let mut rng = Rng64::new(draws[0].to_bits() ^ draws.len() as u64);
        self.descend(0, vec![C::new(1.0, 0.0)], draws.to_vec(), 0, &mut rng, &mut out);
        Some(out)
    }
    fn fork(&mut self) -> Option<Box<dyn StateBackend>> {
        Some(Box::new(self.clone()))
    }
    fn copy_from(&mut self, other: &mut dyn StateBackend) -> bool {
        let Some(other) = (other as &mut dyn std::any::Any).downcast_mut::<Self>().filter(|o| o.n == self.n) else { return false };
        self.clone_from(other);
        true
    }
    fn memory_bytes(&self) -> usize {
        self.sites.iter().map(|s| s.a.len() * 16).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exact(m: &DMatrix<C>, (u, s, vt): &(DMatrix<C>, Vec<f64>, DMatrix<C>)) -> bool {
        let us = DMatrix::from_fn(u.nrows(), s.len(), |i, j| u[(i, j)] * s[j]);
        let near_identity = |x: DMatrix<C>| (&x - DMatrix::<C>::identity(x.nrows(), x.ncols())).norm() < 1e-10;
        (us * vt - m).norm() <= 1e-11 * m.norm().max(1e-300) && near_identity(u.adjoint() * u) && near_identity(vt * vt.adjoint()) && s.windows(2).all(|w| w[0] >= w[1])
    }

    /// The product and the left half of the SVD, for shapes on both sides of every
    /// threshold, against the library.
    #[test]
    fn fast_product_and_left_half() {
        let mut rng = Rng64::new(5);
        for (rows, cols, rank) in [(2, 2, 2), (3, 7, 3), (4, 8, 1), (8, 4, 4), (16, 16, 5), (33, 30, 30), (64, 64, 64), (90, 70, 12), (128, 128, 128)] {
            let mut random = |r: usize, c: usize| DMatrix::from_fn(r, c, |_, _| C::new(rng.next_f64() - 0.5, rng.next_f64() - 0.5));
            let (a, b) = (random(rows, rank), random(rank, cols));
            let m = product(&a, &b);
            assert!((&m - &a * &b).norm() < 1e-12 * m.norm(), "product {rows}x{rank}x{cols}");
            let (u, s) = left_half(&m, 1e-12);
            let (_, exact, _) = svd_sorted(m.clone());
            assert!(s.iter().zip(&exact).all(|(x, y)| (x - y).abs() < 1e-7 * exact[0]), "singular values, {rows}x{cols}");
            let keep = u.columns(0, rank).into_owned();
            assert!((&keep * (keep.adjoint() * &m) - &m).norm() < 1e-7 * m.norm(), "the first {rank} columns contain everything, {rows}x{cols}");
            assert!((u.adjoint() * &u - DMatrix::<C>::identity(s.len(), s.len())).norm() < 1e-11, "isometry, {rows}x{cols}");
        }
    }

    /// Matrices of every rank, with singular values that fall off to almost
    /// nothing: the ones for which the library alone gave wrong factors.
    #[test]
    fn svd_is_right_for_nearly_singular_matrices() {
        let mut rng = crate::rng::Rng64::new(11);
        for round in 0..20_000 {
            let mut pick = |n: u64| (rng.next_u64() % n) as usize;
            let (rows, cols) = (1 + pick(8), 1 + pick(8));
            let (rank, fall) = (1 + pick(rows.min(cols) as u64), [1.0, 1e-3, 1e-8, 1e-15, 1e-16][pick(5)]);
            let mut random = |r: usize, c: usize| DMatrix::from_fn(r, c, |_, _| C::new((rng.next_f64() * 4.0).round() - 2.0, (rng.next_f64() * 4.0).round() - 2.0));
            let (left, right) = (random(rows, rank), random(rank, cols));
            let m = DMatrix::from_fn(rows, rank, |i, j| left[(i, j)] * f64::powi(fall, j as i32)) * right;
            if m.norm() == 0.0 {
                continue;
            }
            assert!(exact(&m, &svd_sorted(m.clone())), "round {round}: {rows}x{cols} rank {rank} fall {fall}");
            assert!(exact(&m, &svd_jacobi(m.clone())), "Jacobi, round {round}: {rows}x{cols} rank {rank} fall {fall}");
        }
    }
}
