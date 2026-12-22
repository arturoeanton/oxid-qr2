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

fn cond_holds(cond: &Option<Cond>, clbits: u64) -> bool {
    cond.as_ref().is_none_or(|c| c.bits.iter().enumerate().fold(0u64, |v, (i, &b)| v | ((clbits >> b) & 1) << i) == c.value)
}

/// Ejecuta una operación de la máquina **clásica** (una marca de control de
/// flujo o una asignación) y devuelve el próximo contador de programa.
///
/// Es una función pura sobre el estado clásico: la usa la ejecución real y
/// también el depurador, que la recorre "en seco" para saber por dónde pasó
/// el programa sin volver a simular los qubits.
fn classical_step(op: &qr2_lang::Op, pc: usize, clbits: &mut u64, vars: &mut [i64]) -> Result<usize, String> {
    use qr2_lang::{Dest, Flow};
    match &op.kind {
        OpKind::Flow { kind, cond, target, .. } => {
            let holds = match cond {
                Some(c) => c.eval(*clbits, vars)? != 0,
                None => true,
            };
            Ok(match kind {
                // Condición falsa: saltar después de la marca de cierre.
                Flow::While | Flow::If if !holds => *target as usize + 1,
                Flow::While | Flow::If | Flow::EndIf => pc + 1,
                // Fin del cuerpo: volver a evaluar la condición.
                Flow::EndWhile => *target as usize,
                // Fin de la rama verdadera: saltear la rama `else`.
                Flow::Else => *target as usize + 1,
            })
        }
        OpKind::Assign { dest, value } => {
            let v = value.eval(*clbits, vars)?;
            match dest {
                Dest::Var(slot) => vars[*slot as usize] = v,
                Dest::Elem { base, len, index } => {
                    let i = index.eval(*clbits, vars)?;
                    if i < 0 || i >= *len as i64 {
                        return Err(format!("índice {i} fuera de rango (el arreglo tiene {len} elementos)"));
                    }
                    vars[*base as usize + i as usize] = v;
                }
                Dest::Bits { start, size } => {
                    let mask = if *size >= 64 { u64::MAX } else { (1u64 << size) - 1 };
                    *clbits = (*clbits & !(mask << start)) | ((v as u64 & mask) << start);
                }
            }
            Ok(pc + 1)
        }
        _ => Ok(pc + 1),
    }
}

pub struct Machine {
    pub program: Arc<Program>,
    pub backend: Box<dyn StateBackend>,
    /// Índice de la próxima operación a ejecutar.
    pub pc: usize,
    /// Bits clásicos (bit `i` = clbit `i`).
    pub clbits: u64,
    /// Memoria clásica de ejecución: las variables `int` del programa.
    pub vars: Vec<i64>,
    /// Línea de fuente de la última operación ejecutada (0 = ninguna).
    pub last_line: u32,
    /// Operaciones ejecutadas desde la creación (para medir throughput).
    pub ops_done: u64,
    /// Operaciones consumidas en ESTA corrida. Sin bucles coincide con `pc`;
    /// con un `while`, `pc` vuelve atrás y `ticks` no. Es el "reloj" del
    /// depurador hacia atrás.
    pub ticks: u64,
    rng: Rng64,
    /// Estado del generador al empezar esta corrida (ver [`Machine::rewind_to`]).
    rng0: Rng64,
    /// Bitácora de colapsos de esta corrida, en orden: es lo único de una
    /// ejecución que no se puede volver a calcular.
    journal: Vec<Recorded>,
    /// Al repetir una corrida: los colapsos que deben salir igual que antes.
    forced: std::collections::VecDeque<Recorded>,
    /// Modelo de ruido activo (`None` = simulación ideal).
    noise: Option<NoiseModel>,
    /// Generador propio del ruido: así los errores no desplazan la secuencia
    /// de las mediciones, y al retroceder se repiten exactamente los mismos.
    noise_rng: Rng64,
    noise_rng0: Rng64,
    /// Errores inyectados en esta corrida (compuertas + lecturas).
    pub noise_events: u64,
}

/// Modelo de ruido por **trayectorias cuánticas**.
///
/// Un dispositivo real no aplica `U`: aplica `U` y, cada tanto, un error. La
/// descripción exacta es una matriz de densidad (2^n × 2^n: el doble de
/// qubits en memoria). La alternativa que usan los simuladores grandes es
/// *sortear*: después de cada compuerta se tira una moneda cargada y, si
/// sale, se aplica un error concreto. Cada corrida es una "trayectoria"
/// posible; el promedio de muchas reproduce la matriz de densidad. No cuesta
/// memoria extra y funciona igual en todos los backends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoiseModel {
    /// Despolarización tras una compuerta de 1 qubit: con esta probabilidad
    /// el qubit recibe un X, Y o Z al azar.
    pub p1: f64,
    /// Ídem para cada qubit de una compuerta de 2 o más qubits (las más ruidosas).
    pub p2: f64,
    /// Error de lectura: probabilidad de anotar el bit contrario al medido.
    pub readout: f64,
}

impl NoiseModel {
    pub fn is_ideal(&self) -> bool {
        self.p1 <= 0.0 && self.p2 <= 0.0 && self.readout <= 0.0
    }
}

/// Un colapso ya ocurrido: una medición del programa o un click del usuario.
#[derive(Clone, Copy, Debug)]
struct Recorded {
    /// Valor de `ticks` justo antes del colapso.
    tick: u64,
    q: u32,
    /// Resultado físico (a lo que colapsó el estado).
    outcome: u8,
    /// Lo que quedó anotado en el bit clásico (difiere si hubo error de lectura).
    seen: u8,
    reset: bool,
    manual: bool,
}

/// Tope de operaciones de una corrida sin pausas: corta los bucles infinitos.
pub const MAX_TICKS: u64 = 2_000_000_000;

impl Machine {
    pub fn new(program: Arc<Program>, backend: Box<dyn StateBackend>, seed: Option<u64>) -> Self {
        let rng = seed.map(Rng64::new).unwrap_or_else(Rng64::from_entropy);
        let vars = vec![0; program.n_slots];
        Machine { program, backend, pc: 0, clbits: 0, vars, last_line: 0, ops_done: 0, ticks: 0, rng0: rng.clone(), noise: None, noise_rng0: Rng64::new(rng.clone().next_u64()), noise_rng: Rng64::new(rng.clone().next_u64()), noise_events: 0, rng, journal: Vec::new(), forced: Default::default() }
    }

    /// Vuelve todo el estado (cuántico y clásico) al comienzo.
    fn clear(&mut self) {
        self.backend.reset();
        self.pc = 0;
        self.clbits = 0;
        self.vars.iter_mut().for_each(|v| *v = 0);
        self.last_line = 0;
        self.ticks = 0;
        self.noise_events = 0;
    }

    /// Activa (o apaga, con `None`) el modelo de ruido. Cada compuerta es un
    /// lugar donde puede ocurrir un error; mientras el sorteo no saque
    /// ninguno, las compuertas se siguen ejecutando por lotes (ver
    /// [`Machine::exec_batch`]).
    pub fn set_noise(&mut self, noise: Option<NoiseModel>) {
        self.noise = noise.filter(|n| !n.is_ideal());
    }

    pub fn noise(&self) -> Option<NoiseModel> {
        self.noise
    }

    /// Sortea un error de despolarización sobre cada qubit que tocó la
    /// compuerta. Devuelve los que salieron: (qubit, 0 = X · 1 = Y · 2 = Z).
    /// El orden de los sorteos es siempre el mismo, se ejecute de a una
    /// compuerta o por lotes: misma semilla, mismos errores.
    fn draw_errors(&mut self, qubits: &[u32]) -> Vec<(u32, u8)> {
        let Some(noise) = self.noise else { return Vec::new() };
        let p = if qubits.len() == 1 { noise.p1 } else { noise.p2 };
        let mut out = Vec::new();
        if p <= 0.0 {
            return out;
        }
        for &q in qubits {
            if self.noise_rng.next_f64() < p {
                out.push((q, (self.noise_rng.next_u64() % 3) as u8));
            }
        }
        out
    }

    fn apply_errors(&mut self, errors: &[(u32, u8)]) -> Result<(), EngineError> {
        for &(q, pauli) in errors {
            let (name, m) = match pauli {
                0 => ("x", gate_x()),
                1 => ("y", qr2_lang::math::gate_y()),
                _ => ("z", qr2_lang::math::gate_z()),
            };
            self.backend.apply(&OpKind::Gate { name, m, target: q, controls: vec![] })?;
            self.noise_events += 1;
        }
        Ok(())
    }

    fn inject(&mut self, qubits: &[u32]) -> Result<(), EngineError> {
        let errors = self.draw_errors(qubits);
        self.apply_errors(&errors)
    }

    pub fn reset(&mut self) {
        self.clear();
        // Corrida nueva, línea de tiempo nueva.
        self.noise_rng0 = self.noise_rng.clone();
        self.rng0 = self.rng.clone();
        self.journal.clear();
        self.forced.clear();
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
    ///
    /// Llamada desde afuera es un colapso *manual* (el click sobre un qubit en
    /// el IDE): queda anotado para poder reproducirlo al retroceder.
    pub fn measure(&mut self, q: usize, reset: bool) -> Result<u8, EngineError> {
        self.collapse_recorded(q, reset, true)
    }

    /// Colapsa y anota. Si se está repitiendo una corrida y este colapso ya
    /// ocurrió, sale el mismo resultado (pero el generador avanza igual, para
    /// que lo que siga use la misma secuencia).
    fn collapse_recorded(&mut self, q: usize, reset: bool, manual: bool) -> Result<u8, EngineError> {
        let tick = self.ticks;
        let replayed = match self.forced.front() {
            Some(r) if r.tick == tick && r.manual == manual && r.q == q as u32 => self.forced.pop_front(),
            _ => None,
        };
        let draw = self.rng.next_f64();
        let outcome = match replayed {
            Some(r) => r.outcome,
            None => (draw < self.backend.prob_one(q)) as u8,
        };
        self.backend.collapse(q, outcome);
        if reset && outcome == 1 {
            self.backend.apply(&OpKind::Gate { name: "x", m: gate_x(), target: q as u32, controls: vec![] })?;
        }
        self.journal.push(Recorded { tick, q: q as u32, outcome, seen: outcome, reset, manual });
        Ok(outcome)
    }

    /// Recorre la parte **clásica** de la corrida hasta `goal` sin tocar el
    /// estado cuántico (los resultados de las mediciones salen de la
    /// bitácora) y devuelve dónde empezó la última sentencia y dónde quedó
    /// detenido el último breakpoint, ambos estrictamente antes de `goal`.
    fn trace(&self, goal: u64) -> (u64, u64) {
        let ops = &self.program.ops;
        let (mut pc, mut tick, mut clbits, mut vars) = (0usize, 0u64, 0u64, vec![0i64; self.vars.len()]);
        let (mut statement, mut breakpoint, mut group) = (0u64, 0u64, None);
        let mut past = self.journal.iter().filter(|r| !r.manual).peekable();
        while tick < goal && pc < ops.len() {
            let op = &ops[pc];
            if group != Some(op.group) {
                group = Some(op.group);
                statement = tick;
            }
            let mut next = pc + 1;
            if cond_holds(&op.cond, clbits) {
                match &op.kind {
                    OpKind::Measure { c, .. } => {
                        if let Some(r) = past.next_if(|r| r.tick == tick) {
                            clbits = (clbits & !(1u64 << c)) | (r.seen as u64) << c;
                        }
                    }
                    OpKind::Breakpoint { .. } if tick + 1 < goal => breakpoint = tick + 1,
                    OpKind::Flow { .. } | OpKind::Assign { .. } => {
                        // Si fallara acá ya habría fallado en la corrida real.
                        next = classical_step(op, pc, &mut clbits, &mut vars).unwrap_or(next);
                    }
                    _ => {}
                }
            }
            pc = next;
            tick += 1;
        }
        (statement, breakpoint)
    }

    /// Momento (`ticks`) en que empezó la sentencia anterior al punto actual
    /// (o la sentencia en curso, si la máquina quedó detenida a mitad de una).
    pub fn prev_statement(&self) -> u64 {
        self.trace(self.ticks).0
    }

    /// Momento en que la máquina quedó detenida en el breakpoint anterior (0 si no hay).
    pub fn prev_breakpoint(&self) -> u64 {
        self.trace(self.ticks).1
    }

    /// **Viaje en el tiempo**: deja la máquina como estaba cuando llevaba
    /// `target` operaciones ejecutadas (un momento por el que ya pasó).
    ///
    /// Una compuerta se podría deshacer aplicando su inversa, pero una
    /// medición no, y los backends aproximados (MPS truncado, FP16) tampoco
    /// son reversibles. Lo que sí vale para los siete backends es *repetir*:
    /// se vuelve a `|00…0>` y se reejecuta hasta `target`. Lo único que no se
    /// puede recalcular, el resultado de cada colapso, sale de la bitácora:
    /// se fuerza el mismo resultado en lugar de sortearlo. El generador se
    /// rebobina y consume un número por colapso, igual que la primera vez,
    /// así que lo que venga después de `target` sigue la misma secuencia.
    ///
    /// Cuesta tiempo proporcional a `target` y nada de memoria.
    pub fn rewind_to(&mut self, target: u64) -> Result<(), EngineError> {
        let target = target.min(self.ticks);
        let past = std::mem::take(&mut self.journal);
        self.forced = past.into_iter().filter(|r| r.tick < target).collect();
        self.clear();
        self.rng = self.rng0.clone();
        self.noise_rng = self.noise_rng0.clone();
        let result = self.replay(target);
        self.forced.clear();
        result
    }

    fn replay(&mut self, target: u64) -> Result<(), EngineError> {
        while self.ticks < target && !self.finished() {
            // Colapsos manuales hechos mientras la máquina estaba detenida acá.
            while let Some(r) = self.forced.front().copied().filter(|r| r.manual && r.tick == self.ticks) {
                self.collapse_recorded(r.q as usize, r.reset, true)?;
            }
            // Las unitarias van en lote, sin pasarse del próximo colapso pendiente.
            let limit = self.forced.front().map(|r| r.tick).filter(|&t| t > self.ticks).unwrap_or(target).min(target);
            if self.exec_batch((limit - self.ticks) as usize, None)? == 0 {
                self.exec_next()?;
            }
        }
        Ok(())
    }

    /// Ejecuta exactamente una operación del bytecode.
    pub fn exec_next(&mut self) -> Result<Event, EngineError> {
        let program = Arc::clone(&self.program);
        let Some(op) = program.ops.get(self.pc) else { return Ok(Event::Finished) };
        if self.ticks >= MAX_TICKS {
            return Err(EngineError(format!("la corrida superó las {MAX_TICKS} operaciones: probablemente un `while` que nunca termina")));
        }
        let at = self.pc;
        self.pc += 1;
        self.ops_done += 1;
        self.last_line = op.line;
        // Control clásico: la op sólo corre si los bits medidos coinciden.
        if !self.cond_holds(&op.cond) {
            self.ticks += 1;
            return Ok(Event::Advanced);
        }
        if op.is_classical() {
            // Control de flujo y asignaciones: sólo mueven el estado clásico.
            self.pc = classical_step(op, at, &mut self.clbits, &mut self.vars).map_err(|msg| EngineError(format!("línea {}: {msg}", op.line)))?;
            self.ticks += 1;
            return Ok(Event::Advanced);
        }
        let event = self.exec_quantum(op)?;
        self.ticks += 1;
        Ok(event)
    }

    fn exec_quantum(&mut self, op: &qr2_lang::Op) -> Result<Event, EngineError> {
        match &op.kind {
            OpKind::Breakpoint { msg } => Ok(Event::Breakpoint { msg: msg.clone(), line: op.line }),
            OpKind::Measure { q, c, reset } => {
                let mut outcome = self.collapse_recorded(*q as usize, *reset, false)?;
                // Error de lectura: el estado colapsó bien, pero se anota el bit contrario.
                if self.noise.is_some_and(|n| n.readout > 0.0 && self.noise_rng.next_f64() < n.readout) {
                    outcome ^= 1;
                    self.noise_events += 1;
                    if let Some(last) = self.journal.last_mut() {
                        last.seen = outcome;
                    }
                }
                self.clbits = (self.clbits & !(1u64 << c)) | (outcome as u64) << c;
                Ok(Event::Measured { qubit: *q, clbit: *c, outcome })
            }
            unitary => {
                self.backend.apply(unitary)?;
                self.inject(&op.qubits())?;
                Ok(Event::Advanced)
            }
        }
    }

    /// ¿Se cumple el control clásico de la op (o no tiene)?
    fn cond_holds(&self, cond: &Option<Cond>) -> bool {
        cond_holds(cond, self.clbits)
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
    ///
    /// Con ruido: tras cada compuerta del lote se sortean sus errores, igual
    /// que al ejecutar de a una. El lote se corta en la primera compuerta a
    /// la que le tocó un error, que se aplica enseguida. Como casi todas las
    /// compuertas salen limpias, casi todo corre por lotes.
    pub(crate) fn exec_batch(&mut self, max: usize, group: Option<u32>) -> Result<usize, EngineError> {
        let noisy = self.noise.is_some();
        let mut errors: Vec<(u32, u8)> = Vec::new();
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
            if noisy {
                errors = self.draw_errors(&op.qubits());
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
                    if !errors.is_empty() {
                        break;
                    }
                    continue;
                }
            }
            order.push(Ok(end - 1));
            if !errors.is_empty() {
                break;
            }
        }
        let count = end - self.pc;
        if count > 0 {
            let batch: Vec<&OpKind> = order.iter().map(|e| match e {
                Ok(i) => &ops[*i].kind,
                Err(i) => &merged[*i],
            }).collect();
            self.backend.apply_batch(&batch)?;
            self.ops_done += count as u64;
            self.ticks += count as u64;
            self.last_line = ops[end - 1].line;
            self.pc = end;
            self.apply_errors(&errors)?;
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
