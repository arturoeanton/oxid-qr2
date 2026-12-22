//! Muchas corridas baratas.
//!
//! Repetir un programa K veces no tiene por qué costar K simulaciones:
//!
//! * **Muestreo** — si no hay ruido y todas las mediciones están al final,
//!   el estado justo antes de medir es siempre el mismo. Se simula UNA vez y
//!   se sortean K resultados de su distribución de probabilidades (regla de
//!   Born). El costo extra es una pasada sobre las amplitudes.
//!
//! * **Trayectorias en paralelo** — con ruido, mediciones intermedias o
//!   control de flujo cada corrida es distinta de verdad. Pero son
//!   independientes entre sí, así que se reparten entre los núcleos: cada
//!   hilo tiene su propio estado y su propio generador.
//!
//! Las dos estrategias producen la misma estadística que el bucle ingenuo
//! (lo verifican los tests); sólo cambia cuánto tardan.

use crate::machine::{create_backend, estimate_bytes, EngineConfig, Machine, NoiseModel};
use crate::rng::Rng64;
use crate::{BackendKind, EngineError};
use qr2_lang::{OpKind, Program};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Resultado de un lote de corridas.
#[derive(Clone, Debug)]
pub struct ShotsReport {
    /// Bits clásicos al final de la corrida (como entero) → cuántas veces salió.
    pub counts: BTreeMap<u64, u64>,
    /// `"sampled"` o `"trajectories"`.
    pub strategy: &'static str,
    /// Hilos usados.
    pub threads: usize,
    /// Errores de ruido inyectados, sumados sobre todas las corridas.
    pub noise_events: u64,
}

/// Índice de la primera medición si el programa se puede muestrear: nada de
/// control clásico y, desde la primera medición, sólo mediciones simples.
pub fn terminal_measurements(program: &Program) -> Option<usize> {
    let ops = &program.ops;
    if ops.iter().any(|o| o.is_classical() || o.cond.is_some()) {
        return None;
    }
    let first = ops.iter().position(|o| matches!(o.kind, OpKind::Measure { .. }))?;
    ops[first..].iter().all(|o| matches!(o.kind, OpKind::Measure { reset: false, .. } | OpKind::Breakpoint { .. })).then_some(first)
}

/// Corre el programa `shots` veces y cuenta los resultados clásicos.
///
/// `max_threads = 0` usa todos los núcleos (acotado por la memoria: cada hilo
/// necesita su propio estado, y `ram_budget` es el total permitido).
pub fn run_shots(program: &Arc<Program>, kind: BackendKind, cfg: &EngineConfig, noise: Option<NoiseModel>, seed: u64, shots: u64, max_threads: usize, ram_budget: u64) -> Result<ShotsReport, EngineError> {
    let noise = noise.filter(|n| !n.is_ideal());
    if noise.is_none() {
        if let Some(first) = terminal_measurements(program) {
            if let Some(report) = crate::sized_for(program.n_qubits, || sampled(program, kind, cfg, seed, shots, first))? {
                return Ok(report);
            }
        }
    }
    // ¿Cuántos estados entran en memoria a la vez? Los estados grandes ya usan
    // todos los núcleos por dentro: ahí conviene una sola trayectoria por vez.
    let bytes = estimate_bytes(kind, program.n_qubits, cfg).max(1);
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    let mut threads = if max_threads == 0 { cores } else { max_threads.min(cores) };
    threads = threads.min((ram_budget / bytes).max(1) as usize).min(shots.max(1) as usize);
    if bytes > (8 << 20) || kind == BackendKind::Metal {
        threads = 1;
    }
    let mut seeds = Rng64::new(seed);
    let plan: Vec<(u64, u64)> = (0..threads as u64).map(|t| (shots / threads as u64 + u64::from(t < shots % threads as u64), seeds.next_u64())).collect();
    let run = |(count, seed): (u64, u64)| -> Result<(BTreeMap<u64, u64>, u64), EngineError> {
        let backend = create_backend(kind, program.n_qubits, cfg)?;
        let mut m = Machine::new(Arc::clone(program), backend, Some(seed));
        m.set_noise(noise);
        let (mut counts, mut events) = (BTreeMap::new(), 0);
        for _ in 0..count {
            m.reset();
            m.run_to_end()?;
            *counts.entry(m.clbits).or_default() += 1;
            events += m.noise_events;
        }
        Ok((counts, events))
    };
    let parts: Vec<_> = if threads == 1 {
        vec![run(plan[0])]
    } else {
        std::thread::scope(|scope| {
            let handles: Vec<_> = plan.iter().map(|&p| scope.spawn(move || run(p))).collect();
            handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err(EngineError("una trayectoria terminó con pánico".into())))).collect()
        })
    };
    let (mut counts, mut noise_events) = (BTreeMap::new(), 0);
    for part in parts {
        let (c, e) = part?;
        noise_events += e;
        for (k, v) in c {
            *counts.entry(k).or_default() += v;
        }
    }
    Ok(ShotsReport { counts, strategy: "trajectories", threads, noise_events })
}

/// Una simulación + K sorteos. `None` si el backend no sabe muestrear.
fn sampled(program: &Arc<Program>, kind: BackendKind, cfg: &EngineConfig, seed: u64, shots: u64, first: usize) -> Result<Option<ShotsReport>, EngineError> {
    let backend = create_backend(kind, program.n_qubits, cfg)?;
    let mut m = Machine::new(Arc::clone(program), backend, Some(seed));
    while m.pc < first {
        if m.exec_batch(first - m.pc, None)? == 0 {
            m.exec_next()?;
        }
    }
    let mut rng = Rng64::new(seed ^ 0x5EED_5A3B_1E00_0001);
    let mut draws: Vec<f64> = (0..shots).map(|_| rng.next_f64()).collect();
    draws.sort_by(|a, b| a.total_cmp(b));
    let Some(states) = m.backend.sample_basis(&draws) else { return Ok(None) };
    // Cada medición copia un qubit a su bit clásico.
    let wiring: Vec<(u32, u32)> = program.ops[first..].iter().filter_map(|o| if let OpKind::Measure { q, c, .. } = o.kind { Some((q, c)) } else { None }).collect();
    let mut counts = BTreeMap::new();
    for basis in states {
        let bits = wiring.iter().fold(0u64, |acc, &(q, c)| (acc & !(1u64 << c)) | (((basis >> q) & 1) << c));
        *counts.entry(bits).or_default() += 1;
    }
    Ok(Some(ShotsReport { counts, strategy: "sampled", threads: 1, noise_events: 0 }))
}
