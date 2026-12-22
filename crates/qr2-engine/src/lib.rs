//! # qr2-engine — quantum simulation engines
//!
//! Three backends behind a single trait, [`StateBackend`]:
//!
//! | Backend | Representation | Memory | Intended for |
//! |---------|----------------|---------|----------|
//! | [`CpuSoaBackend`] | dense SoA `f32` statevector | `8·2^n` bytes | exact circuits of pure gates |
//! | [`HybridOracleBackend`] | same + `mod_mul` as a permutation | same | Shor on real RSA in seconds |
//! | [`MpsSvdBackend`] | Matrix Product State + SVD | `O(n·χ²)` | 50–64+ weakly entangled qubits |
//!
//! The frontend never sees the state: it only receives a [`telemetry::Snapshot`]
//! (reduced density matrix per qubit + top-K states) packed into a binary
//! frame. That same frame is the one that will travel over UDP to an ESP32 in
//! Phase 2, and the trait is the plug-in point for a distributed backend.

pub mod camps;
pub mod clifford;
pub mod fp16;
pub mod frames;
pub mod kernels;
pub mod machine;
#[cfg(target_os = "macos")]
pub mod metal;
pub mod mps;
pub mod pairs;
pub mod pauli;
pub mod rng;
pub mod shots;
pub(crate) mod simd;
pub mod soa;
pub mod sweep;
pub mod telemetry;

pub use camps::CampsBackend;
pub use clifford::CliffordTableauBackend;
pub use fp16::BlockFp16Backend;
pub use frames::run_frames;
#[cfg(target_os = "macos")]
pub use metal::MetalZeroCopyBackend;
pub use machine::{create_backend, estimate_bytes, metal_available, EngineConfig, Event, Machine, NoiseModel};
pub use mps::MpsSvdBackend;
pub use shots::{terminal_measurements, run_shots, run_shots_unless, run_shots_sites, ShotsReport, SiteNoise};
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

/// Minimal contract a quantum state engine must fulfil.
///
/// Designed with Phase 2 in mind: a distributed backend (statevector chunks
/// split over Thunderbolt between two Macs) or an out-of-core one only needs
/// to implement these methods; the executor ([`Machine`]), the telemetry
/// protocol and the frontend do not change.
pub trait StateBackend: Send {
    fn kind(&self) -> BackendKind;
    fn num_qubits(&self) -> usize;
    /// Returns to `|00…0>`.
    fn reset(&mut self);
    /// Applies a **unitary** bytecode operation.
    fn apply(&mut self, op: &OpKind) -> Result<(), EngineError>;
    /// Applies several unitaries in a row. The backend can take advantage of the
    /// batch: tile-based cache blocking (CPU), a single `MTLCommandBuffer` (Metal),
    /// a single decompression per block (BlockFp16).
    fn apply_batch(&mut self, ops: &[&OpKind]) -> Result<(), EngineError> {
        for op in ops {
            self.apply(op)?;
        }
        Ok(())
    }
    /// Marginal probability of measuring `|1>` on qubit `q`.
    fn prob_one(&mut self, q: usize) -> f64;
    /// Projects qubit `q` onto `outcome` and renormalizes (wavefunction collapse).
    fn collapse(&mut self, q: usize, outcome: u8);
    /// Observables for the UI, without copying the full state.
    fn snapshot(&mut self, top_k: usize) -> Snapshot;
    fn norm_sqr(&mut self) -> f64;
    /// Amplitude `<basis|ψ>` (for tests and verification).
    fn amplitude(&mut self, basis: u64) -> C64;
    /// Draws basis states according to `|amplitude|²`, one for each number in
    /// `draws` (uniform in [0, 1), **sorted**). Does not modify the state.
    /// `None` if this backend cannot do it without collapsing.
    fn sample_basis(&mut self, _draws: &[f64]) -> Option<Vec<u64>> {
        None
    }
    fn memory_bytes(&self) -> usize;
}

/// Sets the number of compute threads. Only takes effect before first use.
pub fn set_threads(n: usize) {
    // Beyond the cores more threads only get in each other's way, and the
    // system refuses to create thousands of them.
    let _ = rayon::ThreadPoolBuilder::new().num_threads(n.clamp(1, 256)).build_global();
}

/// Runs `f` with the number of threads that suits a state of `n_qubits`.
///
/// On small states each gate lasts tens of microseconds: waking up all the
/// threads (and waiting for the efficiency cores) costs more than the work
/// itself. Measured on an M4 (4 fast cores + 6 slow ones) with a random
/// circuit of depth 20:
///
/// | qubits | 1 thread | 2 threads | 4 threads | all |
/// |-------:|-------:|--------:|--------:|------:|
/// | 16     | 8.4 ms | 5.1 ms  | 6.3 ms  | 8.3 ms |
/// | 18     | 35 ms  | 22 ms   | 19 ms   | 22 ms  |
/// | 22     | 645 ms | 405 ms  | 270–430 ms | 230–390 ms |
///
/// Hence: 15–16 qubits → 2 threads, 17–19 → 4, and from 20 upwards the global
/// pool with all the cores. If the global pool is already small (`--threads`),
/// it is respected.
pub fn sized_for<R: Send>(n_qubits: usize, f: impl FnOnce() -> R + Send) -> R {
    use std::sync::OnceLock;
    static TWO: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    static FOUR: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    let (slot, want) = match n_qubits {
        15..=16 => (&TWO, 2),
        17..=19 => (&FOUR, 4),
        _ => return f(),
    };
    if rayon::current_num_threads() <= want {
        return f();
    }
    match slot.get_or_init(|| rayon::ThreadPoolBuilder::new().num_threads(want).build().ok()) {
        Some(pool) => pool.install(f),
        None => f(),
    }
}

/// Creates the thread pool now, so that its cost (once per process) does not
/// get mixed up with that of the first gate.
pub fn warm_up() {
    rayon::broadcast(|_| ());
}
