//! Telemetry: per-qubit observables and the **binary frame protocol**.
//!
//! ## What is measured
//! For each qubit `k` we compute its exact reduced density matrix
//! `ρ_k = Tr_{≠k} |ψ><ψ|` (partial trace over all the other qubits) and, from
//! it, the Bloch vector:
//!
//! ```text
//!   ρ_k = ½ (I + x·X + y·Y + z·Z)
//!   z = ρ00 − ρ11        x = 2·Re(ρ10)        y = 2·Im(ρ10)
//!   purity  P = Tr(ρ²) = ½ (1 + x² + y² + z²)  ∈ [0.5, 1]
//! ```
//!
//! * `P = 1`  → the qubit is in a pure state of its own (separable from the rest).
//! * `P = ½`  → null Bloch vector: the qubit is *maximally entangled*; all of
//!   its information lives in correlations with other qubits.
//!
//! (Sign note: with `Y = [[0,−i],[i,0]]` we have `ρ01 = (x − i·y)/2`, which is
//! why `y` comes from `ρ10 = conj(ρ01)`. Thus `|+i> = (|0>+i|1>)/√2` gives `y = +1`.)
//!
//! ## Binary frame v1 (little-endian)
//!
//! ```text
//! HEADER — 48 bytes
//!   off  type  field
//!    0   u32   magic = 0x32525851  (bytes "QXR2")
//!    4   u8    version = 1
//!    5   u8    frame type = 1 (telemetry)
//!    6   u8    backend (0 = exact SoA, 1 = hybrid, 2 = MPS)
//!    7   u8    run state (0 idle, 1 running, 2 paused, 3 finished)
//!    8   u16   N  = number of qubits
//!   10   u16   K  = top-K entries
//!   12   u16   B  = number of MPS bonds  (0 if not MPS)
//!   14   u16   S  = number of singular values sent
//!   16   u32   pc (current operation)
//!   20   u32   total operations
//!   24   u32   active source line
//!   28   f32   accumulated fidelity (1.0 if the backend is exact)
//!   32   u64   classical bits (creg), bit i = clbit i
//!   40   f32   norm² of the state
//!   44   u16   bond the singular value spectrum belongs to
//!   46   u16   number of classical bits
//! QUBITS — N × 20 bytes   (5 × f32)
//!   p1, x, y, φ = atan2(y, x), purity        (z = 1 − 2·p1)
//! TOP-K — K × 16 bytes
//!   u64 basis index, f32 probability, f32 phase (rad)
//! BONDS — B × 8 bytes
//!   f32 von Neumann entropy S_k (bits), f32 bond dimension χ_k
//! SINGULAR VALUES — S × 4 bytes
//!   f32 λ_i (sorted from largest to smallest)
//! ```
//!
//! Every section starts at an offset that is a multiple of 4, so JS reads them
//! with a `Float32Array` directly over the `ArrayBuffer`. `HEADER + QUBITS`
//! for 64 qubits takes 1328 bytes: it fits in **a single UDP datagram**
//! (MTU 1500), which is exactly what the Phase 2 ESP32 will consume to
//! drive the WS2812B LEDs (hue = φ, brightness = purity).

pub const FRAME_MAGIC: u32 = 0x3252_5851;
pub const FRAME_VERSION: u8 = 1;
pub const HEADER_BYTES: usize = 48;
pub const QUBIT_BYTES: usize = 20;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct QubitTelemetry {
    pub p1: f32,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub purity: f32,
}

impl QubitTelemetry {
    /// Builds the telemetry from the raw sums of the partial trace:
    /// `p0 = ρ00`, `p1 = ρ11`, `(re10, im10) = ρ10` (not normalized).
    pub fn from_rho(p0: f64, p1: f64, re10: f64, im10: f64) -> Self {
        let n = (p0 + p1).max(1e-300);
        let (x, y, z) = (2.0 * re10 / n, 2.0 * im10 / n, (p0 - p1) / n);
        QubitTelemetry {
            p1: (p1 / n) as f32,
            x: x as f32,
            y: y as f32,
            z: z as f32,
            purity: (0.5 * (1.0 + x * x + y * y + z * z)).clamp(0.5, 1.0) as f32,
        }
    }
    pub fn phase(&self) -> f32 {
        self.y.atan2(self.x)
    }
}

/// A computational basis state with significant weight.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BasisEntry {
    pub index: u64,
    pub prob: f32,
    pub phase: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BondInfo {
    /// Von Neumann entanglement entropy of the cut, in bits.
    pub entropy: f32,
    /// Bond dimension χ (number of singular values kept).
    pub chi: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub qubits: Vec<QubitTelemetry>,
    pub top: Vec<BasisEntry>,
    pub bonds: Vec<BondInfo>,
    pub spectrum: Vec<f32>,
    pub spectrum_bond: u16,
    pub fidelity: f32,
    pub norm_sqr: f32,
}

/// Execution metadata that accompanies the snapshot in the frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameMeta {
    pub backend: u8,
    pub run_state: u8,
    pub pc: u32,
    pub total_ops: u32,
    pub line: u32,
    pub clbits: u64,
    pub n_clbits: u16,
}

pub fn encode_frame(meta: &FrameMeta, s: &Snapshot) -> Vec<u8> {
    let cap = HEADER_BYTES + s.qubits.len() * QUBIT_BYTES + s.top.len() * 16 + s.bonds.len() * 8 + s.spectrum.len() * 4;
    let mut b = Vec::with_capacity(cap);
    b.extend_from_slice(&FRAME_MAGIC.to_le_bytes());
    b.push(FRAME_VERSION);
    b.push(1);
    b.push(meta.backend);
    b.push(meta.run_state);
    b.extend_from_slice(&(s.qubits.len() as u16).to_le_bytes());
    b.extend_from_slice(&(s.top.len() as u16).to_le_bytes());
    b.extend_from_slice(&(s.bonds.len() as u16).to_le_bytes());
    b.extend_from_slice(&(s.spectrum.len() as u16).to_le_bytes());
    b.extend_from_slice(&meta.pc.to_le_bytes());
    b.extend_from_slice(&meta.total_ops.to_le_bytes());
    b.extend_from_slice(&meta.line.to_le_bytes());
    b.extend_from_slice(&s.fidelity.to_le_bytes());
    b.extend_from_slice(&meta.clbits.to_le_bytes());
    b.extend_from_slice(&s.norm_sqr.to_le_bytes());
    b.extend_from_slice(&s.spectrum_bond.to_le_bytes());
    b.extend_from_slice(&meta.n_clbits.to_le_bytes());
    debug_assert_eq!(b.len(), HEADER_BYTES);
    for q in &s.qubits {
        for v in [q.p1, q.x, q.y, q.phase(), q.purity] {
            b.extend_from_slice(&v.to_le_bytes());
        }
    }
    for t in &s.top {
        b.extend_from_slice(&t.index.to_le_bytes());
        b.extend_from_slice(&t.prob.to_le_bytes());
        b.extend_from_slice(&t.phase.to_le_bytes());
    }
    for bond in &s.bonds {
        b.extend_from_slice(&bond.entropy.to_le_bytes());
        b.extend_from_slice(&(bond.chi as f32).to_le_bytes());
    }
    for v in &s.spectrum {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b
}

/// Destination for telemetry frames. The IDE's WebSocket is one; in Phase 2
/// the ESP32 is another, consuming *exactly the same bytes*.
pub trait TelemetrySink: Send {
    fn send_frame(&mut self, frame: &[u8]);
}

/// Raw UDP sink (Phase 2: ESP32 + LEDs). Sends only `HEADER + QUBITS`, which
/// for N ≤ 64 always fits in one datagram.
pub struct UdpSink {
    socket: std::net::UdpSocket,
    target: std::net::SocketAddr,
}

impl UdpSink {
    pub fn connect(target: &str) -> std::io::Result<Self> {
        let target: std::net::SocketAddr =
            target.parse().map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{e}")))?;
        let socket = std::net::UdpSocket::bind("0.0.0.0:0")?;
        Ok(UdpSink { socket, target })
    }
}

impl TelemetrySink for UdpSink {
    fn send_frame(&mut self, frame: &[u8]) {
        if frame.len() < HEADER_BYTES {
            return;
        }
        let n = u16::from_le_bytes([frame[8], frame[9]]) as usize;
        let end = (HEADER_BYTES + n * QUBIT_BYTES).min(frame.len());
        let mut pkt = frame[..end].to_vec();
        // The trimmed datagram carries no top-K / bonds / spectrum.
        pkt[10..16].fill(0);
        let _ = self.socket.send_to(&pkt, self.target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_layout() {
        let s = Snapshot {
            qubits: vec![QubitTelemetry::from_rho(0.5, 0.5, 0.0, 0.5); 3],
            top: vec![BasisEntry { index: 5, prob: 0.25, phase: 1.0 }],
            bonds: vec![BondInfo { entropy: 1.0, chi: 2 }; 2],
            spectrum: vec![0.7, 0.7],
            spectrum_bond: 1,
            fidelity: 1.0,
            norm_sqr: 1.0,
        };
        let meta = FrameMeta { backend: 2, run_state: 2, pc: 7, total_ops: 9, line: 4, clbits: 0b101, n_clbits: 3 };
        let f = encode_frame(&meta, &s);
        assert_eq!(f.len(), 48 + 3 * 20 + 16 + 16 + 8);
        assert_eq!(&f[0..4], b"QXR2");
        assert_eq!(u16::from_le_bytes([f[8], f[9]]), 3);
        // |+i>: y = +1, phase = +π/2, purity 1
        let y = f32::from_le_bytes(f[48 + 8..48 + 12].try_into().unwrap());
        let phi = f32::from_le_bytes(f[48 + 12..48 + 16].try_into().unwrap());
        let purity = f32::from_le_bytes(f[48 + 16..48 + 20].try_into().unwrap());
        assert!((y - 1.0).abs() < 1e-6 && (phi - std::f32::consts::FRAC_PI_2).abs() < 1e-6 && (purity - 1.0).abs() < 1e-6);
        assert_eq!(u64::from_le_bytes(f[32..40].try_into().unwrap()), 0b101);
    }
}
