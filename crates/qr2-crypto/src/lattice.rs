//! Toy lattices: LWE, the closest vector problem and a miniature ML-KEM
//! (Kyber).
//!
//! Everything here is **for teaching**: the parameters are so small that they
//! can be viewed on a screen and broken by brute force. What is preserved is
//! the *shape* of the computations, which is the same as in FIPS 203.
//!
//! ## LWE in one line
//! Given `A` (a random public matrix) and `b = A·s + e (mod q)`, find `s`.
//! Without the error `e` it is high-school linear algebra (Gaussian
//! elimination). With a small `e` nobody knows an efficient method, classical
//! or quantum.
//!
//! ## What the mini ML-KEM lacks to be the real one
//! `n = 256` (here 8), multiplication by NTT (here the schoolbook one),
//! compression of `u` and `v`, matrix `A` derived from a seed with SHAKE, and
//! the Fujisaki-Okamoto transform that makes it secure against chosen
//! ciphertexts. Without the latter it is just encryption, not a secure KEM.

use qr2_lang::math::mod_inv;

/// ML-KEM modulus.
pub const KYBER_Q: i64 = 3329;

/// Small random values from the host's source.
pub struct Dice<'a>(pub &'a mut dyn FnMut() -> u64);

impl Dice<'_> {
    pub fn below(&mut self, n: u64) -> u64 {
        (self.0)() % n.max(1)
    }
    /// Uniform integer in `[-bound, bound]`.
    pub fn centered(&mut self, bound: u64) -> i64 {
        self.below(2 * bound + 1) as i64 - bound as i64
    }
    /// Centered binomial with parameter `eta` (the ML-KEM distribution):
    /// sum of `eta` bits minus the sum of another `eta` bits. Values in `[-eta, eta]`.
    pub fn cbd(&mut self, eta: u32) -> i64 {
        let word = (self.0)();
        let ones = |shift: u32| ((word >> shift) & ((1 << eta) - 1)).count_ones() as i64;
        ones(0) - ones(eta)
    }
}

// ───────────────────────────── LWE (Regev) ─────────────────────────────

/// An LWE instance: `b = A·s + e (mod q)`.
#[derive(Clone, Debug, PartialEq)]
pub struct Lwe {
    pub q: u64,
    pub a: Vec<Vec<u64>>,
    pub s: Vec<u64>,
    pub e: Vec<i64>,
    pub b: Vec<u64>,
}

pub fn lwe_keygen(n: usize, m: usize, q: u64, noise: u64, dice: &mut Dice) -> Lwe {
    let s: Vec<u64> = (0..n).map(|_| dice.below(q)).collect();
    let a: Vec<Vec<u64>> = (0..m).map(|_| (0..n).map(|_| dice.below(q)).collect()).collect();
    let e: Vec<i64> = (0..m).map(|_| dice.centered(noise)).collect();
    let b = a.iter().zip(&e).map(|(row, &err)| (dot(row, &s, q) as i64 + err).rem_euclid(q as i64) as u64).collect();
    Lwe { q, a, s, e, b }
}

fn dot(x: &[u64], y: &[u64], q: u64) -> u64 {
    x.iter().zip(y).fold(0, |acc, (a, b)| (acc + a * b) % q)
}

/// Encrypts one bit: adds up a random subset of the public equations and
/// hides the bit at the halfway point of the ring. Returns `(u, v, rows used)`.
pub fn lwe_encrypt(a: &[Vec<u64>], b: &[u64], q: u64, bit: u64, dice: &mut Dice) -> (Vec<u64>, u64, Vec<usize>) {
    let n = a.first().map_or(0, Vec::len);
    let mut rows: Vec<usize> = (0..a.len()).filter(|_| dice.below(2) == 1).collect();
    if rows.is_empty() {
        rows.push(dice.below(a.len() as u64) as usize);
    }
    let mut u = vec![0u64; n];
    let mut v = (bit & 1) * (q / 2);
    for &r in &rows {
        for (acc, x) in u.iter_mut().zip(&a[r]) {
            *acc = (*acc + x) % q;
        }
        v = (v + b[r]) % q;
    }
    (u, v, rows)
}

/// Decrypts: `d = v − u·s`. Without noise `d` would be exactly 0 or `q/2`; with
/// noise it ends up close to one of the two. Returns `(bit, d)`.
pub fn lwe_decrypt(s: &[u64], u: &[u64], v: u64, q: u64) -> (u64, u64) {
    let d = (v + q - dot(u, s, q)) % q;
    let near_half = d.abs_diff(q / 2);
    let near_zero = d.min(q - d);
    ((near_half < near_zero) as u64, d)
}

/// The linear algebra attack: Gaussian elimination modulo `q` (prime) using
/// the first independent equations. Returns the candidate `s` and how many of
/// the `m` equations it satisfies exactly.
pub fn lwe_gauss_attack(a: &[Vec<u64>], b: &[u64], q: u64) -> Option<(Vec<u64>, usize)> {
    let n = a.first()?.len();
    let mut rows: Vec<Vec<u64>> = a.iter().zip(b).map(|(r, &y)| r.iter().copied().chain([y]).collect()).collect();
    let mut pivot_row = 0;
    for col in 0..n {
        let found = (pivot_row..rows.len()).find(|&r| rows[r][col] % q != 0)?;
        rows.swap(pivot_row, found);
        let inv = mod_inv(rows[pivot_row][col], q)?;
        for x in rows[pivot_row].iter_mut() {
            *x = *x * inv % q;
        }
        let pivot = rows[pivot_row].clone();
        for (r, row) in rows.iter_mut().enumerate() {
            if r != pivot_row && row[col] != 0 {
                let k = row[col];
                for (x, p) in row.iter_mut().zip(&pivot) {
                    *x = (*x + q * q - k * p) % q;
                }
            }
        }
        pivot_row += 1;
    }
    let s: Vec<u64> = (0..n).map(|i| rows[i][n]).collect();
    let fits = a.iter().zip(b).filter(|(row, &y)| dot(row, &s, q) == y).count();
    Some((s, fits))
}

// ─────────────────────── Closest vector in 2D ───────────────────────

/// Babai rounding: writes the point in the given basis, rounds the
/// coefficients and maps back. With a "good" basis (short and nearly
/// orthogonal) it finds the closest lattice point; with a "bad" one it misses.
/// Returns `(coefficients, lattice point)`.
pub fn babai_round(basis: [[f64; 2]; 2], target: [f64; 2]) -> Option<([i64; 2], [f64; 2])> {
    let [[a, b], [c, d]] = basis;
    let det = a * d - b * c;
    if det.abs() < 1e-9 {
        return None;
    }
    // target = k0·(a, b) + k1·(c, d)
    let k0 = ((target[0] * d - target[1] * c) / det).round();
    let k1 = ((target[1] * a - target[0] * b) / det).round();
    Some(([k0 as i64, k1 as i64], [k0 * a + k1 * c, k0 * b + k1 * d]))
}

/// The true closest point, by brute force around Babai's answer (enough for
/// drawing; in dimension 500 this is impossible).
pub fn closest_point(basis: [[f64; 2]; 2], target: [f64; 2], window: i64) -> Option<[f64; 2]> {
    let ([k0, k1], _) = babai_round(basis, target)?;
    let [[a, b], [c, d]] = basis;
    let mut best: Option<([f64; 2], f64)> = None;
    for i in k0 - window..=k0 + window {
        for j in k1 - window..=k1 + window {
            let p = [i as f64 * a + j as f64 * c, i as f64 * b + j as f64 * d];
            let dist = (p[0] - target[0]).powi(2) + (p[1] - target[1]).powi(2);
            if best.is_none_or(|(_, best_dist)| dist < best_dist) {
                best = Some((p, dist));
            }
        }
    }
    best.map(|(p, _)| p)
}

// ───────────────────────── Miniature ML-KEM ─────────────────────────

/// Polynomial of degree `< n` with coefficients in `[0, q)`.
pub type Poly = Vec<i64>;

fn reduce(x: i64) -> i64 {
    x.rem_euclid(KYBER_Q)
}

pub fn poly_add(a: &[i64], b: &[i64]) -> Poly {
    a.iter().zip(b).map(|(x, y)| reduce(x + y)).collect()
}

pub fn poly_sub(a: &[i64], b: &[i64]) -> Poly {
    a.iter().zip(b).map(|(x, y)| reduce(x - y)).collect()
}

/// Product in `Z_q[x] / (xⁿ + 1)`: past `xⁿ` the term wraps around with its
/// sign flipped (`xⁿ = −1`). ML-KEM does this same thing with the NTT.
pub fn poly_mul(a: &[i64], b: &[i64]) -> Poly {
    let n = a.len();
    let mut out = vec![0i64; n];
    for (i, x) in a.iter().enumerate() {
        for (j, y) in b.iter().enumerate() {
            let k = i + j;
            let term = x * y % KYBER_Q;
            if k < n {
                out[k] = reduce(out[k] + term);
            } else {
                out[k - n] = reduce(out[k - n] - term);
            }
        }
    }
    out
}

/// Dot product of two vectors of polynomials.
fn inner(a: &[Poly], b: &[Poly], n: usize) -> Poly {
    a.iter().zip(b).fold(vec![0; n], |acc, (x, y)| poly_add(&acc, &poly_mul(x, y)))
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToyKemKey {
    pub n: usize,
    /// Public `k × k` matrix of uniform polynomials.
    pub a: Vec<Vec<Poly>>,
    /// Secret and error, both small.
    pub s: Vec<Poly>,
    pub e: Vec<Poly>,
    /// `t = A·s + e`: the public key, together with `A`.
    pub t: Vec<Poly>,
}

pub const TOY_K: usize = 2;
pub const TOY_ETA: u32 = 2;

fn small_poly(n: usize, dice: &mut Dice) -> Poly {
    (0..n).map(|_| reduce(dice.cbd(TOY_ETA))).collect()
}

pub fn toy_keygen(n: usize, dice: &mut Dice) -> ToyKemKey {
    let a: Vec<Vec<Poly>> = (0..TOY_K).map(|_| (0..TOY_K).map(|_| (0..n).map(|_| dice.below(KYBER_Q as u64) as i64).collect()).collect()).collect();
    let s: Vec<Poly> = (0..TOY_K).map(|_| small_poly(n, dice)).collect();
    let e: Vec<Poly> = (0..TOY_K).map(|_| small_poly(n, dice)).collect();
    let t = (0..TOY_K).map(|i| poly_add(&inner(&a[i], &s, n), &e[i])).collect();
    ToyKemKey { n, a, s, e, t }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToyCiphertext {
    pub r: Vec<Poly>,
    pub e1: Vec<Poly>,
    pub e2: Poly,
    pub u: Vec<Poly>,
    pub v: Poly,
}

/// Encapsulates the bits `message` (one per coefficient):
/// `u = Aᵀ·r + e1`,  `v = tᵀ·r + e2 + ⌈q/2⌉·m`.
pub fn toy_encaps(a: &[Vec<Poly>], t: &[Poly], message: &[u8], dice: &mut Dice) -> ToyCiphertext {
    let n = message.len();
    let r: Vec<Poly> = (0..TOY_K).map(|_| small_poly(n, dice)).collect();
    let e1: Vec<Poly> = (0..TOY_K).map(|_| small_poly(n, dice)).collect();
    let e2 = small_poly(n, dice);
    let u = (0..TOY_K)
        .map(|j| {
            let column: Vec<Poly> = (0..TOY_K).map(|i| a[i][j].clone()).collect();
            poly_add(&inner(&column, &r, n), &e1[j])
        })
        .collect();
    let half = (KYBER_Q + 1) / 2;
    let scaled: Poly = message.iter().map(|&bit| (bit as i64 & 1) * half).collect();
    let v = poly_add(&poly_add(&inner(t, &r, n), &e2), &scaled);
    ToyCiphertext { r, e1, e2, u, v }
}

/// Decapsulates: `w = v − sᵀ·u = ⌈q/2⌉·m + small noise`. Returns the bits
/// and, per coefficient, how far `w` strayed from the ideal value (the noise).
pub fn toy_decaps(s: &[Poly], u: &[Poly], v: &[i64]) -> (Vec<u8>, Poly, Vec<i64>) {
    let n = v.len();
    let w = poly_sub(v, &inner(s, u, n));
    let half = (KYBER_Q + 1) / 2;
    let centered = |x: i64| if x > KYBER_Q / 2 { x - KYBER_Q } else { x };
    let mut bits = Vec::with_capacity(n);
    let mut noise = Vec::with_capacity(n);
    for &x in &w {
        let to_zero = centered(x);
        let to_half = centered(reduce(x - half));
        let bit = (to_half.abs() < to_zero.abs()) as u8;
        bits.push(bit);
        noise.push(if bit == 1 { to_half } else { to_zero });
    }
    (bits, w, noise)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dice_fn() -> impl FnMut() -> u64 {
        let mut seed = 0x1234_5678_9ABC_DEF1u64;
        move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        }
    }

    #[test]
    fn lwe_encrypts_and_decrypts_and_gauss_only_wins_without_noise() {
        let mut f = dice_fn();
        let mut dice = Dice(&mut f);
        // With small noise (m·β < q/4) decryption never fails.
        let key = lwe_keygen(4, 12, 257, 2, &mut dice);
        for bit in [0, 1, 1, 0, 1] {
            let (u, v, _) = lwe_encrypt(&key.a, &key.b, key.q, bit, &mut dice);
            assert_eq!(lwe_decrypt(&key.s, &u, v, key.q).0, bit);
        }
        // The linear attack does not recover the secret: it does not explain all the equations.
        let (guess, fits) = lwe_gauss_attack(&key.a, &key.b, key.q).unwrap();
        assert!(guess != key.s && fits < 12, "with noise Gauss should not succeed (satisfies {fits})");
        // Without noise it does: it is an ordinary linear system.
        let clean = lwe_keygen(4, 12, 257, 0, &mut dice);
        assert_eq!(lwe_gauss_attack(&clean.a, &clean.b, clean.q).unwrap(), (clean.s.clone(), 12));
    }

    #[test]
    fn babai_succeeds_with_a_good_basis_and_fails_with_a_bad_one() {
        // The same lattice with two bases: the bad one is the good one times a matrix of determinant 1.
        let good = [[4.0, 1.0], [-1.0, 4.0]];
        let bad = [[4.0 * 7.0 - 1.0 * 5.0, 1.0 * 7.0 + 4.0 * 5.0], [4.0 * 4.0 - 1.0 * 3.0, 1.0 * 4.0 + 4.0 * 3.0]];
        let target = [5.4, 6.3];
        let truth = closest_point(good, target, 6).unwrap();
        assert_eq!(babai_round(good, target).unwrap().1, truth);
        assert_ne!(babai_round(bad, target).unwrap().1, truth);
    }

    #[test]
    fn the_ring_and_the_mini_kem_work() {
        // x^(n-1) · x = x^n = −1.
        let mut x_last = vec![0; 8];
        x_last[7] = 1;
        let mut x = vec![0; 8];
        x[1] = 1;
        let mut minus_one = vec![0; 8];
        minus_one[0] = KYBER_Q - 1;
        assert_eq!(poly_mul(&x_last, &x), minus_one);

        let mut f = dice_fn();
        let mut dice = Dice(&mut f);
        for round in 0..50u32 {
            let key = toy_keygen(8, &mut dice);
            let message: Vec<u8> = (0..8).map(|i| ((round >> (i % 5)) & 1) as u8 ^ (i as u8 & 1)).collect();
            let ct = toy_encaps(&key.a, &key.t, &message, &mut dice);
            let (bits, _, noise) = toy_decaps(&key.s, &ct.u, &ct.v);
            assert_eq!(bits, message);
            assert!(noise.iter().all(|x| x.abs() < KYBER_Q / 8), "the noise must stay far from the q/4 threshold");
        }
    }
}
