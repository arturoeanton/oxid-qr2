//! Álgebra de Pauli y reconocimiento de compuertas de Clifford.
//!
//! ## Cadenas de Pauli
//! Una [`PauliString`] representa `i^fase · Π_q X_q^{x_q} Z_q^{z_q}` con dos
//! bits por qubit (empaquetados en `u64`) y una fase módulo 4. Multiplicar dos
//! cadenas es un XOR de bits más una cuenta de signos:
//! `(X^a Z^b)(X^c Z^d) = (−1)^{b·c} X^{a⊕c} Z^{b⊕d}`.
//!
//! ## Grupo de Clifford
//! Las compuertas de Clifford (generadas por `H`, `S` y `CNOT`) son las que
//! mandan Paulis a Paulis por conjugación. Por eso se pueden simular siguiendo
//! *operadores* en vez de amplitudes (teorema de Gottesman–Knill), y cualquier
//! otra compuerta se puede escribir como combinación lineal de unas pocas
//! cadenas de Pauli.

use qr2_lang::math::*;
use qr2_lang::OpKind;
use std::sync::OnceLock;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PauliString {
    pub x: Vec<u64>,
    pub z: Vec<u64>,
    /// Exponente de `i` (0..4).
    pub phase: u8,
}

impl PauliString {
    pub fn identity(n: usize) -> Self {
        let w = n.div_ceil(64);
        PauliString { x: vec![0; w], z: vec![0; w], phase: 0 }
    }
    pub fn single(n: usize, q: usize, x: bool, z: bool) -> Self {
        let mut p = Self::identity(n);
        p.x[q / 64] |= (x as u64) << (q % 64);
        p.z[q / 64] |= (z as u64) << (q % 64);
        p
    }
    /// `(x, z)` del qubit `q`.
    #[inline]
    pub fn get(&self, q: usize) -> (bool, bool) {
        ((self.x[q / 64] >> (q % 64)) & 1 == 1, (self.z[q / 64] >> (q % 64)) & 1 == 1)
    }
    /// `self ← self · other` (producto de operadores, en ese orden).
    pub fn mul_assign(&mut self, other: &PauliString) {
        let mut sign = 0u32;
        for i in 0..self.x.len() {
            sign += (self.z[i] & other.x[i]).count_ones();
            self.x[i] ^= other.x[i];
            self.z[i] ^= other.z[i];
        }
        self.phase = (self.phase + other.phase + 2 * (sign as u8 & 1)) & 3;
    }
    /// Primer y último qubit donde la cadena no es la identidad.
    pub fn span(&self) -> Option<(usize, usize)> {
        let word = |i: usize| self.x[i] | self.z[i];
        let first = (0..self.x.len()).find(|&i| word(i) != 0)?;
        let last = (0..self.x.len()).rev().find(|&i| word(i) != 0)?;
        Some((first * 64 + word(first).trailing_zeros() as usize, last * 64 + 63 - word(last).leading_zeros() as usize))
    }
    /// Fase `i^phase` como complejo.
    pub fn phase_c64(&self) -> C64 {
        [C64::ONE, C64::I, C64::new(-1.0, 0.0), C64::new(0.0, -1.0)][self.phase as usize]
    }
}

/// Matriz 2×2 del operador literal `X^x Z^z`.
pub fn literal_matrix(x: bool, z: bool) -> Mat2 {
    let (o, l, m) = (C64::ZERO, C64::ONE, C64::new(-1.0, 0.0));
    match (x, z) {
        (false, false) => [[l, o], [o, l]],
        (true, false) => [[o, l], [l, o]],
        (false, true) => [[l, o], [o, m]],
        (true, true) => [[o, m], [l, o]],
    }
}

/// Generadores del grupo de Clifford que saben aplicar los backends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CliffGate {
    H(u32),
    S(u32),
    Cx(u32, u32),
}

/// ¿`a = e^{iφ}·b`? Devuelve la fase.
fn equal_up_to_phase(a: &Mat2, b: &Mat2) -> Option<C64> {
    let (mut best, mut at) = (0.0, (0, 0));
    for i in 0..2 {
        for j in 0..2 {
            if b[i][j].abs() > best {
                (best, at) = (b[i][j].abs(), (i, j));
            }
        }
    }
    let ph = a[at.0][at.1] * b[at.0][at.1].inv();
    if (ph.abs() - 1.0).abs() > 1e-9 {
        return None;
    }
    (0..2).all(|i| (0..2).all(|j| (a[i][j] - ph * b[i][j]).abs() < 1e-9)).then_some(ph)
}

/// Los 24 Cliffords de 1 qubit como palabras en `{H, S}` (`true` = H), en
/// orden de aplicación. Se generan una vez por búsqueda en anchura.
fn clifford_table() -> &'static Vec<(Mat2, Vec<bool>)> {
    static TABLE: OnceLock<Vec<(Mat2, Vec<bool>)>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table: Vec<(Mat2, Vec<bool>)> = vec![(mat2_identity(), vec![])];
        let mut i = 0;
        while i < table.len() {
            for is_h in [true, false] {
                let g = if is_h { gate_h() } else { gate_phase(std::f64::consts::FRAC_PI_2) };
                let m = mat2_mul(&g, &table[i].0);
                if !table.iter().any(|(t, _)| equal_up_to_phase(&m, t).is_some()) {
                    let mut word = table[i].1.clone();
                    word.push(is_h);
                    table.push((m, word));
                }
            }
            i += 1;
        }
        debug_assert_eq!(table.len(), 24);
        table
    })
}

/// Si `op` es de Clifford, su descomposición en `H`, `S`, `CNOT` (en orden de
/// aplicación, salvo fase global). `None` si no lo es o no se reconoce.
pub fn clifford_gates(op: &OpKind) -> Option<Vec<CliffGate>> {
    match op {
        OpKind::Gate { m, target, controls, .. } if controls.is_empty() => {
            let (_, word) = clifford_table().iter().find(|(t, _)| equal_up_to_phase(m, t).is_some())?;
            Some(word.iter().map(|&h| if h { CliffGate::H(*target) } else { CliffGate::S(*target) }).collect())
        }
        OpKind::Gate { m, target, controls, .. } if controls.len() == 1 => {
            // ctrl(e^{iφ}·P) = S^k(control) · ctrl(P) cuando e^{iφ} = i^k: el
            // "kickback" de la fase global del blanco cae sobre el control.
            let (c, t) = (controls[0], *target);
            let paulis: [(Mat2, Vec<CliffGate>); 4] = [
                (mat2_identity(), vec![]),
                (gate_x(), vec![CliffGate::Cx(c, t)]),
                (gate_z(), vec![CliffGate::H(t), CliffGate::Cx(c, t), CliffGate::H(t)]),
                (gate_y(), vec![CliffGate::S(t), CliffGate::S(t), CliffGate::S(t), CliffGate::Cx(c, t), CliffGate::S(t)]),
            ];
            for (p, mut gates) in paulis {
                if let Some(ph) = equal_up_to_phase(m, &p) {
                    let k = (0..4).find(|&k| (ph - [C64::ONE, C64::I, C64::new(-1.0, 0.0), C64::new(0.0, -1.0)][k]).abs() < 1e-9)?;
                    gates.extend(std::iter::repeat_n(CliffGate::S(c), k));
                    return Some(gates);
                }
            }
            None
        }
        OpKind::Swap { a, b, controls } if controls.is_empty() => Some(vec![CliffGate::Cx(*a, *b), CliffGate::Cx(*b, *a), CliffGate::Cx(*a, *b)]),
        _ => None,
    }
}

/// Si `op` es un Pauli de 1 qubit sin controles (`I`, `X`, `Y` o `Z`, salvo
/// fase global): su qubit y sus bits `(x, z)`.
pub fn single_pauli(op: &OpKind) -> Option<(u32, bool, bool)> {
    let OpKind::Gate { m, target, controls, .. } = op else { return None };
    if !controls.is_empty() {
        return None;
    }
    [(mat2_identity(), false, false), (gate_x(), true, false), (gate_y(), true, true), (gate_z(), false, true)]
        .into_iter()
        .find(|(p, _, _)| equal_up_to_phase(m, p).is_some())
        .map(|(_, x, z)| (*target, x, z))
}

/// Coeficientes de `M = Σ c_{xz} · X^x Z^z`, índice `x + 2z`.
/// Los operadores literales son ortogonales bajo la traza: `c = tr(L†M)/2`.
pub fn pauli_coeffs_1q(m: &Mat2) -> [C64; 4] {
    let mut out = [C64::ZERO; 4];
    for (idx, c) in out.iter_mut().enumerate() {
        let l = literal_matrix(idx & 1 == 1, idx & 2 == 2);
        for (i, row) in m.iter().enumerate() {
            for (j, v) in row.iter().enumerate() {
                *c = *c + l[i][j].conj() * *v;
            }
        }
        *c = c.scale(0.5);
    }
    out
}

/// Ídem para 2 qubits: `M = Σ c · (L_a ⊗ L_b)`, índice `ia + 4·ib` con
/// `ia = x_a + 2 z_a`. La matriz usa la convención `fila = bit_a + 2·bit_b`.
pub fn pauli_coeffs_2q(m: &Mat4) -> [C64; 16] {
    let mut out = [C64::ZERO; 16];
    for (idx, c) in out.iter_mut().enumerate() {
        let la = literal_matrix(idx & 1 == 1, idx & 2 == 2);
        let lb = literal_matrix(idx & 4 == 4, idx & 8 == 8);
        for r in 0..4 {
            for col in 0..4 {
                *c = *c + (la[r & 1][col & 1] * lb[r >> 1][col >> 1]).conj() * m[r][col];
            }
        }
        *c = c.scale(0.25);
    }
    out
}
