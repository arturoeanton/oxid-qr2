//! Backend **Matrix Product State** con truncamiento por SVD.
//!
//! ## La idea
//! Un estado de `n` qubits tiene `2^n` amplitudes `ψ(s_0, …, s_{n-1})`. Un MPS
//! las factoriza como producto de matrices, una por qubit:
//!
//! ```text
//!   ψ(s_0,…,s_{n-1}) = A_0[s_0] · A_1[s_1] · … · A_{n-1}[s_{n-1}]
//! ```
//!
//! donde `A_k[s]` es una matriz `χ_k × χ_{k+1}`. Cada sitio es un tensor de
//! forma `[χ_L, 2, χ_R]` y la memoria total es `O(n·χ²)` en vez de `O(2^n)`.
//!
//! ## Qué es χ y por qué a veces alcanza
//! Si se corta la cadena entre los qubits `k` y `k+1`, el estado admite la
//! **descomposición de Schmidt** `|ψ> = Σ_i λ_i |L_i>|R_i>`. Los `λ_i` son
//! exactamente los *valores singulares* de `ψ` vista como matriz
//! (izquierda × derecha); sus cuadrados son los autovalores de la matriz de
//! densidad reducida de cada mitad. La cantidad de `λ_i ≠ 0` es la dimensión de
//! enlace `χ`, y la entropía de entrelazamiento del corte es
//! `S = −Σ λ_i² log2 λ_i²`.
//!
//! * GHZ de 60 qubits: `χ = 2`, `S = 1` bit en cada corte → pocos KB.
//! * Aritmética modular de Shor: `χ` crece exponencialmente → el MPS deja de comprimir.
//!
//! ## Truncamiento
//! Tras cada compuerta de 2 qubits se hace un SVD del tensor de dos sitios y
//! se descartan los `λ_i` más chicos (los que no entran en `χ_max` o cuyo peso
//! relativo `λ_i²/Σλ²` es menor que `ε`). Por Eckart–Young esa es la mejor
//! aproximación de rango `χ` posible; el peso descartado `ε_trunc = Σ_desc λ_i²`
//! se acumula en la **fidelidad retenida** `F = Π (1 − ε_trunc)`.
//!
//! ## Forma canónica
//! Se mantiene un *centro de ortogonalidad*: los sitios a su izquierda son
//! isometrías-izquierda y los de su derecha isometrías-derecha. Con eso (1) el
//! SVD local da los verdaderos coeficientes de Schmidt, y (2) la matriz de
//! densidad reducida de un qubit se lee del tensor central sin contraer el resto.

use crate::telemetry::{BasisEntry, BondInfo, QubitTelemetry, Snapshot};
use crate::{BackendKind, EngineError, StateBackend};
use nalgebra::{Complex, DMatrix};
use qr2_lang::math::{mat4_controlled, mat4_swap, mat4_swap_qubits, Mat2, Mat4, C64};
use crate::pauli::{literal_matrix, PauliString};
use qr2_lang::OpKind;

type C = Complex<f64>;

/// Tensor de un sitio, forma `[dl, 2, dr]`, índice plano `(l·2 + s)·dr + r`.
///
/// Con ese orden los mismos datos se leen, sin copiar, como matriz *row-major*
/// `(dl·2) × dr` (agrupando el índice físico a la izquierda) o `dl × (2·dr)`
/// (agrupándolo a la derecha): justo los dos reshapes que pide el SVD.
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

/// SVD `M = U · diag(s) · V†` con valores singulares ordenados de mayor a menor.
fn svd_sorted(m: DMatrix<C>) -> (DMatrix<C>, Vec<f64>, DMatrix<C>) {
    let svd = m.svd(true, true);
    let u = svd.u.expect("SVD: U");
    let vt = svd.v_t.expect("SVD: V†");
    let s: Vec<f64> = svd.singular_values.iter().copied().collect();
    let mut order: Vec<usize> = (0..s.len()).collect();
    order.sort_by(|&a, &b| s[b].total_cmp(&s[a]));
    if order.iter().enumerate().all(|(i, &o)| i == o) {
        return (u, s, vt);
    }
    let u2 = DMatrix::from_fn(u.nrows(), s.len(), |i, j| u[(i, order[j])]);
    let vt2 = DMatrix::from_fn(s.len(), vt.ncols(), |i, j| vt[(order[i], j)]);
    (u2, order.iter().map(|&o| s[o]).collect(), vt2)
}

#[derive(Clone)]
pub struct MpsSvdBackend {
    n: usize,
    sites: Vec<Site>,
    /// Coeficientes de Schmidt `λ_i` de cada corte `k | k+1`.
    lambdas: Vec<Vec<f64>>,
    center: usize,
    chi_max: usize,
    /// Umbral de peso relativo `λ²/Σλ²` por debajo del cual se trunca.
    eps: f64,
    fidelity: f64,
    /// Mayor χ que llegó a necesitar el estado (para el reporte).
    pub peak_chi: usize,
}

impl MpsSvdBackend {
    pub fn new(n: usize, chi_max: usize, svd_cutoff: f64) -> Result<Self, EngineError> {
        if n == 0 || n > 4096 {
            return Err(EngineError(format!("MPS: cantidad de qubits inválida ({n})")));
        }
        let mut s = MpsSvdBackend {
            n,
            sites: vec![],
            lambdas: vec![],
            center: 0,
            chi_max: chi_max.max(1),
            eps: svd_cutoff.clamp(1e-16, 1e-2),
            fidelity: 1.0,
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

    /// Cuántos valores singulares conservar y qué peso se descarta.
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

    /// Mueve el centro de ortogonalidad un sitio a la derecha: `A_i = U`
    /// (isometría-izquierda) y `diag(λ)·V†` se absorbe en `A_{i+1}`.
    fn shift_right(&mut self) {
        let i = self.center;
        let (u, s, vt) = svd_sorted(self.sites[i].mat_left());
        let (r, kept, _) = self.truncation(&s, usize::MAX);
        let norm = kept.sqrt().max(1e-300);
        let u = u.columns(0, r).into_owned();
        let sv = DMatrix::from_fn(r, vt.ncols(), |a, b| vt[(a, b)] * s[a]);
        self.sites[i] = Site::from_left(&u);
        let next = sv * self.sites[i + 1].mat_right();
        self.sites[i + 1] = Site::from_right(&next);
        self.lambdas[i] = s[..r].iter().map(|x| x / norm).collect();
        self.center = i + 1;
    }

    /// Simétrico: `A_i = V†` (isometría-derecha) y `U·diag(λ)` pasa a `A_{i-1}`.
    fn shift_left(&mut self) {
        let i = self.center;
        let (u, s, vt) = svd_sorted(self.sites[i].mat_right());
        let (r, kept, _) = self.truncation(&s, usize::MAX);
        let norm = kept.sqrt().max(1e-300);
        let vt = vt.rows(0, r).into_owned();
        let us = DMatrix::from_fn(u.nrows(), r, |a, b| u[(a, b)] * s[b]);
        self.sites[i] = Site::from_right(&vt);
        let prev = self.sites[i - 1].mat_left() * us;
        self.sites[i - 1] = Site::from_left(&prev);
        self.lambdas[i - 1] = s[..r].iter().map(|x| x / norm).collect();
        self.center = i - 1;
    }

    /// Mueve el centro un sitio a la derecha con **QR** en vez de SVD.
    ///
    /// Para sólo *trasladar* la ortogonalidad no hacen falta valores
    /// singulares: `A_i = Q·R` deja `Q` isométrica y `R` se absorbe en el
    /// vecino. QR es varias veces más barato que SVD y no cambia el estado ni
    /// los `λ` (mover el gauge no altera la descomposición de Schmidt). El SVD
    /// se reserva para el único lugar donde hay que **truncar**: el corte
    /// sobre el que acaba de actuar una compuerta.
    fn shift_right_qr(&mut self) {
        let i = self.center;
        let qr = self.sites[i].mat_left().qr();
        let next = qr.r() * self.sites[i + 1].mat_right();
        self.sites[i] = Site::from_left(&qr.q());
        self.sites[i + 1] = Site::from_right(&next);
        self.center = i + 1;
    }

    /// Simétrico (descomposición LQ vía QR de la adjunta): `A_i = R†·Q†`.
    fn shift_left_qr(&mut self) {
        let i = self.center;
        let qr = self.sites[i].mat_right().adjoint().qr();
        let prev = self.sites[i - 1].mat_left() * qr.r().adjoint();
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
        // Una unitaria sobre el índice físico no rompe ninguna isometría:
        // se aplica en el lugar, sin mover el centro ni hacer SVD.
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

    /// Compuerta 4×4 sobre los sitios vecinos `(i, i+1)`; índice de base
    /// `s_i + 2·s_{i+1}`. Es el corazón del algoritmo (TEBD):
    /// contraer dos sitios → aplicar la compuerta → SVD → truncar.
    fn apply_2q_adjacent(&mut self, i: usize, m: &Mat4) {
        if self.center < i {
            self.move_center(i);
        } else if self.center > i + 1 {
            self.move_center(i + 1);
        }
        let (dl, dr) = (self.sites[i].dl, self.sites[i + 1].dr);
        // θ[(l, s1), (s2, r)] = Σ_m A[l, s1, m] · B[m, s2, r]
        let mut theta = self.sites[i].mat_left() * self.sites[i + 1].mat_right();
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
        let (u, s, vt) = svd_sorted(theta);
        let (keep, kept, total) = self.truncation(&s, self.chi_max);
        if total > 0.0 {
            self.fidelity *= kept / total;
        }
        let norm = kept.sqrt().max(1e-300);
        let u = u.columns(0, keep).into_owned();
        let sv = DMatrix::from_fn(keep, vt.ncols(), |a, b| vt[(a, b)] * (s[a] / norm));
        self.sites[i] = Site::from_left(&u);
        self.sites[i + 1] = Site::from_right(&sv);
        self.lambdas[i] = s[..keep].iter().map(|x| x / norm).collect();
        self.center = i + 1;
        self.peak_chi = self.peak_chi.max(keep);
    }

    /// Compuerta 4×4 sobre `(a, b)` arbitrarios (índice `bit_a + 2·bit_b`).
    /// Un MPS sólo sabe actuar sobre vecinos: para qubits lejanos se acerca
    /// uno al otro con una cadena de SWAPs, se aplica y se deshace la cadena.
    fn apply_2q(&mut self, a: usize, b: usize, m: &Mat4) {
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

    /// `ρ_k` leída del tensor central: `ρ[s][s'] = Σ_{l,r} A[l,s,r]·conj(A[l,s',r])`.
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

    /// Barrido completo que recalcula todos los `λ` (necesario tras un colapso,
    /// que puede destruir entrelazamiento lejos del qubit medido).
    pub(crate) fn refresh(&mut self) {
        while self.center < self.n - 1 {
            self.shift_right();
        }
        while self.center > 0 {
            self.shift_left();
        }
    }

    /// Matriz `dl × dr` del sitio `k` con el índice físico fijado en `s`.
    fn slice(&self, k: usize, s: usize) -> DMatrix<C> {
        let site = &self.sites[k];
        DMatrix::from_fn(site.dl, site.dr, |l, r| site.a[(l * 2 + s) * site.dr + r])
    }

    /// `<φ| P |φ>` para una cadena de Pauli `P`.
    ///
    /// Gracias a la forma canónica, todo lo que queda fuera del tramo
    /// `[min(inicio, centro), max(fin, centro)]` se contrae a la identidad:
    /// sólo se multiplica una matriz de transferencia `χ×χ` por sitio del tramo.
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

    /// Aplica `Σ_j c_j · P_j` (suma de cadenas de Pauli) al estado y recomprime.
    ///
    /// La suma es un **MPO de dimensión de enlace K** (un canal por término):
    /// cada sitio del tramo multiplica su χ por K, y después un barrido
    /// QR → SVD devuelve el MPS a forma canónica truncando a `χ_max`. Es la
    /// operación con la que CAMPS aplica las compuertas no-Clifford y las
    /// mediciones (el proyector `(I ± P)/2` es una suma de dos cadenas).
    pub(crate) fn apply_pauli_sum(&mut self, terms: &[(C64, PauliString)]) {
        let k_terms = terms.len();
        let spans: Vec<(usize, usize)> = terms.iter().filter_map(|(_, p)| p.span()).collect();
        let g = |c: C64| C::new(c.re, c.im);
        let coef: Vec<C> = terms.iter().map(|(c, p)| g(*c * p.phase_c64())).collect();
        let Some(first) = spans.iter().map(|s| s.0).min() else {
            // Sólo identidades: un escalar global.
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
                // El canal j entra por (l, j) y sale por (r, j); en los bordes
                // del tramo los K canales se juntan en un único enlace.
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
        // Ida con QR (sin truncar) para que el centro quede en `last`…
        while self.center < last {
            self.shift_right_qr();
        }
        // …y vuelta con SVD: ahora cada corte ve sus verdaderos coeficientes
        // de Schmidt y el truncamiento es óptimo (Eckart–Young).
        while self.center > first {
            let i = self.center;
            let (u, s, vt) = svd_sorted(self.sites[i].mat_right());
            let (keep, kept, total) = self.truncation(&s, self.chi_max);
            if total > 0.0 {
                self.fidelity *= kept / total;
            }
            let norm = kept.sqrt().max(1e-300);
            let us = DMatrix::from_fn(u.nrows(), keep, |a, b| u[(a, b)] * (s[b] / norm));
            self.sites[i] = Site::from_right(&vt.rows(0, keep).into_owned());
            let prev = self.sites[i - 1].mat_left() * us;
            self.sites[i - 1] = Site::from_left(&prev);
            self.lambdas[i - 1] = s[..keep].iter().map(|x| x / norm).collect();
            self.peak_chi = self.peak_chi.max(keep);
            self.center = i - 1;
        }
        self.normalize_center();
    }

    /// Lleva la norma a 1 escalando el tensor central (ahí vive toda la norma).
    fn normalize_center(&mut self) {
        let site = &mut self.sites[self.center];
        let norm = site.a.iter().map(|c| c.norm_sqr()).sum::<f64>().sqrt();
        if norm > 0.0 {
            site.a.iter_mut().for_each(|a| *a /= norm);
        }
    }

    /// Espectros de Schmidt por corte (entropía y χ) para la telemetría.
    pub(crate) fn bond_report(&self) -> (Vec<BondInfo>, Vec<f32>, u16) {
        let bonds: Vec<BondInfo> = self
            .lambdas
            .iter()
            .map(|l| {
                let s: f64 = l.iter().map(|x| x * x).filter(|p| *p > 1e-300).map(|p| -p * p.log2()).sum();
                BondInfo { entropy: s.max(0.0) as f32, chi: l.len() as u32 }
            })
            .collect();
        // Espectro de Schmidt del corte más entrelazado.
        let best = (0..bonds.len()).max_by(|&a, &b| bonds[a].entropy.total_cmp(&bonds[b].entropy).then(b.cmp(&a))).unwrap_or(0);
        let spectrum = self.lambdas.get(best).map(|l| l.iter().take(64).map(|x| *x as f32).collect()).unwrap_or_default();
        (bonds, spectrum, best as u16)
    }

    /// Contrae el MPS a un statevector denso (sólo para `n` chico: tests y top-K exacto).
    pub fn to_statevector(&self) -> Vec<C64> {
        assert!(self.n <= 24, "to_statevector sólo para n <= 24");
        // psi[idx · χ + r]: amplitudes parciales de los primeros k qubits.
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

    /// Top-K para muchos qubits: no se puede enumerar `2^60`, así que se
    /// **muestrea** el MPS (muestreo perfecto sitio a sitio con el centro en 0)
    /// y para cada cadena de bits vista se conoce su probabilidad y fase exactas.
    fn sample_top(&self, k: usize, samples: usize) -> Vec<BasisEntry> {
        debug_assert_eq!(self.center, 0);
        let mut rng = crate::rng::Rng64::new(0x5EED_0F_0A1D);
        let mut seen: std::collections::HashMap<u64, (f64, f64)> = std::collections::HashMap::new();
        for _ in 0..samples {
            let mut v: Vec<C> = vec![C::new(1.0, 0.0)];
            let mut prob = 1.0f64;
            let mut index = 0u64;
            for (q, site) in self.sites.iter().enumerate() {
                // v_s = v · A[s]; como lo que queda a la derecha es isométrico,
                // |v_s|² es directamente la probabilidad condicional de `s`.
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
        // |00…0> es un estado producto: todos los enlaces tienen χ = 1.
        let zero = Site { dl: 1, dr: 1, a: vec![C::new(1.0, 0.0), C::new(0.0, 0.0)] };
        self.sites = vec![zero; self.n];
        self.lambdas = vec![vec![1.0]; self.n.saturating_sub(1)];
        self.center = 0;
        self.fidelity = 1.0;
        self.peak_chi = 1;
    }
    fn apply(&mut self, op: &OpKind) -> Result<(), EngineError> {
        match op {
            OpKind::Gate { m, target, controls, .. } => match controls.as_slice() {
                [] => self.apply_1q(*target as usize, m),
                [c] => self.apply_2q(*c as usize, *target as usize, &mat4_controlled(m, true)),
                _ => return Err(EngineError("MPS: compuerta de más de 2 qubits (compilar con `arity2`)".into())),
            },
            OpKind::Gate2 { a, b, m } => self.apply_2q(*a as usize, *b as usize, m),
            OpKind::Swap { a, b, controls } if controls.is_empty() => self.apply_2q(*a as usize, *b as usize, &mat4_swap()),
            OpKind::Swap { .. } => return Err(EngineError("MPS: swap controlado sin descomponer".into())),
            OpKind::ModMul { .. } => {
                return Err(EngineError("MPS no puede ejecutar `mod_mul` como oráculo: es una permutación no local".into()))
            }
            _ => return Err(EngineError("operación no soportada por el backend MPS".into())),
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
        // El proyector mató ramas enteras: los enlaces pueden tener χ de sobra.
        self.refresh();
    }
    fn snapshot(&mut self, top_k: usize) -> Snapshot {
        // Barrido derecha → izquierda leyendo ρ_k en cada centro; termina en 0.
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
                .filter(|(_, c)| c.norm_sqr() > 1e-9)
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
    fn memory_bytes(&self) -> usize {
        self.sites.iter().map(|s| s.a.len() * 16).sum()
    }
}
