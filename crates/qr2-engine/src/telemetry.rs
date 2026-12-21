//! Telemetría: observables por qubit y **protocolo binario** de frames.
//!
//! ## Qué se mide
//! Para cada qubit `k` se calcula su matriz de densidad reducida exacta
//! `ρ_k = Tr_{≠k} |ψ><ψ|` (traza parcial sobre todos los demás qubits) y de
//! ella el vector de Bloch:
//!
//! ```text
//!   ρ_k = ½ (I + x·X + y·Y + z·Z)
//!   z = ρ00 − ρ11        x = 2·Re(ρ10)        y = 2·Im(ρ10)
//!   pureza  P = Tr(ρ²) = ½ (1 + x² + y² + z²)  ∈ [0.5, 1]
//! ```
//!
//! * `P = 1`  → el qubit está en un estado puro propio (separable del resto).
//! * `P = ½`  → vector de Bloch nulo: el qubit está *máximamente entrelazado*;
//!   toda su información vive en correlaciones con otros qubits.
//!
//! (Nota de signo: con `Y = [[0,−i],[i,0]]` se cumple `ρ01 = (x − i·y)/2`, por
//! eso `y` sale de `ρ10 = conj(ρ01)`. Así `|+i> = (|0>+i|1>)/√2` da `y = +1`.)
//!
//! ## Frame binario v1 (little-endian)
//!
//! ```text
//! HEADER — 48 bytes
//!   off  tipo  campo
//!    0   u32   magic = 0x32525851  (bytes "QXR2")
//!    4   u8    versión = 1
//!    5   u8    tipo de frame = 1 (telemetría)
//!    6   u8    backend (0 = SoA exacto, 1 = híbrido, 2 = MPS)
//!    7   u8    estado de ejecución (0 idle, 1 corriendo, 2 pausa, 3 terminado)
//!    8   u16   N  = cantidad de qubits
//!   10   u16   K  = entradas del top-K
//!   12   u16   B  = cantidad de enlaces (bonds) MPS  (0 si no es MPS)
//!   14   u16   S  = cantidad de valores singulares enviados
//!   16   u32   pc (operación actual)
//!   20   u32   total de operaciones
//!   24   u32   línea de fuente activa
//!   28   f32   fidelidad acumulada (1.0 si el backend es exacto)
//!   32   u64   bits clásicos (creg), bit i = clbit i
//!   40   f32   norma² del estado
//!   44   u16   bond al que pertenece el espectro de valores singulares
//!   46   u16   cantidad de bits clásicos
//! QUBITS — N × 20 bytes   (5 × f32)
//!   p1, x, y, φ = atan2(y, x), pureza        (z = 1 − 2·p1)
//! TOP-K — K × 16 bytes
//!   u64 índice de base, f32 probabilidad, f32 fase (rad)
//! BONDS — B × 8 bytes
//!   f32 entropía de von Neumann S_k (bits), f32 dimensión de enlace χ_k
//! SINGULAR VALUES — S × 4 bytes
//!   f32 λ_i (ordenados de mayor a menor)
//! ```
//!
//! Todas las secciones empiezan en offsets múltiplos de 4, así que en JS se
//! leen con `Float32Array` directo sobre el `ArrayBuffer`. `HEADER + QUBITS`
//! para 64 qubits pesa 1328 bytes: entra en **un único datagrama UDP**
//! (MTU 1500), que es exactamente lo que consumirá el ESP32 de la Fase 2 para
//! pintar los LEDs WS2812B (matiz = φ, brillo = pureza).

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
    /// Construye la telemetría desde las sumas crudas de la traza parcial:
    /// `p0 = ρ00`, `p1 = ρ11`, `(re10, im10) = ρ10` (sin normalizar).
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

/// Un estado de la base computacional con peso relevante.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BasisEntry {
    pub index: u64,
    pub prob: f32,
    pub phase: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BondInfo {
    /// Entropía de entrelazamiento de von Neumann del corte, en bits.
    pub entropy: f32,
    /// Dimensión de enlace χ (cantidad de valores singulares retenidos).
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

/// Metadatos de ejecución que acompañan al snapshot en el frame.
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

/// Destino de frames de telemetría. El WebSocket del IDE es uno; en la Fase 2
/// el ESP32 es otro que consume *exactamente los mismos bytes*.
pub trait TelemetrySink: Send {
    fn send_frame(&mut self, frame: &[u8]);
}

/// Sink UDP crudo (Fase 2: ESP32 + LEDs). Envía sólo `HEADER + QUBITS`, que
/// para N ≤ 64 siempre entra en un datagrama.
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
        // El datagrama recortado no lleva top-K / bonds / espectro.
        pkt[10..16].fill(0);
        let _ = self.socket.send_to(&pkt, self.target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_del_frame() {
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
        // |+i>: y = +1, fase = +π/2, pureza 1
        let y = f32::from_le_bytes(f[48 + 8..48 + 12].try_into().unwrap());
        let phi = f32::from_le_bytes(f[48 + 12..48 + 16].try_into().unwrap());
        let purity = f32::from_le_bytes(f[48 + 16..48 + 20].try_into().unwrap());
        assert!((y - 1.0).abs() < 1e-6 && (phi - std::f32::consts::FRAC_PI_2).abs() < 1e-6 && (purity - 1.0).abs() < 1e-6);
        assert_eq!(u64::from_le_bytes(f[32..40].try_into().unwrap()), 0b101);
    }
}
