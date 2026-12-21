//! Aritmética compleja y matrices de compuertas en `f64`.
//!
//! **Por qué `f64` acá si el statevector guarda `f32`:** las compuertas se
//! *componen* (gate fusion) y sus ángulos pueden ser minúsculos (la QFT usa
//! rotaciones de `π / 2^k`). En `f32` un ángulo de `π/2^24` ya es
//! indistinguible de 0 y `cos(θ)` redondea a exactamente 1: la compuerta deja
//! de ser unitaria. Por eso toda la aritmética *de matrices* vive en doble
//! precisión y recién al tocar las amplitudes se redondea a `f32`.

use std::ops::{Add, Mul, Neg, Sub};

/// Número complejo mínimo (evitamos dependencias en el crate del lenguaje).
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
    /// Raíz cuadrada principal.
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

/// Matriz 2×2 (compuerta de 1 qubit). `m[fila][columna]`.
pub type Mat2 = [[C64; 2]; 2];
/// Matriz 4×4 (compuerta de 2 qubits `(a, b)`). Índice de base = `bit_a + 2·bit_b`.
pub type Mat4 = [[C64; 4]; 4];

const Z0: C64 = C64::ZERO;
const O1: C64 = C64::ONE;

pub fn mat2_identity() -> Mat2 {
    [[O1, Z0], [Z0, O1]]
}

/// Producto `a · b` (primero actúa `b`, después `a`).
pub fn mat2_mul(a: &Mat2, b: &Mat2) -> Mat2 {
    let mut r = [[Z0; 2]; 2];
    for i in 0..2 {
        for j in 0..2 {
            r[i][j] = a[i][0] * b[0][j] + a[i][1] * b[1][j];
        }
    }
    r
}

/// Adjunta (transpuesta conjugada). Para una unitaria es su inversa.
pub fn mat2_dagger(a: &Mat2) -> Mat2 {
    [[a[0][0].conj(), a[1][0].conj()], [a[0][1].conj(), a[1][1].conj()]]
}

pub fn mat2_is_identity(a: &Mat2, eps: f64) -> bool {
    (a[0][0] - O1).abs() < eps && (a[1][1] - O1).abs() < eps && a[0][1].abs() < eps && a[1][0].abs() < eps
}

/// Raíz cuadrada de una unitaria 2×2: devuelve `V` con `V·V = U`.
///
/// Se usa para descomponer compuertas multi-controladas en compuertas de 2
/// qubits (construcción de Barenco et al.): `CC-U = C-V · CX · C-V† · CX · C-V`.
/// Fórmula cerrada (Cayley–Hamilton): `√U = (U + s·I) / t` con `s = √det U`,
/// `t = √(tr U + 2s)`.
pub fn mat2_sqrt(u: &Mat2) -> Mat2 {
    let det = u[0][0] * u[1][1] - u[0][1] * u[1][0];
    let tr = u[0][0] + u[1][1];
    let mut s = det.sqrt();
    let mut t2 = tr + s.scale(2.0);
    if t2.abs() < 1e-9 {
        // La otra rama de la raíz (autovalores opuestos, p. ej. Z·e^{iφ}).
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

/// Re-expresa una matriz definida sobre `(a, b)` como matriz sobre `(b, a)`:
/// basta intercambiar los índices de base 1 (`|a=1,b=0>`) y 2 (`|a=0,b=1>`).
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

/// Compuerta de 1 qubit embebida en el par `(a, b)`: `on_b = false` actúa
/// sobre `a` (`m ⊗ I` en nuestra convención de índices), `true` sobre `b`.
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

/// `m` controlada: `control_is_a = true` → control `a`, target `b`.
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
// Matrices densas de k qubits (fusión multi-qubit). `dim = 2^k`, row-major,
// y el bit `j` del índice de base corresponde a `qubits[j]`.
// ---------------------------------------------------------------------------

pub fn dense_identity(dim: usize) -> Vec<C64> {
    let mut m = vec![C64::ZERO; dim * dim];
    for i in 0..dim {
        m[i * dim + i] = C64::ONE;
    }
    m
}

/// Producto `a · b` de dos matrices `dim × dim`.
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

/// Extiende `m` (definida sobre `from`) al espacio de `to ⊇ from`: `m ⊗ I` con
/// los qubits en el orden de `to`.
pub fn dense_embed(m: &[C64], from: &[u32], to: &[u32]) -> Vec<C64> {
    let (df, dt) = (1usize << from.len(), 1usize << to.len());
    let pos: Vec<usize> = from.iter().map(|q| to.iter().position(|t| t == q).expect("from ⊆ to")).collect();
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
// Compuertas estándar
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
/// √X: aplicada dos veces da X.
pub fn gate_sx() -> Mat2 {
    let (p, n) = (C64::new(0.5, 0.5), C64::new(0.5, -0.5));
    [[p, n], [n, p]]
}
/// Rotación general de 1 qubit, con la convención de OpenQASM 3 / Qiskit:
/// `U(θ, φ, λ) = [[cos(θ/2), −e^{iλ}·sin(θ/2)], [e^{iφ}·sin(θ/2), e^{i(φ+λ)}·cos(θ/2)]]`.
pub fn gate_u(theta: f64, phi: f64, lambda: f64) -> Mat2 {
    let (c, s) = ((theta / 2.0).cos(), (theta / 2.0).sin());
    [[C64::new(c, 0.0), C64::from_polar(-s, lambda)], [C64::from_polar(s, phi), C64::from_polar(c, phi + lambda)]]
}
pub fn gate_rz(theta: f64) -> Mat2 {
    [[C64::from_polar(1.0, -theta / 2.0), Z0], [Z0, C64::from_polar(1.0, theta / 2.0)]]
}

// ---------------------------------------------------------------------------
// Aritmética modular entera (para `mod_mul`, `pow_mod`, y el lowering de Shor)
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

/// Inverso modular por Euclides extendido. `None` si `gcd(a, n) != 1`.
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
    fn sqrt_de_unitarias() {
        for u in [gate_x(), gate_z(), gate_h(), gate_y(), gate_phase(0.3), gate_rx(1.1), mat2_identity()] {
            let v = mat2_sqrt(&u);
            let vv = mat2_mul(&v, &v);
            for i in 0..2 {
                for j in 0..2 {
                    assert!((vv[i][j] - u[i][j]).abs() < 1e-12, "V·V != U");
                }
            }
            // V también debe ser unitaria.
            assert!(mat2_is_identity(&mat2_mul(&v, &mat2_dagger(&v)), 1e-12));
        }
    }

    #[test]
    fn inverso_modular() {
        assert_eq!(mod_inv(7, 15), Some(13));
        assert_eq!(mod_inv(6, 15), None);
        assert_eq!(pow_mod(7, 4, 15), 1);
    }
}
