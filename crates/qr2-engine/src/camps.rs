//! `CampsBackend`: **Clifford-Augmented MPS**.
//!
//! ## The idea
//! Cliffords generate a great deal of entanglement (a GHZ state, an
//! error-correcting code) that an MPS pays for in χ, even though they are
//! classically trivial to simulate. CAMPS separates the two and writes the
//! state as
//!
//! ```text
//!   |ψ> = C · |φ>        C: Clifford unitary (a tableau, O(n²) bits)
//!                        |φ>: MPS (carries only the "non-Clifford" part)
//! ```
//!
//! * **Clifford gate `G`**: `G·C|φ> = (G·C)|φ>` → only the tableau is
//!   updated. The MPS never notices: cost `O(n)`, χ untouched.
//! * **Non-Clifford gate `U`**: write `U = Σ c_P · P` (a sum of Paulis on its
//!   1–2 qubits) and pull it through `C`:
//!   `U·C|φ> = C·(C†UC)|φ> = C · Σ c_P (C†PC) |φ>`. Since `C` is Clifford, each
//!   `C†PC` is **another Pauli string**, and a sum of K strings is an MPO of
//!   bond K that the MPS absorbs and recompresses.
//! * **Measuring `Z_q`**: equivalent to measuring the string `C†Z_qC` on `|φ>`.
//!
//! The frame `C` is stored in the Heisenberg representation: for each qubit,
//! the strings `C†X_qC` and `C†Z_qC`. A 100% Clifford circuit leaves
//! `|φ> = |0…0>` (χ = 1) no matter how much entanglement `|ψ>` has.
//!
//! *Scope:* this implementation **absorbs** the circuit's Cliffords; it does
//! not also search for optimal disentangling Cliffords after each `T` gate
//! (the variational optimization of the original CAMPS papers).

use crate::mps::MpsSvdBackend;
use crate::pauli::*;
use crate::rng::Rng64;
use crate::telemetry::{BasisEntry, QubitTelemetry, Snapshot};
use crate::{BackendKind, EngineError, StateBackend};
use qr2_lang::math::*;
use qr2_lang::OpKind;

/// Up to how many qubits the list of Cliffords is kept, so that exact
/// amplitudes can be reconstructed (top-K with phase, and tests).
const DENSE_MAX: usize = 16;

#[derive(Clone)]
pub struct CampsBackend {
    n: usize,
    mps: MpsSvdBackend,
    /// `C† X_q C` and `C† Z_q C` for each qubit.
    img_x: Vec<PauliString>,
    img_z: Vec<PauliString>,
    /// Absorbed Cliffords, in order (only if `n <= DENSE_MAX`).
    log: Vec<CliffGate>,
    /// Teaching statistic: gates that did not touch the MPS.
    pub absorbed: u64,
    pub non_clifford: u64,
}

impl CampsBackend {
    pub fn new(n: usize, chi_max: usize, svd_cutoff: f64) -> Result<Self, EngineError> {
        let mps = MpsSvdBackend::new(n, chi_max, svd_cutoff)?;
        let mut b = CampsBackend { n, mps, img_x: vec![], img_z: vec![], log: vec![], absorbed: 0, non_clifford: 0 };
        b.reset_frame();
        Ok(b)
    }

    fn reset_frame(&mut self) {
        self.img_x = (0..self.n).map(|q| PauliString::single(self.n, q, true, false)).collect();
        self.img_z = (0..self.n).map(|q| PauliString::single(self.n, q, false, true)).collect();
        self.log.clear();
        (self.absorbed, self.non_clifford) = (0, 0);
    }

    /// `C ← G·C`. The image of `P` becomes `C†(G†PG)C`: since `G†PG` is a
    /// product of Paulis on the qubits of `G`, multiplying rows is enough.
    fn absorb(&mut self, g: CliffGate) {
        match g {
            // H†XH = Z, H†ZH = X
            CliffGate::H(q) => std::mem::swap(&mut self.img_x[q as usize], &mut self.img_z[q as usize]),
            // S†XS = −Y = −i·X·Z ; S†ZS = Z
            CliffGate::S(q) => {
                let z = self.img_z[q as usize].clone();
                let x = &mut self.img_x[q as usize];
                x.mul_assign(&z);
                x.phase = (x.phase + 3) & 3;
            }
            // CX†·X_c·CX = X_c X_t ; CX†·Z_t·CX = Z_c Z_t
            CliffGate::Cx(c, t) => {
                let xt = self.img_x[t as usize].clone();
                self.img_x[c as usize].mul_assign(&xt);
                let zc = self.img_z[c as usize].clone();
                self.img_z[t as usize].mul_assign(&zc);
            }
        }
        if self.n <= DENSE_MAX {
            self.log.push(g);
        }
    }

    /// `C† (X_q^x Z_q^z) C`.
    fn image(&self, q: usize, x: bool, z: bool) -> PauliString {
        let mut p = PauliString::identity(self.n);
        if x {
            p.mul_assign(&self.img_x[q]);
        }
        if z {
            p.mul_assign(&self.img_z[q]);
        }
        p
    }

    /// Merges terms with the same string and drops the zero ones before going to the MPS.
    fn apply_terms(&mut self, raw: Vec<(C64, PauliString)>) {
        let mut terms: Vec<(C64, PauliString)> = Vec::new();
        for (c, p) in raw {
            let c = c * p.phase_c64();
            let p = PauliString { phase: 0, ..p };
            match terms.iter_mut().find(|(_, q)| *q == p) {
                Some((acc, _)) => *acc = *acc + c,
                None => terms.push((c, p)),
            }
        }
        terms.retain(|(c, _)| c.abs() > 1e-14);
        self.mps.apply_pauli_sum(&terms);
    }

    fn apply_1q(&mut self, m: &Mat2, q: usize) {
        let c = pauli_coeffs_1q(m);
        let terms = (0..4).map(|i| (c[i], self.image(q, i & 1 == 1, i & 2 == 2))).collect();
        self.apply_terms(terms);
    }

    fn apply_2q(&mut self, m: &Mat4, a: usize, b: usize) {
        let c = pauli_coeffs_2q(m);
        let terms = (0..16)
            .filter(|&i| c[i].abs() > 1e-14)
            .map(|i| {
                let mut p = self.image(a, i & 1 == 1, i & 2 == 2);
                p.mul_assign(&self.image(b, i & 4 == 4, i & 8 == 8));
                (c[i], p)
            })
            .collect();
        self.apply_terms(terms);
    }

    /// `<ψ| σ |ψ>` for `σ ∈ {X, Y, Z}` on qubit `q`.
    fn expect(&self, q: usize, x: bool, z: bool) -> f64 {
        let mut p = self.image(q, x, z);
        if x && z {
            p.phase = (p.phase + 1) & 3; // Y = i·X·Z
        }
        self.mps.pauli_expectation(&p).re
    }

    /// Projects `|φ>` with `(I ± C†Z_qC)/2` and renormalizes.
    fn project(mps: &mut MpsSvdBackend, zq: &PauliString, outcome: u8) {
        let sign = if outcome == 0 { 0.5 } else { -0.5 };
        let c = zq.phase_c64().scale(sign);
        let id = PauliString { x: vec![0; zq.x.len()], z: vec![0; zq.z.len()], phase: 0 };
        mps.apply_pauli_sum(&[(C64::new(0.5, 0.0), id), (c, PauliString { phase: 0, ..zq.clone() })]);
    }

    /// Exact statevector `C|φ>` (only for `n <= DENSE_MAX`).
    fn dense(&self) -> Vec<C64> {
        let mut psi = self.mps.to_statevector();
        let h = std::f64::consts::FRAC_1_SQRT_2;
        for g in &self.log {
            match *g {
                CliffGate::H(q) => {
                    for i in (0..psi.len()).filter(|i| i >> q & 1 == 0) {
                        let (a, b) = (psi[i], psi[i | 1 << q]);
                        (psi[i], psi[i | 1 << q]) = ((a + b).scale(h), (a - b).scale(h));
                    }
                }
                CliffGate::S(q) => (0..psi.len()).filter(|i| i >> q & 1 == 1).for_each(|i| psi[i] = psi[i] * C64::I),
                CliffGate::Cx(c, t) => {
                    for i in (0..psi.len()).filter(|i| i >> c & 1 == 1 && i >> t & 1 == 0) {
                        psi.swap(i, i | 1 << t);
                    }
                }
            }
        }
        psi
    }

    /// Measures all the qubits on a copy of the MPS: one sample and its probability.
    fn sample(&self, rng: &mut Rng64, fixed: Option<u64>) -> (u64, f64) {
        let mut mps = self.mps.clone();
        let (mut index, mut prob) = (0u64, 1.0f64);
        for q in 0..self.n {
            let p1 = ((1.0 - mps.pauli_expectation(&self.img_z[q]).re) / 2.0).clamp(0.0, 1.0);
            let bit = match fixed {
                Some(b) => q < 64 && (b >> q) & 1 == 1,
                None => rng.next_f64() < p1,
            };
            let p = if bit { p1 } else { 1.0 - p1 };
            prob *= p;
            if p < 1e-14 {
                return (index, 0.0);
            }
            if q < 64 {
                index |= (bit as u64) << q;
            }
            // If the outcome was already certain, projecting changes nothing.
            if p < 1.0 - 1e-12 {
                Self::project(&mut mps, &self.img_z[q], bit as u8);
            }
        }
        (index, prob)
    }
}

impl StateBackend for CampsBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Camps
    }
    fn fidelity(&self) -> f64 {
        self.mps.fidelity()
    }
    fn num_qubits(&self) -> usize {
        self.n
    }
    fn reset(&mut self) {
        self.mps.reset();
        self.reset_frame();
    }
    fn apply(&mut self, op: &OpKind) -> Result<(), EngineError> {
        if let Some(gates) = clifford_gates(op) {
            gates.into_iter().for_each(|g| self.absorb(g));
            self.absorbed += 1;
            return Ok(());
        }
        match op {
            OpKind::Gate { m, target, controls, .. } => match controls.as_slice() {
                [] => self.apply_1q(m, *target as usize),
                [c] => self.apply_2q(&mat4_controlled(m, true), *c as usize, *target as usize),
                _ => return Err(EngineError("CAMPS: gate on more than 2 qubits (compile with `arity2`)".into())),
            },
            OpKind::Gate2 { a, b, m } => self.apply_2q(m, *a as usize, *b as usize),
            OpKind::ModMul { .. } => return Err(EngineError("CAMPS cannot run `mod_mul` as an oracle".into())),
            _ => return Err(EngineError("operation not supported by the CAMPS backend".into())),
        }
        self.non_clifford += 1;
        Ok(())
    }
    fn prob_one(&mut self, q: usize) -> f64 {
        ((1.0 - self.mps.pauli_expectation(&self.img_z[q]).re) / 2.0).clamp(0.0, 1.0)
    }
    fn collapse(&mut self, q: usize, outcome: u8) {
        Self::project(&mut self.mps, &self.img_z[q], outcome);
        // The projector can lower χ far from the stretch it touched: full sweep.
        self.mps.refresh();
    }
    fn snapshot(&mut self, top_k: usize) -> Snapshot {
        let qubits = (0..self.n)
            .map(|q| {
                let (ex, ey, ez) = (self.expect(q, true, false), self.expect(q, true, true), self.expect(q, false, true));
                QubitTelemetry::from_rho((1.0 + ez) / 2.0, (1.0 - ez) / 2.0, ex / 2.0, ey / 2.0)
            })
            .collect();
        let mut top: Vec<BasisEntry> = Vec::new();
        if top_k > 0 && self.n <= DENSE_MAX {
            top = self
                .dense()
                .iter()
                .enumerate()
                .filter(|(_, c)| c.norm_sqr() > 1e-9)
                .map(|(i, c)| BasisEntry { index: i as u64, prob: c.norm_sqr() as f32, phase: c.arg() as f32 })
                .collect();
            top.sort_by(|a, b| b.prob.total_cmp(&a.prob).then(a.index.cmp(&b.index)));
            top.truncate(top_k);
        } else if top_k > 0 {
            let mut rng = Rng64::new(0xCA3B5);
            for _ in 0..top_k.min(if self.n > 128 { 3 } else { 8 }) {
                let (index, prob) = self.sample(&mut rng, None);
                if !top.iter().any(|t| t.index == index) {
                    top.push(BasisEntry { index, prob: prob as f32, phase: 0.0 });
                }
            }
            top.sort_by(|a, b| b.prob.total_cmp(&a.prob).then(a.index.cmp(&b.index)));
        }
        // The bonds shown are those of |φ>: what the MPS actually pays for.
        let (bonds, spectrum, spectrum_bond) = self.mps.bond_report();
        Snapshot { qubits, top, bonds, spectrum, spectrum_bond, fidelity: self.mps.fidelity() as f32, norm_sqr: self.mps.norm_sqr() as f32 }
    }
    fn norm_sqr(&mut self) -> f64 {
        self.mps.norm_sqr()
    }
    /// Exact for `n <= 16`; for more qubits, only the modulus.
    fn amplitude(&mut self, basis: u64) -> C64 {
        if self.n <= DENSE_MAX {
            return self.dense()[basis as usize];
        }
        C64::new(self.sample(&mut Rng64::new(1), Some(basis)).1.sqrt(), 0.0)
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
        self.mps.memory_bytes() + 2 * self.n * self.n.div_ceil(64) * 16
    }
}
