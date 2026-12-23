// The circuit diagram.
import { $, app, saveFile, timeToDraw, count } from './state.js';
import { showDoc } from './editor.js';
import { drawQubits, fitCanvas } from './qubits.js';
import { drawSpectrum } from './spectrum.js';
import { PAPER, SvgPen } from './svg.js';
import { ink } from './theme.js';
import { log } from './log.js';

// ─────────────────────────────────────────────────────────────────────────
// Circuit diagram
// ─────────────────────────────────────────────────────────────────────────
//
// The server sends the program as it was written (a `qft` is one box). Here
// it is only arranged in columns and painted: what has run, the current
// statement and what is left. The link with the execution is the `group`
// (statement) of every bytecode operation, which arrives run-length encoded.
const CIRC = { colW: 46, rowH: 30, gutter: 78, top: 10 };

export function layoutCircuit(ev) {
  const src = ev.circuit;
  const n = ev.qubits.length;
  const next = new Array(n + 1).fill(0);   // next free column per wire (the last one is the classical rail)
  const items = src.items.map((it) => {
    const wires = [...it.c, ...it.t];
    let lo = 0, hi = n;
    const full = it.k === 'breakpoint' || it.k === 'flow' || it.k === 'assign';   // these cross every wire
    if (!full) { lo = Math.min(...wires); hi = it.k === 'measure' ? n : Math.max(...wires); }
    let col = 0;
    for (let w = lo; w <= hi; w++) col = Math.max(col, next[w]);
    for (let w = lo; w <= hi; w++) next[w] = col + 1;
    return { ...it, col, lo, hi };
  });
  // Runs [group, how many] → cumulative starts, to look up the group of a pc.
  const starts = [], groups = [];
  for (let i = 0, pc = 0; i < src.groups.length; i += 2) { starts.push(pc); groups.push(src.groups[i]); pc += src.groups[i + 1]; }
  app.circ = { items, n, cols: Math.max(1, ...next), starts, groups, total: src.total, shown: -2 };
  $('circ-space').style.width = `${CIRC.gutter + app.circ.cols * CIRC.colW + 24}px`;
  $('circ-space').style.height = `${CIRC.top + (n + 1) * CIRC.rowH + 12}px`;
  $('circ-scroll').scrollLeft = 0;
  $('circ-info').textContent = src.total > items.length ? `first ${items.length} of ${src.total} operations` : `${count(items.length, 'operation')} · ${count(app.circ.cols, 'column')}`;
}
/** Statement about to be executed (Infinity if the program has finished). */
function currentGroup() {
  const c = app.circ, f = app.frame;
  if (!c || !f) return -1;
  if (f.pc >= f.total) return Infinity;
  let lo = 0, hi = c.starts.length - 1;
  while (lo < hi) { const mid = (lo + hi + 1) >> 1; if (c.starts[mid] <= f.pc) lo = mid; else hi = mid - 1; }
  return c.groups[lo] ?? -1;
}
function drawCircuit() {
  const fit = fitCanvas($('cv-circ'));
  if (!fit) return;
  const { ctx, w, h } = fit;
  ctx.clearRect(0, 0, w, h);
  const c = app.circ;
  const mono = 'ui-monospace, Menlo, monospace';
  if (!c || !app.compiled) {
    ctx.fillStyle = ink().hint; ctx.font = `13px ${mono}`; ctx.textAlign = 'center';
    ctx.fillText(app.compileError ? `Line ${app.compileError.line} has an error: the circuit comes back when it is fixed` : 'Compile a program to see its circuit', w / 2, h / 2);
    return;
  }
  const sc = $('circ-scroll'), { colW, gutter } = CIRC;
  const cur = currentGroup();
  // Follow the execution: bring the first box of the current statement into view.
  if (cur !== c.shown) {
    c.shown = cur;
    const it = c.items.find((i) => i.g === cur);
    if (it && $('chk-circ-follow').checked) {
      const x = it.col * colW;
      if (x < sc.scrollLeft || x + colW > sc.scrollLeft + sc.clientWidth - gutter) sc.scrollLeft = Math.max(0, x - (sc.clientWidth - gutter) / 3);
    }
  }
  paintCircuit(ctx, w, h, sc.scrollLeft, sc.scrollTop, cur, ink());
}
/** The whole diagram as an SVG file, in black on white. */
export function circuitAsSvg() {
  const c = app.circ, w = CIRC.gutter + c.cols * CIRC.colW + 8, h = CIRC.top + (c.n + 1) * CIRC.rowH + 4;
  const pen = new SvgPen(w, h);
  paintCircuit(pen, w, h, 0, 0, -1, PAPER);
  return String(pen);
}
export function saveCircuit() {
  const c = app.circ;
  if (!app.compiled || !c) return log('info', 'circuit', 'There is no circuit to save: the program does not compile.');
  saveFile(`${app.docs[0].name.replace(/\.[^.]*$/, '')}.circuit.svg`, circuitAsSvg(), 'image/svg+xml');
  if (c.total > c.items.length) log('info', 'circuit', `The drawing has the first ${c.items.length} of ${c.total} operations.`);
}
/** Draws on a canvas or on an `SvgPen` with the colours `P`; `cur` is the statement about to run (-1: none has run). */
function paintCircuit(ctx, w, h, sx, sy, cur, P) {
  const c = app.circ, { colW, rowH, gutter, top } = CIRC, mono = 'ui-monospace, Menlo, monospace', paper = ctx instanceof SvgPen;
  const X = (col) => gutter + col * colW + colW / 2 - sx, Y = (wire) => top + wire * rowH + rowH / 2 - sy;
  const labels = app.compiled.qubits;

  // Wires: one per qubit and, at the bottom, the classical rail (double line).
  ctx.lineWidth = 1;
  for (let q = 0; q <= c.n; q++) {
    const y = Math.round(Y(q)) + 0.5;
    if (y < -rowH || y > h + rowH) continue;
    ctx.strokeStyle = q === c.n ? P.rail : P.wire;
    ctx.beginPath(); ctx.moveTo(gutter, y); ctx.lineTo(w, y);
    if (q === c.n) { ctx.moveTo(gutter, y + 3); ctx.lineTo(w, y + 3); }
    ctx.stroke();
  }

  ctx.save();
  ctx.beginPath(); ctx.rect(gutter, 0, w - gutter, h); ctx.clip();
  ctx.textAlign = 'center'; ctx.textBaseline = 'middle';
  for (const it of c.items) {
    const x = X(it.col);
    if (x < gutter - colW || x > w + colW) continue;
    const done = it.g < cur, now = it.g === cur;
    const ink = now ? P.now : done ? P.done : P.todo;
    const fill = now ? P.nowFill : done ? P.doneFill : P.todoFill;
    ctx.strokeStyle = ink; ctx.fillStyle = ink; ctx.lineWidth = now ? 1.6 : 1;
    if (it.k === 'breakpoint') {
      ctx.setLineDash([3, 4]); ctx.strokeStyle = now ? P.now : done ? P.bpDone : P.bpTodo;
      ctx.beginPath(); ctx.moveTo(x, Y(0) - rowH / 2 + 2); ctx.lineTo(x, Y(c.n) + 6); ctx.stroke();
      ctx.setLineDash([]);
      ctx.fillStyle = ctx.strokeStyle; ctx.font = `10px ${mono}`; if (!paper) ctx.fillText('⏸', x, Y(0) - rowH / 2 + 6);
      continue;
    }
    if (it.k === 'flow' || it.k === 'assign') {
      // Control flow: a line from side to side with its text set vertically.
      // Assignment: the same, resting on the classical rail.
      const flow = it.k === 'flow', tone = flow ? (now ? P.flowNow : done ? P.flowDone : P.flowTodo) : (now ? P.setNow : done ? P.setDone : P.setTodo);
      ctx.strokeStyle = tone; ctx.fillStyle = tone; ctx.lineWidth = flow ? 2 : 1;
      const y0 = Y(0) - rowH / 2 + 2, y1 = Y(c.n) + 6;
      ctx.beginPath(); ctx.moveTo(x - 9, y0); ctx.lineTo(x - 9, y1);
      if (flow) { const tip = it.l.startsWith('end') ? -5 : 5; ctx.moveTo(x - 9, y0); ctx.lineTo(x - 9 + tip, y0); ctx.moveTo(x - 9, y1); ctx.lineTo(x - 9 + tip, y1); }
      ctx.stroke();
      ctx.save(); ctx.translate(x + 3, (y0 + y1) / 2); ctx.rotate(-Math.PI / 2); ctx.font = `10px ${mono}`;
      ctx.fillText(it.l, 0, 0, y1 - y0 - 4); ctx.restore();
      continue;
    }
    // Vertical line joining controls and targets (or the measured qubit and the classical rail).
    if (it.hi > it.lo) {
      ctx.beginPath(); ctx.moveTo(x, Y(it.lo)); ctx.lineTo(x, Y(it.hi)); ctx.stroke();
      if (it.k === 'measure') { ctx.beginPath(); ctx.moveTo(x + 3, Y(it.lo)); ctx.lineTo(x + 3, Y(it.hi)); ctx.stroke(); }
    }
    for (const q of it.c) { ctx.beginPath(); ctx.arc(x, Y(q), 3.5, 0, 7); ctx.fill(); }
    const box = (y0, y1, text, vertical) => {
      const bw = colW - 12, bh = y1 - y0;
      ctx.fillStyle = fill; ctx.fillRect(x - bw / 2, y0, bw, bh); ctx.strokeRect(x - bw / 2 + 0.5, y0 + 0.5, bw - 1, bh - 1);
      ctx.fillStyle = ink;
      ctx.font = `${text.length > 3 ? 9 : 11}px ${mono}`;
      if (vertical) { ctx.save(); ctx.translate(x, (y0 + y1) / 2); ctx.rotate(-Math.PI / 2); ctx.fillText(text, 0, 0, bh - 6); ctx.restore(); }
      else ctx.fillText(text, x, (y0 + y1) / 2 + 0.5, bw - 4);
    };
    if (it.k === 'swap') {
      for (const q of it.t) { const y = Y(q); ctx.beginPath(); ctx.moveTo(x - 5, y - 5); ctx.lineTo(x + 5, y + 5); ctx.moveTo(x + 5, y - 5); ctx.lineTo(x - 5, y + 5); ctx.stroke(); }
    } else if (it.k === 'measure') {
      box(Y(it.t[0]) - 10, Y(it.t[0]) + 10, 'M');
      ctx.beginPath(); ctx.moveTo(x - 4, Y(c.n) - 6); ctx.lineTo(x + 1.5, Y(c.n)); ctx.lineTo(x + 7, Y(c.n) - 6); ctx.stroke();
    } else if (it.k === 'block') {
      const y0 = Y(Math.min(...it.t)) - 11, y1 = Y(Math.max(...it.t)) + 11;
      box(y0, y1, it.l, y1 - y0 > 60 && it.l.length > 4);
    } else if (it.l === 'x' && it.c.length) {
      const y = Y(it.t[0]);                 // CNOT / Toffoli: the usual ⊕
      ctx.fillStyle = fill; ctx.beginPath(); ctx.arc(x, y, 8, 0, 7); ctx.fill(); ctx.stroke();
      ctx.beginPath(); ctx.moveTo(x - 8, y); ctx.lineTo(x + 8, y); ctx.moveTo(x, y - 8); ctx.lineTo(x, y + 8); ctx.stroke();
    } else {
      box(Y(it.t[0]) - 10, Y(it.t[0]) + 10, it.l.toUpperCase());
    }
    if (it.if) { ctx.fillStyle = P.flowNow; ctx.font = `9px ${mono}`; ctx.fillText('if', x, Y(it.lo) - 15); }
  }
  ctx.restore();

  // Margin with the qubit names: it stays put while the diagram scrolls.
  ctx.fillStyle = P.margin; ctx.fillRect(0, 0, gutter - 2, h);
  ctx.textAlign = 'right'; ctx.textBaseline = 'middle'; ctx.font = `10px ${mono}`;
  for (let q = 0; q <= c.n; q++) {
    const y = Y(q);
    if (y < -rowH || y > h + rowH) continue;
    ctx.fillStyle = q === c.n ? P.railLabel : P.label;
    ctx.fillText(q === c.n ? 'classical' : labels[q] || `q${q}`, gutter - 8, y, gutter - 12);
  }
}
/** Diagram item under the mouse (coordinates relative to the panel). */
export function circuitItemAt(x, y) {
  const c = app.circ;
  if (!c || !app.compiled || x < CIRC.gutter) return null;
  const sc = $('circ-scroll');
  const col = Math.floor((x - CIRC.gutter + sc.scrollLeft) / CIRC.colW);
  const wire = Math.floor((y - CIRC.top + sc.scrollTop) / CIRC.rowH);
  return c.items.find((it) => it.col === col && wire >= it.lo && wire <= it.hi) || null;
}
/** Takes the editor to a line of the program and highlights it for a moment. */
export function revealLine(line) {
  if (app.doc !== 0) showDoc(0);
  const el = app.lineEls[line - 1];
  if (!el) return;
  Dock.open('editor');
  const box = $('editor').getBoundingClientRect(), r = el.getBoundingClientRect();
  $('editor').scrollTop += r.top - box.top - box.height / 2;
  el.classList.add('peek');
  setTimeout(() => el.classList.remove('peek'), 1400);
}

export function tick(time) {
  requestAnimationFrame(tick);   // first: a drawing that fails must not stop the others
  if (!timeToDraw(time)) return;
  if (Dock.isOpen('circuit')) drawCircuit();
  if (Dock.isOpen('qubits')) drawQubits(time);
  if (app.out === 'spectrum' && Dock.isOpen('output')) drawSpectrum();
}
