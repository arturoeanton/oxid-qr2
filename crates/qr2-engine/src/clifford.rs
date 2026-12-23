//! `CliffordTableauBackend`: stabilizer simulator (Gottesman–Knill).
//!
//! ## The idea
//! A *stabilizer* state of `n` qubits is determined by `n` Pauli operators
//! that leave it fixed (`S_i|ψ> = |ψ>`). `|00…0>` is the state stabilized by
//! `Z_0, …, Z_{n-1}`. A Clifford gate `U` maps each stabilizer to another
//! Pauli (`S → U S U†`), so instead of `2^n` amplitudes it is enough to update
//! a **table of bits**.
//!
//! ## The tableau (Aaronson–Gottesman, 2004)
//! `2n` rows × `2n + 1` bits: `n` *destabilizers* and `n` stabilizers. Each row
//! has the `x`, `z` bits of one Pauli per qubit and a sign bit `r`. Memory is
//! `O(n²)` bits: 500 qubits fit in ~130 KB, where a statevector would need
//! `2^500` amplitudes.
//!
//! The table is stored **by columns**: the bits of one qubit in all the rows are
//! together. A gate changes one or two columns, the same way in every row, so 64
//! rows are updated at once: `2n / 64` steps. A measurement multiplies many rows
//! by the same one, and that too is done for 64 of them at a time.
//!
//! The price: only `H`, `S`, `CNOT` and whatever is built from them (`X`, `Y`,
//! `Z`, `CZ`, `SWAP`…). A single `T` takes the state out of the stabilizer
//! set; that is what the CAMPS mode ([`crate::camps`]) is for.

use crate::pauli::{clifford_gates, CliffGate};
use crate::rng::Rng64;
use crate::telemetry::{BasisEntry, QubitTelemetry, Snapshot};
use crate::{BackendKind, EngineError, StateBackend};
use qr2_lang::math::C64;
use qr2_lang::OpKind;

#[derive(Clone)]
pub struct CliffordTableauBackend {
    n: usize,
    /// 64-bit words for `n` rows.
    w: usize,
    /// For each qubit, its bits in every row: `w` words of destabilizers and `w` of stabilizers.
    x: Vec<u64>,
    z: Vec<u64>,
    /// The sign of every row, in the same order.
    r: Vec<u64>,
}

impl CliffordTableauBackend {
    pub fn new(n: usize) -> Result<Self, EngineError> {
        if n == 0 || n > 4096 {
            return Err(EngineError(format!("Clifford: invalid number of qubits ({n})")));
        }
        let w = n.div_ceil(64);
        let mut t = CliffordTableauBackend { n, w, x: vec![0; 2 * n * w], z: vec![0; 2 * n * w], r: vec![0; 2 * w] };
        t.reset();
        Ok(t)
    }

    /// Where the words of qubit `q` start.
    fn column(&self, q: usize) -> usize {
        q * 2 * self.w
    }

    pub fn apply_clifford(&mut self, g: CliffGate) {
        let len = 2 * self.w;
        match g {
            CliffGate::H(a) => {
                let a = self.column(a as usize);
                let (x, z) = (&mut self.x[a..a + len], &mut self.z[a..a + len]);
                for ((x, z), r) in x.iter_mut().zip(z).zip(&mut self.r) {
                    *r ^= *x & *z;
                    std::mem::swap(x, z);
                }
            }
            CliffGate::S(a) => {
                let a = self.column(a as usize);
                for ((x, z), r) in self.x[a..a + len].iter().zip(&mut self.z[a..a + len]).zip(&mut self.r) {
                    *r ^= x & *z;
                    *z ^= x;
                }
            }
            CliffGate::Cx(a, b) => {
                let (a, b) = (self.column(a as usize), self.column(b as usize));
                for k in 0..len {
                    let (xa, zb) = (self.x[a + k], self.z[b + k]);
                    self.r[k] ^= xa & zb & !(self.x[b + k] ^ self.z[a + k]);
                    self.x[b + k] ^= xa;
                    self.z[a + k] ^= zb;
                }
            }
        }
    }

    /// Multiplies by row `p` (a stabilizer) every row in `rows`, 64 at a time and
    /// with the correct sign. Each qubit contributes a power of `i` to each
    /// product: they are added modulo 4 in two bits per row, `low` and `high`.
    fn multiply_rows(&mut self, rows: &[u64], p: usize) {
        let (at, bit) = (self.w + p / 64, p % 64);
        let (mut low, mut high) = (vec![0u64; rows.len()], vec![0u64; rows.len()]);
        for q in 0..self.n {
            let c = self.column(q);
            let (x1, z1) = (self.x[c + at] >> bit & 1 == 1, self.z[c + at] >> bit & 1 == 1);
            if !x1 && !z1 {
                continue;
            }
            let (xs, zs) = (&mut self.x[c..c + rows.len()], &mut self.z[c..c + rows.len()]);
            for ((((x, z), m), low), high) in xs.iter_mut().zip(zs).zip(rows).zip(&mut low).zip(&mut high) {
                let (x2, z2) = (*x, *z);
                let (plus, minus) = match (x1, z1) {
                    (true, true) => (z2 & !x2, x2 & !z2),
                    (true, false) => (z2 & x2, z2 & !x2),
                    _ => (x2 & !z2, x2 & z2),
                };
                *high ^= *low & plus;
                *low ^= plus;
                *high ^= !*low & minus;
                *low ^= minus;
                *x ^= if x1 { *m } else { 0 };
                *z ^= if z1 { *m } else { 0 };
            }
        }
        let sign = if self.r[at] >> bit & 1 == 1 { !0 } else { 0 };
        for (((r, m), low), high) in self.r.iter_mut().zip(rows).zip(low).zip(high) {
            *r = *r & !m | m & !low & (high ^ *r ^ sign);
        }
    }

    /// Expectation value (−1, 0 or +1) of the Hermitian Pauli `X^x Z^z` on `q`
    /// (`x = z = 1` means `Y`).
    fn expect(&self, q: usize, x: bool, z: bool) -> i32 {
        let (w, c) = (self.w, self.column(q));
        // The rows that anticommute with it.
        let anti = |k: usize| (if x { self.z[c + k] } else { 0 }) ^ (if z { self.x[c + k] } else { 0 });
        // If one of them is a stabilizer, the expectation value is 0.
        if (w..2 * w).any(|k| anti(k) != 0) {
            return 0;
        }
        // Otherwise ±P is in the group: it is the product of the stabilizers
        // whose partner destabilizer anticommutes with P. Written as
        // `i^(number of Y) · X^x Z^z`, moving each X to the left past the Z of the
        // rows before it changes the sign.
        let rows: Vec<(usize, u64)> = (0..w).map(|k| (w + k, anti(k))).filter(|(_, m)| *m != 0).collect();
        let (mut ys, mut signs) = (0u32, 0u32);
        for (k, m) in &rows {
            signs ^= (self.r[*k] & m).count_ones();
        }
        for q in 0..self.n {
            let c = self.column(q);
            // Is the number of Z in the previous words odd? (all ones, or zero)
            let mut before = 0u64;
            for &(k, m) in &rows {
                let (x, z) = (self.x[c + k] & m, self.z[c + k] & m);
                ys += (x & z).count_ones();
                // Bit `i`: the parity of the bits of `z` up to `i`.
                let mut upto = z;
                for shift in [1, 2, 4, 8, 16, 32] {
                    upto ^= upto << shift;
                }
                signs ^= (x & (upto << 1 ^ before)).count_ones();
                before ^= 0u64.wrapping_sub(upto >> 63);
            }
        }
        // The Y of the result is not a sign.
        let power = (ys + 4 - u32::from(x && z) + 2 * (signs & 1)) & 3;
        1 - power as i32
    }

    /// Measures all the qubits on a copy: one sample and its probability `2^-k`.
    fn sample(&self, rng: &mut Rng64) -> (u64, f64) {
        let mut t = self.clone();
        let (mut index, mut prob) = (0u64, 1.0f64);
        for q in 0..self.n {
            let p1 = t.prob_one(q);
            let bit = if p1 == 0.5 {
                prob *= 0.5;
                t.collapse(q, (rng.next_u64() & 1) as u8);
                t.prob_one(q) > 0.5
            } else {
                p1 > 0.5
            };
            if q < 64 {
                index |= (bit as u64) << q;
            }
        }
        (index, prob)
    }
}

impl StateBackend for CliffordTableauBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Clifford
    }
    fn num_qubits(&self) -> usize {
        self.n
    }
    fn reset(&mut self) {
        self.x.fill(0);
        self.z.fill(0);
        self.r.fill(0);
        for i in 0..self.n {
            let c = self.column(i) + i / 64;
            self.x[c] |= 1 << (i % 64); // destabilizer i = X_i
            self.z[c + self.w] |= 1 << (i % 64); // stabilizer i = Z_i
        }
    }
    fn apply_batch(&mut self, ops: &[&OpKind]) -> Result<(), EngineError> {
        // All or nothing: after an error the state must be the one before the batch.
        match ops.iter().find(|op| clifford_gates(op).is_none()) {
            Some(bad) => self.apply(bad),
            None => ops.iter().try_for_each(|op| self.apply(op)),
        }
    }
    fn apply(&mut self, op: &OpKind) -> Result<(), EngineError> {
        let gates = clifford_gates(op).ok_or_else(|| {
            EngineError(
                "the Clifford backend only runs Clifford gates (h, s, sdg, x, y, z, cnot, cz, swap…). \
                 For t, rotations or arbitrary phases use `MPS / CAMPS` with `Absorb Cliffords`."
                    .into(),
            )
        })?;
        gates.into_iter().for_each(|g| self.apply_clifford(g));
        Ok(())
    }
    fn prob_one(&mut self, q: usize) -> f64 {
        // Z_q has expectation value ±1 (deterministic outcome) or 0 (fair coin).
        (1.0 - self.expect(q, false, true) as f64) / 2.0
    }
    fn collapse(&mut self, q: usize, outcome: u8) {
        let (w, c) = (self.w, self.column(q));
        // A stabilizer that anticommutes with Z_q (has X on q) ⇒ random outcome.
        let mut rows = self.x[c..c + 2 * w].to_vec();
        let Some(k) = (0..w).find(|k| rows[w + k] != 0) else { return };
        let bit = 1u64 << rows[w + k].trailing_zeros();
        rows[w + k] &= !bit;
        self.multiply_rows(&rows, k * 64 + bit.trailing_zeros() as usize);
        // The old stabilizer becomes a destabilizer and ±Z_q comes in.
        let retire = |words: &mut [u64]| {
            words[k] = words[k] & !bit | words[w + k] & bit;
            words[w + k] &= !bit;
        };
        self.x.chunks_exact_mut(2 * w).chain(self.z.chunks_exact_mut(2 * w)).chain([&mut self.r[..]]).for_each(retire);
        self.z[c + w + k] |= bit;
        self.r[w + k] |= if outcome == 1 { bit } else { 0 };
    }
    fn snapshot(&mut self, top_k: usize) -> Snapshot {
        // Exact Bloch vector of each qubit: <X>, <Y>, <Z> ∈ {−1, 0, +1}.
        let qubits = (0..self.n)
            .map(|q| {
                let (ex, ey, ez) = (self.expect(q, true, false), self.expect(q, true, true), self.expect(q, false, true));
                QubitTelemetry::from_rho((1 + ez) as f64 / 2.0, (1 - ez) as f64 / 2.0, ex as f64 / 2.0, ey as f64 / 2.0)
            })
            .collect();
        // The support is an affine subspace with equal probabilities: a few states are sampled.
        let samples = if top_k == 0 { 0 } else if self.n > 128 { 4 } else { top_k.min(32) };
        let mut rng = Rng64::new(0xC11F_F0AD);
        let mut top: Vec<BasisEntry> = Vec::new();
        for _ in 0..samples {
            let (index, prob) = self.sample(&mut rng);
            if !top.iter().any(|t| t.index == index) {
                top.push(BasisEntry { index, prob: prob as f32, phase: 0.0 });
            }
        }
        top.sort_by_key(|t| t.index);
        Snapshot { qubits, top, fidelity: 1.0, norm_sqr: 1.0, ..Default::default() }
    }
    fn norm_sqr(&mut self) -> f64 {
        1.0
    }
    /// Only the **modulus**: the tableau does not track the relative phase of each amplitude.
    fn amplitude(&mut self, basis: u64) -> C64 {
        let mut t = self.clone();
        let mut prob = 1.0f64;
        for q in 0..self.n {
            let bit = q < 64 && (basis >> q) & 1 == 1;
            let p = if bit { t.prob_one(q) } else { 1.0 - t.prob_one(q) };
            if p == 0.0 {
                return C64::ZERO;
            }
            prob *= p;
            t.collapse(q, bit as u8);
        }
        C64::new(prob.sqrt(), 0.0)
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
        (self.x.len() + self.z.len() + self.r.len()) * 8
    }
}
