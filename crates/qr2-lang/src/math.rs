//! Complex arithmetic and gate matrices in `f64`.
//!
//! **Why `f64` here when the statevector stores `f32`:** gates are
//! *composed* (gate fusion) and their angles can be tiny (the QFT uses
//! rotations of `π / 2^k`). In `f32` an angle of `π/2^24` is already
//! indistinguishable from 0 and `cos(θ)` rounds to exactly 1: the gate is no
//! longer unitary. That is why all *matrix* arithmetic lives in double
//! precision and rounding to `f32` only happens when touching the amplitudes.

use std::ops::{Add, Mul, Neg, Sub};

/// Minimal complex number (we avoid dependencies in the language crate).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct C64 {
    pub re: f64,
    pub im: f64,
}

impl C64 {
    pub const ZERO: C64 = C64 { re: 0.0, im: 0.0 };
    pub const ONE: C64 = C64 { re: 1.0, im: 0.0 };
    pub const I: C64 = C64 { re: 0.0, im: 1.0 };

    #[inline]
    pub const fn new(re: f64, im: f64) -> Self {
        C64 { re, im }
    }
    /// `r · e^{iθ}`
    #[inline]
    pub fn from_polar(r: f64, theta: f64) -> Self {
        C64::new(r * theta.cos(), r * theta.sin())
    }
    #[inline]
    pub fn conj(self) -> Self {
        C64::new(self.re, -self.im)
    }
    #[inline]
    pub fn norm_sqr(self) -> f64 {
        self.re * self.re + self.im * self.im
    }
    #[inline]
    pub fn abs(self) -> f64 {
        self.norm_sqr().sqrt()
    }
    #[inline]
    pub fn arg(self) -> f64 {
        self.im.atan2(self.re)
    }
    #[inline]
    pub fn scale(self, k: f64) -> Self {
        C64::new(self.re * k, self.im * k)
    }
    /// Principal square root.
    pub fn sqrt(self) -> Self {
        C64::from_polar(self.abs().sqrt(), self.arg() / 2.0)
    }
    pub fn inv(self) -> Self {
        let d = self.norm_sqr();
        C64::new(self.re / d, -self.im / d)
    }
}

impl Add for C64 {
    type Output = C64;
    #[inline]
    fn add(self, o: C64) -> C64 {
        C64::new(self.re + o.re, self.im + o.im)
    }
}
impl Sub for C64 {
    type Output = C64;
    #[inline]
    fn sub(self, o: C64) -> C64 {
        C64::new(self.re - o.re, self.im - o.im)
    }
}
impl Mul for C64 {
    type Output = C64;
    #[inline]
    fn mul(self, o: C64) -> C64 {
        C64::new(self.re * o.re - self.im * o.im, self.re * o.im + self.im * o.re)
    }
}
impl Neg for C64 {
    type Output = C64;
    #[inline]
    fn neg(self) -> C64 {
        C64::new(-self.re, -self.im)
    }
}

/// 2×2 matrix (1-qubit gate). `m[row][column]`.
pub type Mat2 = [[C64; 2]; 2];
/// 4×4 matrix (2-qubit gate on `(a, b)`). Basis index = `bit_a + 2·bit_b`.
pub type Mat4 = [[C64; 4]; 4];

const Z0: C64 = C64::ZERO;
const O1: C64 = C64::ONE;

pub fn mat2_identity() -> Mat2 {
    [[O1, Z0], [Z0, O1]]
}

/// Product `a · b` (`b` acts first, then `a`).
pub fn mat2_mul(a: &Mat2, b: &Mat2) -> Mat2 {
    let mut r = [[Z0; 2]; 2];
    for i in 0..2 {
        for j in 0..2 {
            r[i][j] = a[i][0] * b[0][j] + a[i][1] * b[1][j];
        }
    }
    r
}

/// Adjoint (conjugate transpose). For a unitary it is the inverse.
pub fn mat2_dagger(a: &Mat2) -> Mat2 {
    [[a[0][0].conj(), a[1][0].conj()], [a[0][1].conj(), a[1][1].conj()]]
}

pub fn mat2_is_identity(a: &Mat2, eps: f64) -> bool {
    (a[0][0] - O1).abs() < eps && (a[1][1] - O1).abs() < eps && a[0][1].abs() < eps && a[1][0].abs() < eps
}

/// Square root of a 2×2 unitary: returns `V` with `V·V = U`.
///
/// Used to decompose multi-controlled gates into 2-qubit gates
/// (construction of Barenco et al.): `CC-U = C-V · CX · C-V† · CX · C-V`.
/// Closed form (Cayley–Hamilton): `√U = (U + s·I) / t` with `s = √det U`,
/// `t = √(tr U + 2s)`.
pub fn mat2_sqrt(u: &Mat2) -> Mat2 {
    let det = u[0][0] * u[1][1] - u[0][1] * u[1][0];
    let tr = u[0][0] + u[1][1];
    let mut s = det.sqrt();
    let mut t2 = tr + s.scale(2.0);
    if t2.abs() < 1e-9 {
        // The other branch of the root (opposite eigenvalues, e.g. Z·e^{iφ}).
        s = -s;
        t2 = tr + s.scale(2.0);
    }
    if t2.abs() < 1e-9 {
        // U = λ·I  →  √U = √λ·I
        let l = u[0][0].sqrt();
        return [[l, Z0], [Z0, l]];
    }
    let t = t2.sqrt().inv();
    [
        [(u[0][0] + s) * t, u[0][1] * t],
        [u[1][0] * t, (u[1][1] + s) * t],
    ]
}

/// `U^k` for any real `k`: the principal power (the phases of the eigenvalues
/// are taken in `(-π, π]`). By interpolation, `U^k = a·I + b·U`.
pub fn mat2_pow(u: &Mat2, k: f64) -> Mat2 {
    let power = |l: C64| {
        let angle = if l.arg() < -std::f64::consts::PI + 1e-9 { -l.arg() } else { l.arg() };
        C64::from_polar(l.abs().powf(k), angle * k)
    };
    let half = (u[0][0] + u[1][1]).scale(0.5);
    let det = u[0][0] * u[1][1] - u[0][1] * u[1][0];
    let root = (half * half - det).sqrt();
    let (l1, l2) = (half + root, half - root);
    if root.abs() < 1e-9 {
        return [[power(half), Z0], [Z0, power(half)]];   // a multiple of the identity
    }
    let b = (power(l1) - power(l2)) * root.scale(2.0).inv();
    let a = power(l1) - b * l1;
    [[a + b * u[0][0], b * u[0][1]], [b * u[1][0], a + b * u[1][1]]]
}

pub fn mat4_identity() -> Mat4 {
    let mut r = [[Z0; 4]; 4];
    for (i, row) in r.iter_mut().enumerate() {
        row[i] = O1;
    }
    r
}

pub fn mat4_mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut r = [[Z0; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            let mut acc = Z0;
            for k in 0..4 {
                acc = acc + a[i][k] * b[k][j];
            }
            r[i][j] = acc;
        }
    }
    r
}

pub fn mat4_dagger(a: &Mat4) -> Mat4 {
    let mut r = [[Z0; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            r[i][j] = a[j][i].conj();
        }
    }
    r
}

/// Re-expresses a matrix defined on `(a, b)` as a matrix on `(b, a)`:
/// it is enough to swap basis indices 1 (`|a=1,b=0>`) and 2 (`|a=0,b=1>`).
pub fn mat4_swap_qubits(m: &Mat4) -> Mat4 {
    const P: [usize; 4] = [0, 2, 1, 3];
    let mut r = [[Z0; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            r[P[i]][P[j]] = m[i][j];
        }
    }
    r
}

/// 1-qubit gate embedded in the pair `(a, b)`: `on_b = false` acts
/// on `a` (`m ⊗ I` in our index convention), `true` on `b`.
pub fn mat4_embed_1q(m: &Mat2, on_b: bool) -> Mat4 {
    let mut r = [[Z0; 4]; 4];
    for other in 0..2 {
        for i in 0..2 {
            for j in 0..2 {
                if on_b {
                    r[other + 2 * i][other + 2 * j] = m[i][j];
                } else {
                    r[i + 2 * other][j + 2 * other] = m[i][j];
                }
            }
        }
    }
    r
}

/// Controlled `m`: `control_is_a = true` → control `a`, target `b`.
pub fn mat4_controlled(m: &Mat2, control_is_a: bool) -> Mat4 {
    let mut r = mat4_identity();
    for i in 0..2 {
        for j in 0..2 {
            if control_is_a {
                r[1 + 2 * i][1 + 2 * j] = m[i][j];
            } else {
                r[i + 2][j + 2] = m[i][j];
            }
        }
    }
    r
}

pub fn mat4_swap() -> Mat4 {
    let mut r = [[Z0; 4]; 4];
    r[0][0] = O1;
    r[1][2] = O1;
    r[2][1] = O1;
    r[3][3] = O1;
    r
}


// ---------------------------------------------------------------------------
// Dense k-qubit matrices (multi-qubit fusion). `dim = 2^k`, row-major,
// and bit `j` of the basis index corresponds to `qubits[j]`.
// ---------------------------------------------------------------------------

pub fn dense_identity(dim: usize) -> Vec<C64> {
    let mut m = vec![C64::ZERO; dim * dim];
    for i in 0..dim {
        m[i * dim + i] = C64::ONE;
    }
    m
}

/// Product `a · b` of two `dim × dim` matrices.
pub fn dense_mul(a: &[C64], b: &[C64], dim: usize) -> Vec<C64> {
    let mut r = vec![C64::ZERO; dim * dim];
    for i in 0..dim {
        for k in 0..dim {
            let x = a[i * dim + k];
            if x.re == 0.0 && x.im == 0.0 {
                continue;
            }
            for j in 0..dim {
                r[i * dim + j] = r[i * dim + j] + x * b[k * dim + j];
            }
        }
    }
    r
}

/// Extends `m` (defined on `from`) to the space of `to ⊇ from`: `m ⊗ I` with
/// the qubits in the order of `to`.
pub fn dense_embed(m: &[C64], from: &[u32], to: &[u32]) -> Vec<C64> {
    let (df, dt) = (1usize << from.len(), 1usize << to.len());
    if from == to {
        return m.to_vec();
    }
    // (a matrix of 8 qubits is already 1 MB: there are never that many)
    let mut places = [0usize; 8];
    for (place, q) in places.iter_mut().zip(from) {
        *place = to.iter().position(|t| t == q).expect("from ⊆ to");
    }
    let pos = &places[..from.len()];
    let fmask = pos.iter().fold(0usize, |a, &p| a | 1 << p);
    let sub = |i: usize| pos.iter().enumerate().fold(0usize, |a, (j, &p)| a | ((i >> p) & 1) << j);
    let mut r = vec![C64::ZERO; dt * dt];
    for row in 0..dt {
        for col in 0..dt {
            if (row ^ col) & !fmask == 0 {
                r[row * dt + col] = m[sub(row) * df + sub(col)];
            }
        }
    }
    r
}

pub fn dense_is_identity(m: &[C64], dim: usize, eps: f64) -> bool {
    (0..dim * dim).all(|i| (m[i] - if i / dim == i % dim { C64::ONE } else { C64::ZERO }).abs() < eps)
}

// ---------------------------------------------------------------------------
// Standard gates
// ---------------------------------------------------------------------------

pub fn gate_h() -> Mat2 {
    let s = std::f64::consts::FRAC_1_SQRT_2;
    [[C64::new(s, 0.0), C64::new(s, 0.0)], [C64::new(s, 0.0), C64::new(-s, 0.0)]]
}
pub fn gate_x() -> Mat2 {
    [[Z0, O1], [O1, Z0]]
}
pub fn gate_y() -> Mat2 {
    [[Z0, C64::new(0.0, -1.0)], [C64::I, Z0]]
}
pub fn gate_z() -> Mat2 {
    [[O1, Z0], [Z0, C64::new(-1.0, 0.0)]]
}
/// `phase(θ) = diag(1, e^{iθ})`. `S = phase(π/2)`, `T = phase(π/4)`, `Z = phase(π)`.
pub fn gate_phase(theta: f64) -> Mat2 {
    [[O1, Z0], [Z0, C64::from_polar(1.0, theta)]]
}
pub fn gate_rx(theta: f64) -> Mat2 {
    let (c, s) = ((theta / 2.0).cos(), (theta / 2.0).sin());
    [[C64::new(c, 0.0), C64::new(0.0, -s)], [C64::new(0.0, -s), C64::new(c, 0.0)]]
}
pub fn gate_ry(theta: f64) -> Mat2 {
    let (c, s) = ((theta / 2.0).cos(), (theta / 2.0).sin());
    [[C64::new(c, 0.0), C64::new(-s, 0.0)], [C64::new(s, 0.0), C64::new(c, 0.0)]]
}
/// √X: applied twice it gives X.
pub fn gate_sx() -> Mat2 {
    let (p, n) = (C64::new(0.5, 0.5), C64::new(0.5, -0.5));
    [[p, n], [n, p]]
}
/// General 1-qubit rotation, with the OpenQASM 3 / Qiskit convention:
/// `U(θ, φ, λ) = [[cos(θ/2), −e^{iλ}·sin(θ/2)], [e^{iφ}·sin(θ/2), e^{i(φ+λ)}·cos(θ/2)]]`.
pub fn gate_u(theta: f64, phi: f64, lambda: f64) -> Mat2 {
    let (c, s) = ((theta / 2.0).cos(), (theta / 2.0).sin());
    [[C64::new(c, 0.0), C64::from_polar(-s, lambda)], [C64::from_polar(s, phi), C64::from_polar(c, phi + lambda)]]
}
pub fn gate_rz(theta: f64) -> Mat2 {
    [[C64::from_polar(1.0, -theta / 2.0), Z0], [Z0, C64::from_polar(1.0, theta / 2.0)]]
}

// ---------------------------------------------------------------------------
// Integer modular arithmetic (for `mod_mul`, `pow_mod`, and the lowering of Shor)
// ---------------------------------------------------------------------------

pub fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

pub fn mul_mod(a: u64, b: u64, n: u64) -> u64 {
    ((a as u128 * b as u128) % n as u128) as u64
}

pub fn pow_mod(mut base: u64, mut exp: u64, n: u64) -> u64 {
    if n == 1 {
        return 0;
    }
    let mut acc = 1u64;
    base %= n;
    while exp > 0 {
        if exp & 1 == 1 {
            acc = mul_mod(acc, base, n);
        }
        base = mul_mod(base, base, n);
        exp >>= 1;
    }
    acc
}

/// Modular inverse by the extended Euclidean algorithm. `None` if `gcd(a, n) != 1`.
pub fn mod_inv(a: u64, n: u64) -> Option<u64> {
    let (mut r0, mut r1) = (n as i128, (a % n) as i128);
    let (mut t0, mut t1) = (0i128, 1i128);
    while r1 != 0 {
        let q = r0 / r1;
        (r0, r1) = (r1, r0 - q * r1);
        (t0, t1) = (t1, t0 - q * t1);
    }
    if r0 != 1 {
        return None;
    }
    Some(t0.rem_euclid(n as i128) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powers_of_unitaries() {
        let close = |a: &Mat2, b: &Mat2| a.iter().flatten().zip(b.iter().flatten()).all(|(x, y)| (*x - *y).abs() < 1e-9);
        for u in [gate_x(), gate_z(), gate_h(), gate_y(), gate_phase(0.3), gate_rx(1.1), gate_u(0.4, 1.9, -0.8), mat2_identity()] {
            let third = mat2_pow(&u, 1.0 / 3.0);
            assert!(close(&mat2_mul(&third, &mat2_mul(&third, &third)), &u));
            assert!(close(&mat2_pow(&u, -1.0), &mat2_dagger(&u)) && close(&mat2_pow(&u, 1.0), &u));
        }
        assert!(close(&mat2_pow(&gate_x(), 0.5), &gate_sx()));
    }

    #[test]
    fn sqrt_of_unitaries() {
        for u in [gate_x(), gate_z(), gate_h(), gate_y(), gate_phase(0.3), gate_rx(1.1), mat2_identity()] {
            let v = mat2_sqrt(&u);
            let vv = mat2_mul(&v, &v);
            for i in 0..2 {
                for j in 0..2 {
                    assert!((vv[i][j] - u[i][j]).abs() < 1e-12, "V·V != U");
                }
            }
            // V must also be unitary.
            assert!(mat2_is_identity(&mat2_mul(&v, &mat2_dagger(&v)), 1e-12));
        }
    }

    #[test]
    fn modular_inverse() {
        assert_eq!(mod_inv(7, 15), Some(13));
        assert_eq!(mod_inv(6, 15), None);
        assert_eq!(pow_mod(7, 4, 15), 1);
    }
}
