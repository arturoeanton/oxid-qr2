// Protocolo binario de telemetría: decodifica los frames del motor.

// ─────────────────────────────────────────────────────────────────────────
// Protocolo binario de telemetría (ver qr2-engine/src/telemetry.rs)
// ─────────────────────────────────────────────────────────────────────────
const MAGIC = 0x32525851; // "QXR2"
const STATES = ['idle', 'running', 'paused', 'finished'];
export const STATE_LABEL = { idle: 'ready', running: 'running', paused: 'paused', finished: 'finished', off: 'disconnected' };

export function decodeFrame(buf) {
  const dv = new DataView(buf);
  if (buf.byteLength < 48 || dv.getUint32(0, true) !== MAGIC || dv.getUint8(4) !== 1) return null;
  const n = dv.getUint16(8, true), k = dv.getUint16(10, true), b = dv.getUint16(12, true), s = dv.getUint16(14, true);
  const f = {
    backend: dv.getUint8(6),
    state: STATES[dv.getUint8(7)] || 'idle',
    n, pc: dv.getUint32(16, true), total: dv.getUint32(20, true), line: dv.getUint32(24, true),
    fidelity: dv.getFloat32(28, true),
    clbits: dv.getBigUint64(32, true),
    norm: dv.getFloat32(40, true),
    specBond: dv.getUint16(44, true),
    nClbits: dv.getUint16(46, true),
  };
  let off = 48;
  // N × 5 f32: p1, x, y, φ, pureza — leídos sin copiar desde el ArrayBuffer.
  f.qubits = new Float32Array(buf, off, n * 5);
  off += n * 20;
  f.top = [];
  for (let i = 0; i < k; i++, off += 16) {
    f.top.push({ index: dv.getBigUint64(off, true), prob: dv.getFloat32(off + 8, true), phase: dv.getFloat32(off + 12, true) });
  }
  f.bonds = new Float32Array(buf, off, b * 2);
  off += b * 8;
  f.spectrum = new Float32Array(buf, off, s);
  return f;
}
