//! # qr2-engine — motores de simulación cuántica
//!
//! Tres backends detrás de un mismo trait [`StateBackend`]:
//!
//! | Backend | Representación | Memoria | Para qué |
//! |---------|----------------|---------|----------|
//! | [`CpuSoaBackend`] | statevector denso SoA `f32` | `8·2^n` bytes | circuitos exactos de compuertas puras |
//! | [`HybridOracleBackend`] | ídem + `mod_mul` como permutación | ídem | Shor sobre RSA real en segundos |
//! | [`MpsSvdBackend`] | Matrix Product State + SVD | `O(n·χ²)` | 50–64+ qubits poco entrelazados |
//!
//! El frontend nunca ve el estado: sólo recibe un [`telemetry::Snapshot`]
//! (matriz de densidad reducida por qubit + top-K de estados) empaquetado en
//! un frame binario. Ese mismo frame es el que en la Fase 2 viajará por UDP a
//! un ESP32, y el trait es el punto de enchufe para un backend distribuido.

pub mod camps;
pub mod clifford;
pub mod fp16;
pub mod kernels;
pub mod machine;
#[cfg(target_os = "macos")]
pub mod metal;
pub mod mps;
pub mod pauli;
pub mod rng;
pub mod shots;
pub mod soa;
pub mod telemetry;

pub use camps::CampsBackend;
pub use clifford::CliffordTableauBackend;
pub use fp16::BlockFp16Backend;
#[cfg(target_os = "macos")]
pub use metal::MetalZeroCopyBackend;
pub use machine::{create_backend, estimate_bytes, metal_available, EngineConfig, Event, Machine, NoiseModel};
pub use mps::MpsSvdBackend;
pub use shots::{run_shots, ShotsReport};
pub use soa::{CpuSoaBackend, HybridOracleBackend};
pub use telemetry::{BasisEntry, BondInfo, QubitTelemetry, Snapshot};

use qr2_lang::math::C64;
use qr2_lang::OpKind;

#[derive(Clone, Debug, PartialEq)]
pub struct EngineError(pub String);

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for EngineError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum BackendKind {
    ExactSoa = 0,
    HybridOracle = 1,
    Mps = 2,
    Metal = 3,
    BlockFp16 = 4,
    Clifford = 5,
    Camps = 6,
}

/// Contrato mínimo que debe cumplir un motor de estado cuántico.
///
/// Está pensado para la Fase 2: un backend distribuido (chunks del
/// statevector repartidos por Thunderbolt entre dos Macs) o uno out-of-core
/// sólo necesita implementar estos métodos; el ejecutor ([`Machine`]), el
/// protocolo de telemetría y el frontend no cambian.
pub trait StateBackend: Send {
    fn kind(&self) -> BackendKind;
    fn num_qubits(&self) -> usize;
    /// Vuelve a `|00…0>`.
    fn reset(&mut self);
    /// Aplica una operación **unitaria** del bytecode.
    fn apply(&mut self, op: &OpKind) -> Result<(), EngineError>;
    /// Aplica varias unitarias seguidas. El backend puede aprovechar el lote:
    /// cache-blocking por tiles (CPU), un único `MTLCommandBuffer` (Metal),
    /// una sola descompresión por bloque (BlockFp16).
    fn apply_batch(&mut self, ops: &[&OpKind]) -> Result<(), EngineError> {
        for op in ops {
            self.apply(op)?;
        }
        Ok(())
    }
    /// Probabilidad marginal de medir `|1>` en el qubit `q`.
    fn prob_one(&mut self, q: usize) -> f64;
    /// Proyecta el qubit `q` sobre `outcome` y renormaliza (colapso de la función de onda).
    fn collapse(&mut self, q: usize, outcome: u8);
    /// Observables para la UI, sin copiar el estado completo.
    fn snapshot(&mut self, top_k: usize) -> Snapshot;
    fn norm_sqr(&mut self) -> f64;
    /// Amplitud `<basis|ψ>` (para tests y verificación).
    fn amplitude(&mut self, basis: u64) -> C64;
    /// Sortea estados de la base según `|amplitud|²`, uno por cada número de
    /// `draws` (uniformes en [0, 1), **ordenados**). No modifica el estado.
    /// `None` si este backend no puede hacerlo sin colapsar.
    fn sample_basis(&mut self, _draws: &[f64]) -> Option<Vec<u64>> {
        None
    }
    fn memory_bytes(&self) -> usize;
}

/// Fija la cantidad de hilos de cómputo. Sólo tiene efecto antes del primer uso.
pub fn set_threads(n: usize) {
    let _ = rayon::ThreadPoolBuilder::new().num_threads(n.max(1)).build_global();
}

/// Crea el pool de hilos ahora, para que su costo (único por proceso) no se
/// mezcle con el de la primera compuerta.
pub fn warm_up() {
    rayon::broadcast(|_| ());
}
