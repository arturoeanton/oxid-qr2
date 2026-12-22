//! Backends de statevector denso en CPU: [`CpuSoaBackend`] y [`HybridOracleBackend`].
//!
//! Los kernels viven en [`crate::kernels`]; acá está el dueño de la memoria y
//! dos optimizaciones de alto nivel:
//!
//! ## Cache-blocking por tiles
//! Una compuerta suelta barre todo el estado: a 26+ qubits eso es leer y
//! escribir GBs de DRAM para hacer 2 multiplicaciones por amplitud. Pero una
//! compuerta sobre qubits `< T` sólo mezcla amplitudes **dentro** de cada
//! bloque contiguo de `2^T`. Entonces una *racha* de compuertas locales se
//! puede aplicar tile por tile: se trae un tile a L2 (4–16 MB), se le aplican
//! TODAS las compuertas de la racha, y recién ahí se pasa al siguiente. La RAM
//! se recorre una vez por racha en lugar de una vez por compuerta, y cada hilo
//! de rayon trabaja sobre su propio tile (`par_chunks_mut`: sin races).

use crate::kernels::*;
use crate::telemetry::{QubitTelemetry, Snapshot};
use crate::{BackendKind, EngineError, StateBackend};
use qr2_lang::math::*;
use qr2_lang::OpKind;
use rayon::prelude::*;

/// Statevector denso exacto: `2^n` amplitudes complejas en dos `Vec<f32>`
/// planos, indexados sólo con aritmética de bits.
pub struct CpuSoaBackend {
    n: usize,
    re: Vec<f32>,
    im: Vec<f32>,
    /// Buffers de trabajo para la permutación del oráculo (se reusan).
    scratch_re: Vec<f32>,
    scratch_im: Vec<f32>,
    /// log2 del tile de cache-blocking en amplitudes (0 = desactivado).
    tile_bits: usize,
    /// Compuertas aplicadas desde la última corrección de norma.
    since_renorm: usize,
}

/// Cada cuántas compuertas se corrige la norma (ver [`CpuSoaBackend::renormalize`]).
const RENORM_EVERY: usize = 1024;

/// Aplica un lote de unitarias sobre `(re, im)` agrupando rachas locales en tiles.
pub fn apply_batch_tiled(re: &mut [f32], im: &mut [f32], ops: &[&OpKind], tile_bits: usize) {
    let n_bits = re.len().trailing_zeros() as usize;
    let local = |op: &OpKind| tile_bits > 0 && tile_bits < n_bits && (max_qubit(op) as usize) < tile_bits;
    let mut i = 0;
    while i < ops.len() {
        let mut j = i;
        while j < ops.len() && local(ops[j]) {
            j += 1;
        }
        if j - i >= 2 {
            let run = &ops[i..j];
            let tile = 1usize << tile_bits;
            re.par_chunks_mut(tile).zip(im.par_chunks_mut(tile)).for_each(|(r, m)| {
                for op in run {
                    apply_unitary(r, m, op, false);
                }
            });
            i = j;
        } else {
            apply_unitary(re, im, ops[i], true);
            i += 1;
        }
    }
}

/// Telemetría completa a partir de un par de slices (compartida con Metal).
pub fn snapshot_slices(re: &[f32], im: &[f32], n: usize, top_k: usize) -> Snapshot {
    let mut norm = 1.0;
    let qubits = (0..n)
        .map(|k| {
            let [p0, p1, re10, im10] = reduced_density(re, im, k, true);
            norm = p0 + p1;
            QubitTelemetry::from_rho(p0, p1, re10, im10)
        })
        .collect();
    Snapshot { qubits, top: top_states(re, im, top_k), fidelity: 1.0, norm_sqr: norm as f32, ..Default::default() }
}

impl CpuSoaBackend {
    pub fn new(n: usize, tile_bits: usize) -> Result<Self, EngineError> {
        if n == 0 || n > 34 {
            return Err(EngineError(format!("el statevector denso soporta de 1 a 34 qubits (pedido: {n})")));
        }
        let len = 1usize << n;
        let mut re = vec![0f32; len];
        re[0] = 1.0;
        Ok(CpuSoaBackend { n, re, im: vec![0f32; len], scratch_re: Vec::new(), scratch_im: Vec::new(), tile_bits, since_renorm: 0 })
    }

    /// Corrige la deriva de la norma cada [`RENORM_EVERY`] compuertas.
    ///
    /// Una matriz unitaria redondeada a `f32` deja de serlo por ~10⁻⁸, y ese
    /// sesgo siempre empuja para el mismo lado: tras decenas de miles de
    /// compuertas (la aritmética modular de Shor) la norma se aleja de 1 en la
    /// cuarta cifra. La evolución exacta conserva la norma, así que
    /// reescalar el estado no cambia la física: sólo quita el sesgo. Cuesta
    /// una pasada de lectura cada mil compuertas.
    fn renormalize(&mut self, applied: usize) {
        self.since_renorm += applied;
        if self.since_renorm < RENORM_EVERY {
            return;
        }
        self.since_renorm = 0;
        let [p0, p1, ..] = reduced_density(&self.re, &self.im, 0, true);
        let norm = p0 + p1;
        if norm > 0.0 && (norm - 1.0).abs() > 1e-7 {
            let k = (1.0 / norm.sqrt()) as f32;
            self.re.par_chunks_mut(CHUNK).zip(self.im.par_chunks_mut(CHUNK)).for_each(|(r, i)| {
                r.iter_mut().for_each(|v| *v *= k);
                i.iter_mut().for_each(|v| *v *= k);
            });
        }
    }

    /// **Oráculo reversible**: `|x> → |a·x mod N>` sobre el registro `targets`
    /// como permutación exacta de amplitudes, en una única pasada `O(2^n)`.
    ///
    /// Es unitaria (una permutación de la base lo es) y equivale al circuito de
    /// miles de compuertas de Beauregard; lo que se ahorra es *simular* la
    /// aritmética, no la mecánica cuántica: superposición, fases, interferencia
    /// y colapso siguen siendo los del statevector completo.
    ///
    /// Se arma por *gather*: la amplitud destino `j` viene de `π⁻¹(j)`, con
    /// `x_origen = a⁻¹ · x_destino mod N`. Cada hilo escribe un trozo propio del
    /// arreglo nuevo y sólo lee del viejo: sin races.
    pub fn apply_modmul(&mut self, a: u64, n: u64, targets: &[u32], cmask: usize) -> Result<(), EngineError> {
        let a_inv = mod_inv(a, n).ok_or_else(|| EngineError(format!("mod_mul: gcd({a}, {n}) != 1")))?;
        if a % n == 1 {
            return Ok(());
        }
        let len = self.re.len();
        self.scratch_re.resize(len, 0.0);
        self.scratch_im.resize(len, 0.0);
        let contiguous = targets.windows(2).all(|w| w[1] == w[0] + 1);
        let shift = targets[0] as usize;
        let nt = targets.len();
        let tmask = mask_of(targets);
        let small = n < (1 << 32);
        let targets: Vec<usize> = targets.iter().map(|&t| t as usize).collect();
        let (re, im) = (&self.re, &self.im);
        self.scratch_re.par_chunks_mut(CHUNK).zip(self.scratch_im.par_chunks_mut(CHUNK)).enumerate().for_each(|(ci, (r, i))| {
            let base = ci * CHUNK;
            // Último (x, a⁻¹·x mod n) calculado: si el próximo x es el siguiente
            // entero, el producto sale con una suma en vez de un `%` (caro).
            let mut last: Option<(u64, u64)> = None;
            for j in 0..r.len() {
                let idx = base + j;
                let mut src = idx;
                if idx & cmask == cmask {
                    let x = if contiguous {
                        ((idx & tmask) >> shift) as u64
                    } else {
                        targets.iter().enumerate().fold(0u64, |x, (k, &t)| x | (((idx >> t) & 1) as u64) << k)
                    };
                    if x < n {
                        let y64 = match last {
                            Some((px, py)) if x == px + 1 => {
                                let y = py + a_inv;
                                if y >= n { y - n } else { y }
                            }
                            _ if small => (a_inv * x) % n,
                            _ => mul_mod(a_inv, x, n),
                        };
                        last = Some((x, y64));
                        let y = y64 as usize;
                        let bits = if contiguous { y << shift } else { (0..nt).fold(0usize, |b, k| b | ((y >> k) & 1) << targets[k]) };
                        src = (idx & !tmask) | bits;
                    }
                }
                r[j] = re[src];
                i[j] = im[src];
            }
        });
        std::mem::swap(&mut self.re, &mut self.scratch_re);
        std::mem::swap(&mut self.im, &mut self.scratch_im);
        Ok(())
    }
}

/// Error estándar para operaciones que un statevector de compuertas puras no ejecuta.
pub fn reject_non_gate(op: &OpKind) -> EngineError {
    EngineError(match op {
        OpKind::ModMul { .. } => "este backend sólo ejecuta compuertas elementales: `mod_mul` debe compilarse con lowering `Gates`".into(),
        OpKind::Qft { .. } => "`qft` sin expandir: error interno del compilador".into(),
        _ => "operación no unitaria enviada al backend".into(),
    })
}

impl StateBackend for CpuSoaBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::ExactSoa
    }
    fn num_qubits(&self) -> usize {
        self.n
    }
    fn reset(&mut self) {
        self.re.par_iter_mut().for_each(|v| *v = 0.0);
        self.im.par_iter_mut().for_each(|v| *v = 0.0);
        self.re[0] = 1.0;
    }
    fn apply(&mut self, op: &OpKind) -> Result<(), EngineError> {
        if !is_slice_unitary(op) {
            return Err(reject_non_gate(op));
        }
        apply_unitary(&mut self.re, &mut self.im, op, true);
        self.renormalize(1);
        Ok(())
    }
    fn apply_batch(&mut self, ops: &[&OpKind]) -> Result<(), EngineError> {
        if let Some(bad) = ops.iter().find(|op| !is_slice_unitary(op)) {
            return Err(reject_non_gate(bad));
        }
        apply_batch_tiled(&mut self.re, &mut self.im, ops, self.tile_bits);
        self.renormalize(ops.len());
        Ok(())
    }
    fn prob_one(&mut self, q: usize) -> f64 {
        let [p0, p1, ..] = reduced_density(&self.re, &self.im, q, true);
        p1 / (p0 + p1).max(1e-300)
    }
    fn collapse(&mut self, q: usize, outcome: u8) {
        let [p0, p1, ..] = reduced_density(&self.re, &self.im, q, true);
        collapse(&mut self.re, &mut self.im, q, outcome, if outcome == 0 { p0 } else { p1 }, true);
    }
    fn snapshot(&mut self, top_k: usize) -> Snapshot {
        snapshot_slices(&self.re, &self.im, self.n, top_k)
    }
    fn norm_sqr(&mut self) -> f64 {
        let [p0, p1, ..] = reduced_density(&self.re, &self.im, 0, true);
        p0 + p1
    }
    fn amplitude(&mut self, basis: u64) -> C64 {
        C64::new(self.re[basis as usize] as f64, self.im[basis as usize] as f64)
    }
    fn sample_basis(&mut self, draws: &[f64]) -> Option<Vec<u64>> {
        Some(crate::kernels::sample_sorted(&self.re, &self.im, draws))
    }
    fn memory_bytes(&self) -> usize {
        (self.re.len() + self.im.len() + self.scratch_re.len() + self.scratch_im.len()) * 4
    }
}

/// Statevector exacto + aritmética modular reversible in-place.
///
/// Todo lo cuántico (H, fases, QFT, medición, colapso) corre sobre el mismo
/// statevector complejo que [`CpuSoaBackend`]; la única diferencia es que
/// `ctrl mod_mul(a, N)` se ejecuta como permutación de índices en vez de
/// descomponerse en sumadores. Combinado con la QFT semiclásica (1 qubit de
/// control reciclado) Shor sobre un RSA de `L` bits usa sólo `L + 1` qubits.
pub struct HybridOracleBackend(pub CpuSoaBackend);

impl HybridOracleBackend {
    pub fn new(n: usize, tile_bits: usize) -> Result<Self, EngineError> {
        Ok(HybridOracleBackend(CpuSoaBackend::new(n, tile_bits)?))
    }
}

impl StateBackend for HybridOracleBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::HybridOracle
    }
    fn num_qubits(&self) -> usize {
        self.0.n
    }
    fn reset(&mut self) {
        self.0.reset()
    }
    fn apply(&mut self, op: &OpKind) -> Result<(), EngineError> {
        match op {
            OpKind::ModMul { a, n, targets, controls } => self.0.apply_modmul(*a, *n, targets, mask_of(controls)),
            other => self.0.apply(other),
        }
    }
    fn apply_batch(&mut self, ops: &[&OpKind]) -> Result<(), EngineError> {
        // Las rachas de compuertas van por tiles; cada `mod_mul` corta la racha.
        for part in ops.split_inclusive(|op| matches!(op, OpKind::ModMul { .. })) {
            let (gates, oracle) = match part.split_last() {
                Some((last, rest)) if matches!(last, OpKind::ModMul { .. }) => (rest, Some(*last)),
                _ => (part, None),
            };
            self.0.apply_batch(gates)?;
            if let Some(op) = oracle {
                self.apply(op)?;
            }
        }
        Ok(())
    }
    fn prob_one(&mut self, q: usize) -> f64 {
        self.0.prob_one(q)
    }
    fn collapse(&mut self, q: usize, outcome: u8) {
        self.0.collapse(q, outcome)
    }
    fn snapshot(&mut self, top_k: usize) -> Snapshot {
        self.0.snapshot(top_k)
    }
    fn norm_sqr(&mut self) -> f64 {
        self.0.norm_sqr()
    }
    fn amplitude(&mut self, basis: u64) -> C64 {
        self.0.amplitude(basis)
    }
    fn sample_basis(&mut self, draws: &[f64]) -> Option<Vec<u64>> {
        self.0.sample_basis(draws)
    }
    fn memory_bytes(&self) -> usize {
        self.0.memory_bytes()
    }
}
