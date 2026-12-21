//! `CampsBackend`: **Clifford-Augmented MPS**.
//!
//! ## La idea
//! Los Cliffords generan muchísimo entrelazamiento (un GHZ, un código de
//! corrección de errores) que un MPS paga con χ, aunque sean clásicamente
//! triviales de simular. CAMPS separa las dos cosas y escribe el estado como
//!
//! ```text
//!   |ψ> = C · |φ>        C: unitaria de Clifford (un tableau, O(n²) bits)
//!                        |φ>: MPS (sólo carga la parte "no-Clifford")
//! ```
//!
//! * **Compuerta de Clifford `G`**: `G·C|φ> = (G·C)|φ>` → sólo se actualiza el
//!   tableau. El MPS ni se entera: costo `O(n)`, χ intacto.
//! * **Compuerta no-Clifford `U`**: se escribe `U = Σ c_P · P` (suma de Paulis
//!   sobre sus 1–2 qubits) y se la "tira" a través de `C`:
//!   `U·C|φ> = C·(C†UC)|φ> = C · Σ c_P (C†PC) |φ>`. Como `C` es Clifford, cada
//!   `C†PC` es **otra cadena de Pauli**, y una suma de K cadenas es un MPO de
//!   enlace K que el MPS absorbe y recomprime.
//! * **Medir `Z_q`**: equivale a medir la cadena `C†Z_qC` sobre `|φ>`.
//!
//! El marco `C` se guarda en representación de Heisenberg: para cada qubit, las
//! cadenas `C†X_qC` y `C†Z_qC`. Un circuito 100 % Clifford deja `|φ> = |0…0>`
//! (χ = 1) sin importar cuánto entrelazamiento tenga `|ψ>`.
//!
//! *Alcance:* esta implementación **absorbe** los Cliffords del circuito; no
//! busca además Cliffords desentrelazadores óptimos tras cada compuerta `T`
//! (la optimización variacional de los trabajos originales de CAMPS).

use crate::mps::MpsSvdBackend;
use crate::pauli::*;
use crate::rng::Rng64;
use crate::telemetry::{BasisEntry, QubitTelemetry, Snapshot};
use crate::{BackendKind, EngineError, StateBackend};
use qr2_lang::math::*;
use qr2_lang::OpKind;

/// Hasta cuántos qubits se guarda la lista de Cliffords para poder
/// reconstruir amplitudes exactas (top-K con fase y tests).
const DENSE_MAX: usize = 16;

pub struct CampsBackend {
    n: usize,
    mps: MpsSvdBackend,
    /// `C† X_q C` y `C† Z_q C` para cada qubit.
    img_x: Vec<PauliString>,
    img_z: Vec<PauliString>,
    /// Cliffords absorbidos, en orden (sólo si `n <= DENSE_MAX`).
    log: Vec<CliffGate>,
    /// Estadística pedagógica: compuertas que no tocaron el MPS.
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

    /// `C ← G·C`. La imagen de `P` pasa a ser `C†(G†PG)C`: como `G†PG` es un
    /// producto de Paulis sobre los qubits de `G`, alcanza con multiplicar filas.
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

    /// Junta términos con la misma cadena y descarta los nulos antes de ir al MPS.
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

    /// `<ψ| σ |ψ>` para `σ ∈ {X, Y, Z}` del qubit `q`.
    fn expect(&self, q: usize, x: bool, z: bool) -> f64 {
        let mut p = self.image(q, x, z);
        if x && z {
            p.phase = (p.phase + 1) & 3; // Y = i·X·Z
        }
        self.mps.pauli_expectation(&p).re
    }

    /// Proyecta `|φ>` con `(I ± C†Z_qC)/2` y renormaliza.
    fn project(mps: &mut MpsSvdBackend, zq: &PauliString, outcome: u8) {
        let sign = if outcome == 0 { 0.5 } else { -0.5 };
        let c = zq.phase_c64().scale(sign);
        let id = PauliString { x: vec![0; zq.x.len()], z: vec![0; zq.z.len()], phase: 0 };
        mps.apply_pauli_sum(&[(C64::new(0.5, 0.0), id), (c, PauliString { phase: 0, ..zq.clone() })]);
    }

    /// Statevector exacto `C|φ>` (sólo `n <= DENSE_MAX`).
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

    /// Mide todos los qubits sobre una copia del MPS: una muestra y su probabilidad.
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
            // Si el resultado ya era seguro, proyectar no cambia nada.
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
                _ => return Err(EngineError("CAMPS: compuerta de más de 2 qubits (compilar con `arity2`)".into())),
            },
            OpKind::Gate2 { a, b, m } => self.apply_2q(m, *a as usize, *b as usize),
            OpKind::ModMul { .. } => return Err(EngineError("CAMPS no puede ejecutar `mod_mul` como oráculo".into())),
            _ => return Err(EngineError("operación no soportada por el backend CAMPS".into())),
        }
        self.non_clifford += 1;
        Ok(())
    }
    fn prob_one(&mut self, q: usize) -> f64 {
        ((1.0 - self.mps.pauli_expectation(&self.img_z[q]).re) / 2.0).clamp(0.0, 1.0)
    }
    fn collapse(&mut self, q: usize, outcome: u8) {
        Self::project(&mut self.mps, &self.img_z[q], outcome);
        // El proyector puede bajar el χ lejos del tramo tocado: barrido completo.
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
        // Los enlaces que se muestran son los de |φ>: lo que el MPS realmente paga.
        let (bonds, spectrum, spectrum_bond) = self.mps.bond_report();
        Snapshot { qubits, top, bonds, spectrum, spectrum_bond, fidelity: self.mps.fidelity() as f32, norm_sqr: self.mps.norm_sqr() as f32 }
    }
    fn norm_sqr(&mut self) -> f64 {
        self.mps.norm_sqr()
    }
    /// Exacta para `n <= 16`; para más qubits sólo el módulo.
    fn amplitude(&mut self, basis: u64) -> C64 {
        if self.n <= DENSE_MAX {
            return self.dense()[basis as usize];
        }
        C64::new(self.sample(&mut Rng64::new(1), Some(basis)).1.sqrt(), 0.0)
    }
    fn memory_bytes(&self) -> usize {
        self.mps.memory_bytes() + 2 * self.n * self.n.div_ceil(64) * 16
    }
}
