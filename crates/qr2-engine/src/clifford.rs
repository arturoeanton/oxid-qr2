//! `CliffordTableauBackend`: simulador de estabilizadores (Gottesman–Knill).
//!
//! ## La idea
//! Un estado *estabilizador* de `n` qubits queda determinado por `n`
//! operadores de Pauli que lo dejan fijo (`S_i|ψ> = |ψ>`). `|00…0>` es el
//! estado estabilizado por `Z_0, …, Z_{n-1}`. Una compuerta de Clifford `U`
//! transforma cada estabilizador en otro Pauli (`S → U S U†`), así que en vez
//! de `2^n` amplitudes basta actualizar una **tabla de bits**.
//!
//! ## El tableau (Aaronson–Gottesman, 2004)
//! `2n + 1` filas × `2n + 1` bits: las filas `0..n` son *desestabilizadores*,
//! las `n..2n` estabilizadores y la última es de trabajo. Cada fila guarda los
//! bits `x`, `z` de un Pauli por qubit y un bit de signo `r`. Memoria
//! `O(n²)` bits y cada compuerta cuesta `O(n)`: 500 qubits entran en ~130 KB,
//! donde un statevector necesitaría `2^500` amplitudes.
//!
//! El precio: sólo `H`, `S`, `CNOT` y lo que se arma con ellas (`X`, `Y`, `Z`,
//! `CZ`, `SWAP`…). Una sola `T` saca al estado del conjunto de estabilizadores;
//! para eso existe el modo CAMPS ([`crate::camps`]).

use crate::pauli::{clifford_gates, CliffGate};
use crate::rng::Rng64;
use crate::telemetry::{BasisEntry, QubitTelemetry, Snapshot};
use crate::{BackendKind, EngineError, StateBackend};
use qr2_lang::math::C64;
use qr2_lang::OpKind;

#[derive(Clone)]
pub struct CliffordTableauBackend {
    n: usize,
    /// Palabras de 64 bits por fila.
    w: usize,
    x: Vec<u64>,
    z: Vec<u64>,
    r: Vec<bool>,
}

impl CliffordTableauBackend {
    pub fn new(n: usize) -> Result<Self, EngineError> {
        if n == 0 || n > 4096 {
            return Err(EngineError(format!("Clifford: cantidad de qubits inválida ({n})")));
        }
        let w = n.div_ceil(64);
        let mut t = CliffordTableauBackend { n, w, x: vec![0; (2 * n + 1) * w], z: vec![0; (2 * n + 1) * w], r: vec![false; 2 * n + 1] };
        t.reset();
        Ok(t)
    }

    #[inline]
    fn bit(v: &[u64], w: usize, row: usize, q: usize) -> bool {
        (v[row * w + q / 64] >> (q % 64)) & 1 == 1
    }

    pub fn apply_clifford(&mut self, g: CliffGate) {
        let w = self.w;
        for row in 0..2 * self.n {
            match g {
                CliffGate::H(a) => {
                    let (i, m) = (row * w + a as usize / 64, 1u64 << (a % 64));
                    let (xa, za) = (self.x[i] & m, self.z[i] & m);
                    self.r[row] ^= xa != 0 && za != 0;
                    self.x[i] = (self.x[i] & !m) | za;
                    self.z[i] = (self.z[i] & !m) | xa;
                }
                CliffGate::S(a) => {
                    let (i, m) = (row * w + a as usize / 64, 1u64 << (a % 64));
                    let xa = self.x[i] & m;
                    self.r[row] ^= xa != 0 && self.z[i] & m != 0;
                    self.z[i] ^= xa;
                }
                CliffGate::Cx(a, b) => {
                    let (ia, ma) = (row * w + a as usize / 64, 1u64 << (a % 64));
                    let (ib, mb) = (row * w + b as usize / 64, 1u64 << (b % 64));
                    let (xa, za, xb, zb) = (self.x[ia] & ma != 0, self.z[ia] & ma != 0, self.x[ib] & mb != 0, self.z[ib] & mb != 0);
                    self.r[row] ^= xa && zb && (xb == za);
                    if xa {
                        self.x[ib] ^= mb;
                    }
                    if zb {
                        self.z[ia] ^= ma;
                    }
                }
            }
        }
    }

    /// `fila h ← fila h · fila i`, con el signo correcto. El exponente de `i`
    /// que aporta cada qubit se cuenta en paralelo por palabra con `popcount`.
    fn rowsum(&mut self, h: usize, i: usize) {
        let w = self.w;
        let (mut plus, mut minus) = (0u32, 0u32);
        for k in 0..w {
            let (x1, z1) = (self.x[i * w + k], self.z[i * w + k]);
            let (x2, z2) = (self.x[h * w + k], self.z[h * w + k]);
            let (y, xo, zo) = (x1 & z1, x1 & !z1, !x1 & z1);
            plus += ((y & z2 & !x2) | (xo & z2 & x2) | (zo & x2 & !z2)).count_ones();
            minus += ((y & x2 & !z2) | (xo & z2 & !x2) | (zo & x2 & z2)).count_ones();
            self.x[h * w + k] = x1 ^ x2;
            self.z[h * w + k] = z1 ^ z2;
        }
        let total = (2 * (self.r[h] as u32 + self.r[i] as u32) + plus + 4 * w as u32 * 64 - minus) & 3;
        self.r[h] = total == 2;
    }

    /// Valor esperado (−1, 0 o +1) del Pauli `X^x Z^z` hermítico sobre `q`
    /// (`x = z = 1` significa `Y`).
    fn expect(&mut self, q: usize, x: bool, z: bool) -> i32 {
        let (n, w) = (self.n, self.w);
        let anti = |s: &Self, row: usize| (x && Self::bit(&s.z, w, row, q)) ^ (z && Self::bit(&s.x, w, row, q));
        // Si anticonmuta con algún estabilizador, el valor esperado es 0.
        if (n..2 * n).any(|row| anti(self, row)) {
            return 0;
        }
        // Si no, ±P está en el grupo: es el producto de los estabilizadores
        // cuyo desestabilizador compañero anticonmuta con P.
        let s = 2 * n;
        self.x[s * w..].fill(0);
        self.z[s * w..].fill(0);
        self.r[s] = false;
        for i in 0..n {
            if anti(self, i) {
                self.rowsum(s, i + n);
            }
        }
        if self.r[s] {
            -1
        } else {
            1
        }
    }

    /// Mide todos los qubits sobre una copia: una muestra y su probabilidad `2^-k`.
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
        self.r.fill(false);
        for i in 0..self.n {
            self.x[i * self.w + i / 64] |= 1 << (i % 64); // desestabilizador i = X_i
            self.z[(i + self.n) * self.w + i / 64] |= 1 << (i % 64); // estabilizador i = Z_i
        }
    }
    fn apply(&mut self, op: &OpKind) -> Result<(), EngineError> {
        let gates = clifford_gates(op).ok_or_else(|| {
            EngineError(
                "el backend Clifford sólo ejecuta compuertas de Clifford (h, s, sdg, x, y, z, cnot, cz, swap…). \
                 Para t, rotaciones o fases arbitrarias usá `MPS / CAMPS` con «Absorber Cliffords»."
                    .into(),
            )
        })?;
        gates.into_iter().for_each(|g| self.apply_clifford(g));
        Ok(())
    }
    fn prob_one(&mut self, q: usize) -> f64 {
        // Z_q tiene valor esperado ±1 (resultado determinista) o 0 (moneda justa).
        (1.0 - self.expect(q, false, true) as f64) / 2.0
    }
    fn collapse(&mut self, q: usize, outcome: u8) {
        let (n, w) = (self.n, self.w);
        // Un estabilizador que anticonmuta con Z_q (tiene X en q) ⇒ resultado aleatorio.
        let Some(p) = (n..2 * n).find(|&row| Self::bit(&self.x, w, row, q)) else { return };
        for row in 0..2 * n {
            if row != p && Self::bit(&self.x, w, row, q) {
                self.rowsum(row, p);
            }
        }
        // El viejo estabilizador pasa a ser desestabilizador y entra ±Z_q.
        let (d, src) = ((p - n) * w, p * w);
        self.x.copy_within(src..src + w, d);
        self.z.copy_within(src..src + w, d);
        self.r[p - n] = self.r[p];
        self.x[src..src + w].fill(0);
        self.z[src..src + w].fill(0);
        self.z[src + q / 64] = 1 << (q % 64);
        self.r[p] = outcome == 1;
    }
    fn snapshot(&mut self, top_k: usize) -> Snapshot {
        // Vector de Bloch exacto de cada qubit: <X>, <Y>, <Z> ∈ {−1, 0, +1}.
        let qubits = (0..self.n)
            .map(|q| {
                let (ex, ey, ez) = (self.expect(q, true, false), self.expect(q, true, true), self.expect(q, false, true));
                QubitTelemetry::from_rho((1 + ez) as f64 / 2.0, (1 - ez) as f64 / 2.0, ex as f64 / 2.0, ey as f64 / 2.0)
            })
            .collect();
        // El soporte es un subespacio afín equiprobable: se muestrean algunos estados.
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
    /// Sólo el **módulo**: el tableau no sigue la fase relativa de cada amplitud.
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
    fn memory_bytes(&self) -> usize {
        (self.x.len() + self.z.len()) * 8 + self.r.len()
    }
}
