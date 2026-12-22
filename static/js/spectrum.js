// Amplitude spectrum and measurement histogram.
import { $, app } from './state.js';
import { esc } from './editor.js';
import { fitCanvas, phaseColor } from './qubits.js';

// ─────────────────────────────────────────────────────────────────────────
// Amplitude spectrum / singular values / measurement histogram
// ─────────────────────────────────────────────────────────────────────────
/** Labels a basis index by register: `cnt=64 work=7`. */
function basisLabel(index) {
  const regs = (app.compiled?.qregs || []).filter((r) => !r.ancilla);
  const val = (r) => (index >> BigInt(r.start)) & ((1n << BigInt(r.size)) - 1n);
  if (regs.length === 1) return `|${val(regs[0])}⟩`;
  return regs.map((r) => `${r.name}=${val(r)}`).join(' ');
}
function basisBits(index) {
  const n = app.frame?.n || 1;
  return index.toString(2).padStart(n, '0');
}
export let specHit = [];

export function drawSpectrum() {
  const fit = fitCanvas($('cv-spec'));
  if (!fit) return;
  const { ctx, w, h } = fit;
  ctx.clearRect(0, 0, w, h);
  specHit = [];
  const mono = 'ui-monospace, Menlo, monospace';
  if (app.specMode === 'shots') return drawShots(ctx, w, h, mono);
  const f = app.frame;
  if (!f) return;
  const hasSv = f.spectrum.length > 0;
  const wTop = hasSv ? w * 0.66 : w;
  const pad = { l: 34, r: 8, t: 16, b: 30 };
  // --- top-K basis states: height = probability, colour = phase ---
  const top = f.top;
  const maxP = Math.max(1e-9, ...top.map((t) => t.prob));
  const scale = maxP > 0.5 ? 1 : maxP > 0.1 ? 0.5 : maxP > 0.02 ? 0.1 : Math.max(maxP * 1.2, 1e-6);
  const plotW = wTop - pad.l - pad.r, plotH = h - pad.t - pad.b;
  ctx.strokeStyle = '#1f2937'; ctx.fillStyle = '#56657a'; ctx.font = `10px ${mono}`; ctx.textAlign = 'right'; ctx.lineWidth = 1;
  for (const frac of [0, 0.5, 1]) {
    const y = pad.t + plotH * (1 - frac);
    ctx.beginPath(); ctx.moveTo(pad.l, y); ctx.lineTo(wTop - pad.r, y); ctx.stroke();
    const pct = scale * frac * 100;
    ctx.fillText(`${pct >= 10 ? pct.toFixed(0) : pct ? pct.toPrecision(2) : 0}%`, pad.l - 4, y + 3);
  }
  const bw = Math.min(46, plotW / Math.max(1, top.length));
  top.forEach((t, i) => {
    const x = pad.l + i * bw, bh = Math.min(1, t.prob / scale) * plotH;
    ctx.fillStyle = phaseColor(t.phase, 85, 58);
    ctx.fillRect(x + 1, pad.t + plotH - bh, Math.max(1, bw - 2), bh);
    specHit.push({ x, w: bw, text: `${basisLabel(t.index)}\n|${basisBits(t.index)}⟩\nP = ${(t.prob * 100).toFixed(3)}%\nphase = ${(t.phase * 180 / Math.PI).toFixed(1)}°` });
    if (bw >= 30 || top.length <= 8) {
      ctx.fillStyle = '#9fb0c3'; ctx.textAlign = 'center'; ctx.font = `10px ${mono}`;
      const lab = basisLabel(t.index);
      ctx.fillText(lab.length > 12 ? lab.slice(0, 11) + '…' : lab, x + bw / 2, h - pad.b + 13);
    }
  });
  ctx.fillStyle = '#56657a'; ctx.textAlign = 'left'; ctx.font = `10px ${mono}`;
  ctx.fillText(`top ${top.length} basis states · colour = phase`, pad.l, h - 4);

  // --- Schmidt spectrum (MPS only) ---
  if (hasSv) {
    const x0 = wTop + 26, pw = w - x0 - 8;
    ctx.strokeStyle = '#1f2937'; ctx.beginPath(); ctx.moveTo(wTop + 8, pad.t - 8); ctx.lineTo(wTop + 8, h - 6); ctx.stroke();
    const sv = f.spectrum, sbw = Math.min(22, pw / sv.length);
    sv.forEach((v, i) => {
      const bh = Math.min(1, v) * plotH;
      ctx.fillStyle = `hsl(${170 + i * 6} 75% ${60 - Math.min(25, i)}%)`;
      ctx.fillRect(x0 + i * sbw + 1, pad.t + plotH - bh, Math.max(1, sbw - 2), bh);
    });
    ctx.fillStyle = '#9fb0c3'; ctx.textAlign = 'left';
    ctx.fillText(`λᵢ of cut ${f.specBond}|${f.specBond + 1}  (χ = ${sv.length})`, x0, pad.t - 4);
    const S = f.bonds[f.specBond * 2] ?? 0;
    ctx.fillStyle = '#56657a'; ctx.fillText(`S = ${S.toFixed(3)} bits`, x0, h - 4);
  }
}

/** Histogram of the values of one creg over the runs. */
function drawShots(ctx, w, h, mono) {
  const pad = { l: 30, r: 10, t: 16, b: 28 };
  const plotW = w - pad.l - pad.r, plotH = h - pad.t - pad.b;
  ctx.font = `10px ${mono}`;
  // The widest classical register of the program is the one plotted.
  const reg = [...(app.compiled?.cregs || [])].sort((a, b) => b.size - a.size)[0];
  if (!reg || !app.shots.length) {
    ctx.fillStyle = '#7b8794'; ctx.textAlign = 'center';
    ctx.fillText(reg ? 'Run the program several times: the measurement histogram builds up here' : 'The program declares no creg', w / 2, h / 2);
    return;
  }
  const M = 2 ** reg.size;
  const xOf = (y) => pad.l + ((Number(y) + 0.5) / M) * plotW;
  ctx.strokeStyle = '#1f2937'; ctx.lineWidth = 1;
  ctx.beginPath(); ctx.moveTo(pad.l, pad.t + plotH); ctx.lineTo(w - pad.r, pad.t + plotH); ctx.stroke();
  const counts = new Map();
  for (const s of app.shots) { const y = s[reg.name]; if (y != null) counts.set(y, (counts.get(y) || 0) + 1); }
  const maxC = Math.max(...counts.values());
  const bw = Math.max(3, Math.min(40, plotW / M - 2));
  for (const [y, c] of counts) {
    const x = xOf(y), bh = (c / maxC) * plotH;
    ctx.fillStyle = '#37e0c8'; ctx.fillRect(x - bw / 2, pad.t + plotH - bh, bw, bh);
    specHit.push({ x: x - Math.max(5, bw / 2), w: Math.max(10, bw), text: `${reg.name} = ${y}\n${reg.name} / 2^${reg.size} = ${(y / M).toFixed(6)}\n${c} of ${app.shots.length} runs (${(c / app.shots.length * 100).toFixed(1)}%)` });
    if (M <= 16) { ctx.fillStyle = '#9fb0c3'; ctx.textAlign = 'center'; ctx.fillText(String(y), x, h - 14); }
  }
  ctx.fillStyle = '#56657a';
  if (M > 16) { ctx.textAlign = 'left'; ctx.fillText('0', pad.l, h - 14); ctx.textAlign = 'right'; ctx.fillText(`2^${reg.size}`, w - pad.r, h - 14); }
  ctx.textAlign = 'center';
  ctx.fillText(`${app.shots.length} runs · register ${reg.name}`, w / 2, h - 3);
}

export function cregValues(clbits) {
  const out = {};
  for (const r of app.compiled?.cregs || []) {
    // Past 53 bits a number is not exact: like the server, those go as text.
    const v = (clbits >> BigInt(r.start)) & ((1n << BigInt(r.size)) - 1n);
    out[r.name] = v <= Number.MAX_SAFE_INTEGER ? Number(v) : String(v);
  }
  return out;
}
export function renderCregs(f = app.frame) {
  const el = $('creg-line');
  const regs = (app.compiled?.cregs || []).filter((r) => r.name !== '_reset');
  const parts = [];
  if (regs.length && f) {
    parts.push('creg: ' + regs.map((r) => {
      const v = (f.clbits >> BigInt(r.start)) & ((1n << BigInt(r.size)) - 1n);
      const bits = r.size <= 16 ? ` (${v.toString(2).padStart(r.size, '0')})` : '';
      return `${esc(r.name)} = <b>${v}</b>${bits}`;
    }).join(' · '));
  }
  // Run-time `int` variables (long arrays are cut short).
  if (app.vars.length) {
    parts.push('int: ' + app.vars.map((v) => `${esc(v.name)} = <b>${v.values ? `[${v.values.slice(0, 12).join(', ')}${v.values.length > 12 ? ', …' : ''}]` : v.value}</b>`).join(' · '));
  }
  el.innerHTML = parts.join('   ');
  el.title = el.textContent;
}
