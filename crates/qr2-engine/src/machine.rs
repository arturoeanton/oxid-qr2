//! Ejecutor del bytecode QBC: el "procesador" híbrido clásico-cuántico.
//!
//! El backend sólo sabe aplicar unitarias y colapsar; todo lo clásico vive
//! acá: contador de programa, registro de bits medidos, condiciones
//! `if (c == v)`, breakpoints y la regla de Born para elegir el resultado de
//! una medición.

use crate::rng::Rng64;
use crate::{BackendKind, CpuSoaBackend, EngineError, HybridOracleBackend, MpsSvdBackend, StateBackend};
use qr2_lang::math::{gate_x, mat2_mul};
use qr2_lang::{Cond, OpKind, Program};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Se ejecutó una operación común.
    Advanced,
    Breakpoint { msg: String, line: u32 },
    Measured { qubit: u32, clbit: u32, outcome: u8 },
    Finished,
}

/// ¿La GPU Metal está disponible? (siempre `false` fuera de macOS)
pub fn metal_available() -> bool {
    #[cfg(target_os = "macos")]
    {
        crate::MetalZeroCopyBackend::available()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Parámetros de motor ajustables en caliente desde la UI.
#[derive(Clone, Copy, Debug)]
pub struct EngineConfig {
    /// Dimensión de enlace máxima (MPS / CAMPS).
    pub chi_max: usize,
    /// Peso relativo `λ²/Σλ²` por debajo del cual el SVD trunca.
    pub svd_cutoff: f64,
    /// log2 del tile de cache-blocking en amplitudes (0 = apagado).
    /// 19 ≈ 4 MB, 21 ≈ 16 MB (8 bytes por amplitud).
    pub tile_bits: usize,
    /// MPS en modo CAMPS: los Cliffords se absorben en un tableau.
    pub camps: bool,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig { chi_max: 64, svd_cutoff: 1e-12, tile_bits: 19, camps: false }
    }
}

/// Bytes que va a reservar un backend para `n` qubits, **antes** de reservarlos.
/// Es lo que consulta el "RAM Guard" del IDE (`2^n × bytes por amplitud` para
/// los densos; cotas del peor caso para MPS y tableau). Satura en `u64::MAX`.
pub fn estimate_bytes(kind: BackendKind, n: usize, cfg: &EngineConfig) -> u64 {
    let amps = |bytes_per_amp: u64| if n >= 60 { u64::MAX } else { (1u64 << n).saturating_mul(bytes_per_amp) };
    let n64 = n as u64;
    let tableau = 2 * (2 * n64 + 1) * n64.div_ceil(64) * 8;
    // Cada tensor MPS es a lo sumo χ × 2 × χ complejos f64, y χ no supera 2^(n/2).
    let chi = (cfg.chi_max as u64).min(1u64 << (n / 2).min(32));
    let mps = n64.saturating_mul(chi * chi * 2 * 16);
    match kind {
        BackendKind::ExactSoa | BackendKind::Metal => amps(8),
        // El oráculo permuta fuera de lugar: necesita un segundo statevector.
        BackendKind::HybridOracle => amps(16),
        // 2 × f16 por amplitud + un `scale: f32` cada 256.
        BackendKind::BlockFp16 => amps(4).saturating_add(amps(4) / 256),
        BackendKind::Mps if !cfg.camps => mps,
        BackendKind::Mps | BackendKind::Camps => mps.saturating_add(tableau),
        BackendKind::Clifford => tableau,
    }
}

pub fn create_backend(kind: BackendKind, n_qubits: usize, cfg: &EngineConfig) -> Result<Box<dyn StateBackend>, EngineError> {
    Ok(match kind {
        BackendKind::ExactSoa => Box::new(CpuSoaBackend::new(n_qubits, cfg.tile_bits)?),
        BackendKind::HybridOracle => Box::new(HybridOracleBackend::new(n_qubits, cfg.tile_bits)?),
        BackendKind::Mps if !cfg.camps => Box::new(MpsSvdBackend::new(n_qubits, cfg.chi_max, cfg.svd_cutoff)?),
        BackendKind::Mps | BackendKind::Camps => Box::new(crate::CampsBackend::new(n_qubits, cfg.chi_max, cfg.svd_cutoff)?),
        BackendKind::Clifford => Box::new(crate::CliffordTableauBackend::new(n_qubits)?),
        BackendKind::BlockFp16 => Box::new(crate::BlockFp16Backend::new(n_qubits)?),
        #[cfg(target_os = "macos")]
        BackendKind::Metal => Box::new(crate::MetalZeroCopyBackend::new(n_qubits)?),
        #[cfg(not(target_os = "macos"))]
        other => return Err(EngineError(format!("backend {other:?} no disponible en esta plataforma"))),
    })
}

pub struct Machine {
    pub program: Arc<Program>,
    pub backend: Box<dyn StateBackend>,
    /// Índice de la próxima operación a ejecutar.
    pub pc: usize,
    /// Bits clásicos (bit `i` = clbit `i`).
    pub clbits: u64,
    /// Línea de fuente de la última operación ejecutada (0 = ninguna).
    pub last_line: u32,
    /// Operaciones ejecutadas desde la creación (para medir throughput).
    pub ops_done: u64,
    rng: Rng64,
}

impl Machine {
    pub fn new(program: Arc<Program>, backend: Box<dyn StateBackend>, seed: Option<u64>) -> Self {
        let rng = seed.map(Rng64::new).unwrap_or_else(Rng64::from_entropy);
        Machine { program, backend, pc: 0, clbits: 0, last_line: 0, ops_done: 0, rng }
    }

    pub fn reset(&mut self) {
        self.backend.reset();
        self.pc = 0;
        self.clbits = 0;
        self.last_line = 0;
    }

    pub fn finished(&self) -> bool {
        self.pc >= self.program.ops.len()
    }

    /// Medición proyectiva en la base computacional.
    ///
    /// Regla de Born: sale `1` con probabilidad `p1 = ρ11`. Luego el estado
    /// *colapsa*: se proyecta sobre el resultado y se renormaliza. Con `reset`
    /// el qubit se devuelve a `|0>` (si salió 1 se le aplica X) para reciclarlo:
    /// es la base de la QFT semiclásica.
    pub fn measure(&mut self, q: usize, reset: bool) -> Result<u8, EngineError> {
        let p1 = self.backend.prob_one(q);
        let outcome = if self.rng.next_f64() < p1 { 1 } else { 0 };
        self.backend.collapse(q, outcome);
        if reset && outcome == 1 {
            self.backend.apply(&OpKind::Gate { name: "x", m: gate_x(), target: q as u32, controls: vec![] })?;
        }
        Ok(outcome)
    }

    /// Ejecuta exactamente una operación del bytecode.
    pub fn exec_next(&mut self) -> Result<Event, EngineError> {
        let program = Arc::clone(&self.program);
        let Some(op) = program.ops.get(self.pc) else { return Ok(Event::Finished) };
        self.pc += 1;
        self.ops_done += 1;
        self.last_line = op.line;
        // Control clásico: la op sólo corre si los bits medidos coinciden.
        if !self.cond_holds(&op.cond) {
            return Ok(Event::Advanced);
        }
        match &op.kind {
            OpKind::Breakpoint { msg } => Ok(Event::Breakpoint { msg: msg.clone(), line: op.line }),
            OpKind::Measure { q, c, reset } => {
                let outcome = self.measure(*q as usize, *reset)?;
                self.clbits = (self.clbits & !(1u64 << c)) | (outcome as u64) << c;
                Ok(Event::Measured { qubit: *q, clbit: *c, outcome })
            }
            unitary => {
                self.backend.apply(unitary)?;
                Ok(Event::Advanced)
            }
        }
    }

    /// ¿Se cumple el control clásico de la op (o no tiene)?
    fn cond_holds(&self, cond: &Option<Cond>) -> bool {
        cond.as_ref().is_none_or(|c| c.bits.iter().enumerate().fold(0u64, |v, (i, &b)| v | ((self.clbits >> b) & 1) << i) == c.value)
    }

    /// Junta la racha de unitarias que empieza en `pc` (hasta `max`, y
    /// opcionalmente sólo del grupo `group`) y la entrega al backend como un
    /// único lote. Devuelve cuántas ops consumió (0 = la próxima op no es
    /// agrupable: medición o breakpoint).
    ///
    /// Feed-forward: dentro de una racha no hay mediciones, así que los bits
    /// clásicos no cambian y cada `if (creg == v)` se resuelve acá mismo: la
    /// op entra al lote o se saltea. Además, las compuertas de 1 qubit
    /// consecutivas sobre el mismo qubit se multiplican en una sola 2×2. En la
    /// QFT semiclásica eso convierte las k correcciones de fase del bit k
    /// (k barridas del estado completo) en UNA barrida.
    fn exec_batch(&mut self, max: usize, group: Option<u32>) -> Result<usize, EngineError> {
        let program = Arc::clone(&self.program);
        let ops = &program.ops;
        let mut end = self.pc;
        // Cada entrada del lote es una op del programa (`Ok(índice)`) o un
        // producto calculado recién (`Err(índice en merged)`).
        let mut order: Vec<Result<usize, usize>> = Vec::new();
        let mut merged: Vec<OpKind> = Vec::new();
        while end < ops.len() && end - self.pc < max && ops[end].is_unitary() && group.is_none_or(|g| ops[end].group == g) {
            let op = &ops[end];
            end += 1;
            if !self.cond_holds(&op.cond) {
                continue;
            }
            let free_1q = |kind: &OpKind| match kind {
                OpKind::Gate { m, target, controls, .. } if controls.is_empty() => Some((*m, *target)),
                _ => None,
            };
            if let Some((m, target)) = free_1q(&op.kind) {
                let previous = order.last().and_then(|e| free_1q(match e {
                    Ok(i) => &ops[*i].kind,
                    Err(i) => &merged[*i],
                }));
                if let Some((before, _)) = previous.filter(|(_, t)| *t == target) {
                    // `before` se aplica primero: el producto es m · before.
                    let product = OpKind::Gate { name: "u", m: mat2_mul(&m, &before), target, controls: Vec::new() };
                    match order.last_mut() {
                        Some(Err(i)) => merged[*i] = product,
                        Some(slot) => {
                            merged.push(product);
                            *slot = Err(merged.len() - 1);
                        }
                        None => unreachable!("`previous` sale de la última entrada"),
                    }
                    continue;
                }
            }
            order.push(Ok(end - 1));
        }
        let count = end - self.pc;
        if count > 0 {
            let batch: Vec<&OpKind> = order.iter().map(|e| match e {
                Ok(i) => &ops[*i].kind,
                Err(i) => &merged[*i],
            }).collect();
            self.backend.apply_batch(&batch)?;
            self.ops_done += count as u64;
            self.last_line = ops[end - 1].line;
            self.pc = end;
        }
        Ok(count)
    }

    /// Ejecuta una *sentencia* completa (todas las ops del mismo grupo).
    /// Si aparece un breakpoint se devuelve de inmediato.
    pub fn step_statement(&mut self) -> Result<Event, EngineError> {
        if self.finished() {
            return Ok(Event::Finished);
        }
        let group = self.program.ops[self.pc].group;
        while !self.finished() && self.program.ops[self.pc].group == group {
            if self.exec_batch(4096, Some(group))? > 0 {
                continue;
            }
            if let ev @ Event::Breakpoint { .. } = self.exec_next()? {
                return Ok(ev);
            }
        }
        Ok(if self.finished() { Event::Finished } else { Event::Advanced })
    }

    /// Corre hasta el próximo breakpoint o hasta agotar `budget` (para que la
    /// sesión pueda intercalar telemetría y atender comandos).
    pub fn run_slice(&mut self, budget: std::time::Duration, stop_at_breakpoints: bool) -> Result<Event, EngineError> {
        let start = std::time::Instant::now();
        loop {
            if self.exec_batch(64, None)? == 0 {
                match self.exec_next()? {
                    Event::Finished => return Ok(Event::Finished),
                    ev @ Event::Breakpoint { .. } if stop_at_breakpoints => return Ok(ev),
                    _ => {}
                }
            }
            if self.finished() {
                return Ok(Event::Finished);
            }
            if start.elapsed() >= budget {
                return Ok(Event::Advanced);
            }
        }
    }

    /// Corre todo el programa ignorando breakpoints.
    pub fn run_to_end(&mut self) -> Result<(), EngineError> {
        while !self.finished() {
            if self.exec_batch(64, None)? == 0 {
                self.exec_next()?;
            }
        }
        Ok(())
    }

    /// Valor entero de un registro clásico.
    pub fn creg(&self, name: &str) -> Option<u64> {
        self.program.creg_value(name, self.clbits)
    }
}
