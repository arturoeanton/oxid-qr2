// El visor de qubits (canvas 2D).
import { $, TAU, app } from './state.js';

// ─────────────────────────────────────────────────────────────────────────
// Visor de qubits (canvas 2D HiDPI, 60 FPS con interpolación)
// ─────────────────────────────────────────────────────────────────────────
/** Rueda de fase: rojo = +1, verde = +i, cian = −1, violeta = −i. */
function phaseHue(phi) {
  const d = ((phi * 180 / Math.PI) % 360 + 360) % 360;
  if (d < 90) return d * 120 / 90;
  if (d < 180) return 120 + (d - 90) * 60 / 90;
  return d; // 180→cian, 270→violeta, 360→rojo
}
export const phaseColor = (phi, sat = 90, light = 60) => `hsl(${phaseHue(phi).toFixed(0)} ${sat}% ${light}%)`;

export function fitCanvas(cv) {
  const r = cv.parentElement.getBoundingClientRect();
  if (r.width < 2 || r.height < 2) return null; // panel colapsado
  const dpr = window.devicePixelRatio || 1;
  const w = Math.max(1, Math.round(r.width * dpr)), h = Math.max(1, Math.round(r.height * dpr));
  if (cv.width !== w || cv.height !== h) { cv.width = w; cv.height = h; }
  const ctx = cv.getContext('2d');
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  return { ctx, w: r.width, h: r.height };
}

/** Grilla que maximiza el tamaño de celda para n qubits en un área w×h. */
function gridLayout(n, w, h) {
  let best = { cols: 1, rows: n, size: 0 };
  for (let cols = 1; cols <= n; cols++) {
    const rows = Math.ceil(n / cols);
    const size = Math.min(w / cols, h / rows / 1.18);
    if (size > best.size) best = { cols, rows, size };
  }
  const cw = w / best.cols, ch = Math.min(h / best.rows, best.size * 1.18 + 14);
  const oy = (h - ch * best.rows) / 2;
  return { ...best, cw, ch, oy };
}
let layout = null;

export function drawQubits(time) {
  const fit = fitCanvas($('cv-qubits'));
  if (!fit) return;
  const { ctx, w, h } = fit;
  ctx.clearRect(0, 0, w, h);
  const f = app.frame;
  if (!f || !f.n) {
    ctx.fillStyle = '#7b8794'; ctx.font = '13px ui-monospace, Menlo, monospace'; ctx.textAlign = 'center';
    ctx.fillText('Compile a program to see its qubits', w / 2, h / 2);
    layout = null;
    return;
  }
  const n = f.n;
  // Interpolación exponencial hacia el frame objetivo: movimiento suave a 60 FPS
  // aunque la telemetría llegue a 30 Hz o de a saltos.
  if (app.disp.length !== n * 5) app.disp = Array.from(f.qubits);
  for (let i = 0; i < n * 5; i++) {
    if (i % 5 === 3) { // la fase interpola por el camino angular más corto
      let d = f.qubits[i] - app.disp[i];
      d = ((d + Math.PI) % TAU + TAU) % TAU - Math.PI;
      app.disp[i] += d * 0.25;
    } else app.disp[i] += (f.qubits[i] - app.disp[i]) * 0.25;
  }
  const L = layout = gridLayout(n, w, h);
  const R = Math.max(5, Math.min(L.cw, L.ch / 1.18) * 0.36);
  const labels = app.compiled?.qubits || [];
  const pulse = 0.5 + 0.5 * Math.sin(time / 420);
  const showText = R >= 16;

  // Puentes de entropía (sólo MPS): grosor ∝ S_k del corte k | k+1.
  for (let k = 0; k + 1 < n && k * 2 < f.bonds.length; k++) {
    const S = f.bonds[k * 2];
    if (S < 0.01) continue;
    const [x0, y0] = cellCenter(L, k), [x1, y1] = cellCenter(L, k + 1);
    ctx.strokeStyle = `rgba(55, 224, 200, ${Math.min(0.85, 0.25 + S * 0.3)})`;
    ctx.lineWidth = Math.min(R * 0.5, 1 + S * 2.5);
    ctx.beginPath();
    if (Math.abs(y0 - y1) < 1) { ctx.moveTo(x0 + R, y0); ctx.lineTo(x1 - R, y1); }
    else { ctx.moveTo(x0 + R, y0); ctx.lineTo(x0 + L.cw / 2, y0); ctx.moveTo(x1 - L.cw / 2, y1); ctx.lineTo(x1 - R, y1); }
    ctx.stroke();
  }

  for (let k = 0; k < n; k++) {
    const [cx, cy] = cellCenter(L, k);
    const p1 = app.disp[k * 5], x = app.disp[k * 5 + 1], y = app.disp[k * 5 + 2], phi = app.disp[k * 5 + 3], pur = app.disp[k * 5 + 4];
    const z = 1 - 2 * p1;
    const ent = Math.max(0, Math.min(1, (1 - pur) * 2)); // 0 = puro, 1 = máximamente entrelazado

    // Halo pulsante de entrelazamiento.
    if (ent > 0.02) {
      const g = ctx.createRadialGradient(cx, cy, R * 0.55, cx, cy, R * (1.35 + 0.18 * pulse));
      g.addColorStop(0, 'rgba(180,140,255,0)');
      g.addColorStop(0.55, `rgba(180,140,255,${(0.16 + 0.30 * pulse) * ent})`);
      g.addColorStop(1, 'rgba(180,140,255,0)');
      ctx.fillStyle = g; ctx.beginPath(); ctx.arc(cx, cy, R * 1.6, 0, TAU); ctx.fill();
    }
    // Esfera.
    const sg = ctx.createRadialGradient(cx - R * 0.3, cy - R * 0.35, R * 0.1, cx, cy, R);
    sg.addColorStop(0, '#1a2433'); sg.addColorStop(1, '#0b1018');
    ctx.fillStyle = sg; ctx.beginPath(); ctx.arc(cx, cy, R, 0, TAU); ctx.fill();
    ctx.strokeStyle = k === app.hover ? '#37e0c8' : '#2b3848'; ctx.lineWidth = k === app.hover ? 1.6 : 1; ctx.stroke();
    // Ecuador (elipse) y eje: le dan lectura 2.5D.
    ctx.strokeStyle = '#223041'; ctx.lineWidth = 1;
    ctx.beginPath(); ctx.ellipse(cx, cy, R, R * 0.3, 0, 0, TAU); ctx.stroke();
    ctx.beginPath(); ctx.moveTo(cx, cy - R); ctx.lineTo(cx, cy + R); ctx.stroke();

    // Aguja: proyección oblicua del vector de Bloch (z arriba, y a la derecha, x hacia el observador).
    const sx = cx + R * (0.94 * y - 0.34 * x);
    const sy = cy + R * (-0.95 * z + 0.3 * x + 0.1 * y);
    const eq = Math.min(1, Math.hypot(x, y));        // componente ecuatorial: cuánta "fase" hay para colorear
    const len = Math.min(1, Math.hypot(x, y, z));
    const color = `hsl(${phaseHue(phi).toFixed(0)} ${Math.round(92 * eq)}% ${Math.round(88 - 28 * eq)}%)`;
    if (len > 0.02) {
      ctx.strokeStyle = color; ctx.lineWidth = Math.max(1.5, R * 0.09); ctx.lineCap = 'round';
      ctx.shadowColor = color; ctx.shadowBlur = R * 0.35 * len;
      ctx.beginPath(); ctx.moveTo(cx, cy); ctx.lineTo(sx, sy); ctx.stroke();
      ctx.fillStyle = color; ctx.beginPath(); ctx.arc(sx, sy, Math.max(2, R * 0.11), 0, TAU); ctx.fill();
      ctx.shadowBlur = 0;
    }
    ctx.fillStyle = '#56657a'; ctx.beginPath(); ctx.arc(cx, cy, Math.max(1.2, R * 0.05), 0, TAU); ctx.fill();

    // Anillo de probabilidad: arco proporcional a P(|1>).
    if (p1 > 0.003) {
      ctx.strokeStyle = '#ffb454'; ctx.lineWidth = Math.max(1.5, R * 0.07); ctx.lineCap = 'butt';
      ctx.beginPath(); ctx.arc(cx, cy, R + Math.max(2.5, R * 0.1), -Math.PI / 2, -Math.PI / 2 + TAU * Math.min(1, p1)); ctx.stroke();
    }
    // Etiquetas.
    if (showText) {
      ctx.textAlign = 'center'; ctx.font = `${Math.min(12, Math.max(9, R * 0.3))}px ui-monospace, Menlo, monospace`;
      ctx.fillStyle = labels[k]?.startsWith('anc[') ? '#8291a1' : '#9fb0c3';
      ctx.fillText(labels[k] || `q${k}`, cx, cy - R - Math.max(7, R * 0.2));
      if (R >= 24) { ctx.fillStyle = '#6b7a8c'; ctx.fillText(`P₁ ${(p1 * 100).toFixed(1)}%`, cx, cy + R + Math.max(15, R * 0.42)); }
    }
  }
}
function cellCenter(L, k) {
  return [(k % L.cols + 0.5) * L.cw, L.oy + (Math.floor(k / L.cols) + 0.5) * L.ch];
}
export function qubitAt(ev) {
  if (!layout || !app.frame) return -1;
  const r = $('cv-qubits').getBoundingClientRect();
  const col = Math.floor((ev.clientX - r.left) / layout.cw), row = Math.floor((ev.clientY - r.top - layout.oy) / layout.ch);
  const k = row * layout.cols + col;
  return col >= 0 && col < layout.cols && row >= 0 && k < app.frame.n ? k : -1;
}
