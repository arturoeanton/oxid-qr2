// Amplitude spectrum and measurement histogram.
import { $, app } from './state.js';
import { esc } from './editor.js';
import { inOrder } from './runs.js';
import { fitCanvas, phaseColor } from './qubits.js';
import { ink } from './theme.js';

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
  const mono = 'ui-monospace, Menlo, monospace', P = ink();
  if (app.specMode === 'shots') return drawShots(ctx, w, h, mono);
  const f = app.frame;
  if (!f) return;
  const hasSv = f.spectrum.length > 0;
  const wTop = hasSv ? w * 0.66 : w;
  const pad = { l: 34, r: 8, t: 16, b: 30 };
  // --- top-K basis states: height = probability, colour = phase ---
  const top = f.top;
  if (f.n > 64) {
    ctx.fillStyle = P.hint; ctx.textAlign = 'center'; ctx.font = `10px ${mono}`;
    ctx.fillText('Basis states are listed up to 64 qubits', wTop / 2, h / 2);
  }
  const maxP = Math.max(1e-9, ...top.map((t) => t.prob));
  const scale = maxP > 0.5 ? 1 : maxP > 0.1 ? 0.5 : maxP > 0.02 ? 0.1 : Math.max(maxP * 1.2, 1e-6);
  const plotW = wTop - pad.l - pad.r, plotH = h - pad.t - pad.b;
  ctx.strokeStyle = P.grid; ctx.fillStyle = P.axis; ctx.font = `10px ${mono}`; ctx.textAlign = 'right'; ctx.lineWidth = 1;
  for (const frac of [0, 0.5, 1]) {
    const y = pad.t + plotH * (1 - frac);
    ctx.beginPath(); ctx.moveTo(pad.l, y); ctx.lineTo(wTop - pad.r, y); ctx.stroke();
    const pct = scale * frac * 100;
    ctx.fillText(`${pct >= 10 ? pct.toFixed(0) : pct ? pct.toPrecision(2) : 0}%`, pad.l - 4, y + 3);
  }
  const slot = Math.min(150, plotW / Math.max(1, top.length)), bw = Math.min(46, slot), side = (slot - bw) / 2;
  top.forEach((t, i) => {
    const x = pad.l + i * slot + side, bh = Math.min(1, t.prob / scale) * plotH;
    ctx.fillStyle = phaseColor(t.phase, 85, 58);
    ctx.fillRect(x + 1, pad.t + plotH - bh, Math.max(1, bw - 2), bh);
    specHit.push({ x: x - side, w: slot, text: `${basisLabel(t.index)}\n|${basisBits(t.index)}⟩\nP = ${(t.prob * 100).toFixed(3)}%\nphase = ${(t.phase * 180 / Math.PI).toFixed(1)}°` });
    slotLabel(ctx, basisLabel(t.index), x + bw / 2, h - pad.b + 13, slot);
  });
  ctx.fillStyle = P.axis; ctx.textAlign = 'left'; ctx.font = `10px ${mono}`;
  if (top.length) ctx.fillText(`top ${top.length} basis states · colour = phase`, pad.l, h - 4);

  // --- Schmidt spectrum (MPS only) ---
  if (hasSv) {
    const x0 = wTop + 26, pw = w - x0 - 8;
    ctx.strokeStyle = P.grid; ctx.beginPath(); ctx.moveTo(wTop + 8, pad.t - 8); ctx.lineTo(wTop + 8, h - 6); ctx.stroke();
    const sv = f.spectrum, sbw = Math.min(22, pw / sv.length);
    sv.forEach((v, i) => {
      const bh = Math.min(1, v) * plotH;
      ctx.fillStyle = `hsl(${170 + i * 6} 75% ${60 - Math.min(25, i)}%)`;
      ctx.fillRect(x0 + i * sbw + 1, pad.t + plotH - bh, Math.max(1, sbw - 2), bh);
    });
    ctx.fillStyle = P.name; ctx.textAlign = 'left';
    ctx.fillText(`λᵢ of cut ${f.specBond}|${f.specBond + 1}  (χ = ${sv.length})`, x0, pad.t - 4);
    const S = f.bonds[f.specBond * 2] ?? 0;
    ctx.fillStyle = P.axis; ctx.fillText(`S = ${S.toFixed(3)} bits`, x0, h - 4);
  }
}

/** A label under a bar, cut to the room it has (10px monospace: 6 px a letter). */
function slotLabel(ctx, text, x, y, room) {
  const P = ink();
  const fits = Math.floor((room - 4) / 6.05);
  if (fits < Math.min(3, text.length)) return;
  ctx.fillStyle = P.name; ctx.textAlign = 'center';
  ctx.fillText(text.length > fits ? `${text.slice(0, fits - 1)}…` : text, x, y);
}

/** The registers that can be drawn; with several, also all of them together. */
function drawnRegister() {
  const regs = (app.compiled?.cregs || []).filter((r) => r.name !== '_reset');
  const choice = $('spec-reg'), names = regs.map((r) => r.name).join();
  if (choice.dataset.names !== names) {
    choice.dataset.names = names;
    choice.replaceChildren(...regs.map((r) => new Option(r.name, r.name)), ...(regs.length > 1 ? [new Option('all registers', '*')] : []));
    choice.hidden = regs.length < 2;
    // The widest, or all of them when they are single bits.
    const widest = [...regs].sort((a, b) => b.size - a.size)[0];
    choice.value = regs.length > 1 && widest.size === 1 ? '*' : widest?.name || '';
  }
  return choice.value === '*' ? { all: true } : regs.find((r) => r.name === choice.value);
}

/** Histogram of what the runs measured. */
function drawShots(ctx, w, h, mono) {
  const P = ink();
  const pad = { l: 34, r: 10, t: 16, b: 28 };
  const plotW = w - pad.l - pad.r, plotH = h - pad.t - pad.b;
  ctx.font = `10px ${mono}`;
  const reg = drawnRegister(), { total, seen } = app.runs;
  if (!reg || !total) {
    ctx.fillStyle = P.hint; ctx.textAlign = 'center';
    ctx.fillText(reg ? `Press ${$('btn-many').textContent} to run the program many times and see what it measures` : 'The program declares no creg', w / 2, h / 2);
    return;
  }
  const counts = new Map();
  for (const { cregs, count } of seen.values()) {
    const y = reg.all ? inOrder(cregs).map(([k, v]) => `${k}=${v}`).join(' ') : cregs[reg.name];
    if (y != null) counts.set(y, (counts.get(y) || 0) + count);
  }
  let maxC = 0;
  for (const c of counts.values()) maxC = Math.max(maxC, c);
  ctx.strokeStyle = P.grid; ctx.lineWidth = 1; ctx.textAlign = 'right';
  for (const frac of [0, 0.5, 1]) {
    const y = pad.t + plotH * (1 - frac), pct = 100 * frac * maxC / total;
    ctx.beginPath(); ctx.moveTo(pad.l, y); ctx.lineTo(w - pad.r, y); ctx.stroke();
    ctx.fillStyle = P.axis; ctx.fillText(`${pct >= 10 ? pct.toFixed(0) : pct ? pct.toPrecision(2) : 0}%`, pad.l - 4, y + 3);
  }
  // A register is drawn over all its values; combinations, in order if they fit and else the most frequent.
  const M = reg.all ? Math.min(counts.size, 64) : 2 ** reg.size;
  const shown = reg.all ? [...counts].sort(counts.size > 16 ? (a, b) => b[1] - a[1] : ([a], [b]) => (a < b ? -1 : 1)).slice(0, 64) : [...counts];
  const slot = plotW / M, bw = Math.max(3, Math.min(40, slot - 2));
  // The number and its bits, if both fit under every bar; else the bits, else the number.
  const name = [(y) => withBits(y, reg.size), (y) => bitsOf(y, reg.size), String].find((f) => reg.all || f(M - 1).length * 6.05 + 4 <= slot) || String;
  shown.forEach(([y, c], i) => {
    const x = pad.l + ((reg.all ? i : Number(y)) + 0.5) * slot, bh = (c / maxC) * plotH, p = c / total;
    ctx.fillStyle = P.now; ctx.fillRect(x - bw / 2, pad.t + plotH - bh, bw, bh);
    const error = 100 * Math.sqrt(p * (1 - p) / total);   // one standard deviation
    specHit.push({ x: x - Math.max(5, bw / 2), w: Math.max(10, bw), text: `${reg.all ? y : `${reg.name} = ${withBits(y, reg.size)}\n${reg.name} / 2^${reg.size} = ${(y / M).toFixed(6)}`}\n${c} of ${total} runs (${(100 * p).toFixed(2)} ± ${error.toFixed(2)} %)` });
    if (reg.all || M <= 32) slotLabel(ctx, reg.all ? y : name(y), x, h - 14, slot);
  });
  ctx.fillStyle = P.axis;
  if (!reg.all && M > 32) { ctx.textAlign = 'left'; ctx.fillText('0', pad.l, h - 14); ctx.textAlign = 'right'; ctx.fillText(`2^${reg.size}`, w - pad.r, h - 14); }
  ctx.textAlign = 'center';
  const left = counts.size - shown.length;
  ctx.fillText(`${total.toLocaleString('en')} runs · ${reg.all ? 'all registers' : `register ${reg.name}`}${left ? ` · ${left} rarer outcomes not drawn` : ''}`, w / 2, h - 3);
}

const bitsOf = (v, size) => BigInt(v).toString(2).padStart(size, '0');
/** A measured number with its bits, `3 (11)`, while they are few enough to read. */
const withBits = (v, size) => (size > 1 && size <= 16 ? `${v} (${bitsOf(v, size)})` : String(v));
/** What a run measured, in words: `c = 3 (11)   d = 0`. */
export function cregText(cregs) {
  const size = new Map((app.compiled?.cregs || []).map((r) => [r.name, r.size]));
  return Object.entries(cregs).map(([k, v]) => `${k} = ${withBits(v, size.get(k) || 1)}`).join('   ');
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
      const [value, ...bits] = withBits(v, r.size).split(' ');
      return `${esc(r.name)} = <b>${value}</b> ${bits.join('')}`.trimEnd();
    }).join(' · '));
  }
  // Run-time `int` variables (long arrays are cut short).
  if (app.vars.length) {
    parts.push('int: ' + app.vars.map((v) => `${esc(v.name)} = <b>${v.values ? `[${v.values.slice(0, 12).join(', ')}${v.values.length > 12 ? ', …' : ''}]` : v.value}</b>`).join(' · '));
  }
  el.innerHTML = parts.join('   ');
  el.title = el.textContent;
}
