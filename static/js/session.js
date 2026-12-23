// The session with the server: WebSocket, commands and events.
import { goToError, offerFix } from './typing.js';
import { $, app, fmtBytes, fmtMs, fmtRate, wake } from './state.js';
import { STATE_LABEL, decodeFrame } from './protocol.js';
import { renderRam, renderTelemetry } from './engine.js';
import { markLines, renderParams, showDoc, syncDocs } from './editor.js';
import { findPanel, mountPanels, post, stopPanels, toPanels, unmountPanels } from './panel.js';
import { cregText, cregValues, renderCregs } from './spectrum.js';
import { layoutCircuit } from './circuit.js';
import { log, logRun, say, showOutput } from './log.js';
import { lessonDone } from './projects.js';
import { addRuns, clearRuns } from './runs.js';

// ─────────────────────────────────────────────────────────────────────────
// WebSocket
// ─────────────────────────────────────────────────────────────────────────
export function connect() {
  const ws = new WebSocket(`${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/ws`);
  ws.binaryType = 'arraybuffer';
  ws.onopen = () => {
    app.ws = ws; app.everConnected = true; app.dirty = true;
    setState('idle'); setOffline(false);
    // After an interruption the server knows nothing about what is on screen.
    if (app.docs[0].text) send(compileCmd());
  };
  // A short interruption (reload, server restart) does not deserve a banner: wait a moment.
  ws.onclose = () => { app.ws = null; dropWaiting(); setState('off'); setOffline(true); setTimeout(connect, 1200); };
  ws.onmessage = (ev) => {
    wake();
    if (typeof ev.data === 'string') {
      const event = JSON.parse(ev.data);
      if (event.type === 'compiled') compilesDone++;
      onEvent(event);
      notify(event);
    } else {
      const f = decodeFrame(ev.data);
      if (f) { onFrame(f); notify({ type: 'frame', frame: f }); }
    }
  };
}
/** "No connection to the simulator" banner, with the run controls switched off. */
let offlineTimer = 0, offlineWanted = false;
function setOffline(off) {
  // Every failed retry comes through here again: the clock does not restart.
  if (off === offlineWanted) return;
  offlineWanted = off;
  clearTimeout(offlineTimer);
  const show = () => {
    $('offline').hidden = !off;
    $('offline-text').textContent = app.everConnected
      ? 'Lost the connection to the simulator (oxid-qr2d). Your program is safe in this browser. Trying again…'
      : 'Cannot reach the simulator (oxid-qr2d). Start it again in your terminal; this page will reconnect by itself.';
    document.querySelectorAll('.transport button').forEach((b) => (b.disabled = off));
  };
  if (off) offlineTimer = setTimeout(show, 1500); else show();
}
export function send(obj) {
  if (!app.ws || app.ws.readyState !== 1) return;
  const text = JSON.stringify(obj);
  if (obj.cmd === 'compile') {
    if (batches.size) app.ws.send('{"cmd":"pause"}');   // a long batch would keep it waiting
    compilesSent++; compileSent = text;
  }
  if (obj.cmd === 'shots') { batches.set(JSON.stringify(obj.id), obj.count); showBatches(); }
  app.ws.send(text);
}

// ── Batches of runs on their way: the only sign that the simulator is busy ──
const batches = new Map();       // id → runs asked for
function showBatches() {
  if (!batches.size) return setState(app.ws ? app.frame?.state || 'idle' : 'off');
  const runs = [...batches.values()].reduce((a, b) => a + b, 0);
  setState('running', `${runs.toLocaleString('en')} runs…`);
}

// ── Commands whose answer is awaited (the assistant's tools) ──
let compilesSent = 0, compilesDone = 0, askSeq = 0;
let compileSent = '';            // the last compilation asked for, to notice later changes
const waiting = new Set();       // { done(event), fail(error), wants(event) }
function dropWaiting() {
  compilesSent = compilesDone = 0;
  app.pending = [];
  batches.clear();
  toPanels('lost', {});
  for (const w of [...waiting]) w.fail(new Error('the connection to the simulator was lost'));
}
function answerTo(wants, act, seconds) {
  return new Promise((resolve, reject) => {
    const end = (fn) => (value) => { clearTimeout(timer); waiting.delete(w); fn(value); };
    const w = { wants, done: end(resolve), fail: end(reject) };
    const timer = setTimeout(() => w.fail(new Error(`no answer from the simulator in ${seconds} s`)), seconds * 1000);
    waiting.add(w);
    if (!app.ws) return w.fail(new Error('the simulator is not connected'));
    act();
  });
}
const notify = (ev) => { for (const w of [...waiting]) if (w.wants(ev)) w.done(ev); };
/** Compiles what is in the editor and returns the `compiled` event. */
export function compileNow() {
  let mine = Infinity;
  // Answers come in order: an earlier compilation must not pass for this one.
  return answerTo((ev) => ev.type === 'compiled' && compilesDone >= mine, () => { app.dirty = true; send(compileCmd()); mine = compilesSent; }, 60);
}
/** Sends a command that answers with a `result` (shots, call) and returns its value. */
export async function ask(cmd, seconds = 120) {
  const id = ['ask', ++askSeq];
  const ev = await answerTo((e) => (e.type === 'result' && e.id?.[0] === 'ask' && e.id[1] === id[1]) || e.type === 'error', () => send({ ...cmd, id }), seconds)
    .catch((e) => { send({ cmd: 'pause' }); throw e; });   // nobody waits for those runs any more
  if (ev.type === 'error') throw new Error(ev.msg);
  if (!ev.ok) throw new Error(ev.error);
  return ev.value;
}
/** Runs `act` (a run command) and waits until the debugger stops again. */
export async function afterCommand(act) {
  const old = app.frame;
  const ev = await answerTo((e) => e.type === 'error' || (e.type === 'frame' && e.frame !== old && e.frame.state !== 'running'), act, 120);
  if (ev.type === 'error') throw new Error(ev.msg);
}

/** Engine settings as they are in the panel: they travel with every `compile`. */
function engineSettings() {
  return {
    fusion: $('eng-fusion').value,
    fusion_global: $('eng-global').checked,
    tile: $('eng-tile').value,
    chi_max: +$('eng-chi').value,
    svd_cutoff: 10 ** -$('eng-cut').value,
    camps: $('eng-camps').checked,
    ram_guard_gb: +$('eng-ram').value || 0,
    noise_1q: (+$('eng-n1').value || 0) / 100,
    noise_2q: (+$('eng-n2').value || 0) / 100,
    noise_readout: (+$('eng-nr').value || 0) / 100,
    noise_damping: (+$('eng-nd').value || 0) / 100,
  };
}
/** Panel HTML the server does not have: the project's and the ones edited here. */
export function editedAssets() {
  const assets = {};
  for (const d of app.docs) if (d.kind === 'html' && (d.local || d.text !== d.original)) assets[d.name] = d.text;
  return assets;
}
export function compileCmd() {
  // Panel HTML edited here travels with the compilation.
  const assets = {};
  Object.assign(assets, editedAssets());
  return { cmd: 'compile', source: app.docs[0].text, backend: $('sel-backend').value, engine: engineSettings(), params: app.params, assets };
}
/** Sends a run command, compiling first if something changed. */
export function exec(cmd) {
  const compile = compileCmd(), waiting = compilesSent > compilesDone;
  if (!waiting && !app.dirty && app.compiled) return send(cmd);
  app.pending.push(cmd);
  // The program on its way may already be this one.
  if (!waiting || JSON.stringify(compile) !== compileSent) send(compile);
}

/** Ends whatever is running (the program, many runs, what a form was doing) and
 *  goes back to the start. */
export function stopAll() {
  const busy = $('st-state').dataset.state === 'running';
  for (const c of app.pending.splice(0)) if (c.id) onEvent({ type: 'result', id: c.id, ok: false, error: 'stopped' });
  stopPanels();
  send({ cmd: 'pause' });
  if (app.compiled) send({ cmd: 'reset' });
  if (busy) { say('Stopped', ''); log('info', 'stopped', 'The run ends with the operation in progress, and the qubits go back to the start.'); }
}

/** Another program is opened: nothing of the previous one may act on it. */
export function leaveProgram() {
  app.opened++;
  app.fresh = true;
  app.pending = [];
  app.params = {};
  app.fields = {};
  app.news = null;
  unmountPanels();
}
/** The program just opened does not compile: what is drawn belongs to another one. */
function clearScene() {
  app.frame = null; app.vars = []; app.disp = []; app.lastClbits = null;
  clearRuns();
  renderParams([]);
  mountPanels([]);
  renderCregs();
  for (const id of ['m-qubits', 'm-ram', 'm-pc', 'm-norm', 'm-fid']) $(id).textContent = '–';
}

/** Compiles by itself what is being typed, after a pause. */
let typingTimer = 0;
export function compileSoon() {
  clearTimeout(typingTimer);
  typingTimer = setTimeout(() => {
    if (!app.ws || !app.dirty) return;
    // A run in progress is not interrupted.
    if (batches.size || compilesSent > compilesDone || app.frame?.state === 'running') return compileSoon();
    send(compileCmd());
  }, Math.max(500, 2 * (app.compiled?.compile_ms || 0)));
}

function onEvent(ev) {
  switch (ev.type) {
    case 'compiled': return onCompiled(ev);
    case 'breakpoint':
      document.querySelectorAll('.entry.current').forEach((e) => e.classList.remove('current'));
      toPanels('log', { kind: 'breakpoint', line: ev.line, text: ev.msg });
      say(`Breakpoint · line ${ev.line}`, ev.msg);
      return log('bp current', `breakpoint · line ${ev.line}`, ev.msg);
    case 'finished': {
      if (app.fresh) return;   // it was the previous program
      addRuns(ev.cregs || {});
      toPanels('finished', { cregs: ev.cregs || {}, elapsed_ms: ev.elapsed_ms, ops: ev.ops });
      const regs = cregText(ev.cregs || {});
      const rate = ev.gates_per_s ? ` · ${fmtRate(ev.gates_per_s)} gates/s` : '';
      const noise = ev.noise_events != null ? ` · ${ev.noise_events} noise error${ev.noise_events === 1 ? '' : 's'}` : '';
      say('Run finished', `${regs}${noise}`);
      lessonDone();
      return logRun(`${fmtMs(ev.elapsed_ms)}${rate}${noise}${regs ? '\n' + regs : ''}`);
    }
    case 'perf': return onPerf(ev);
    case 'result': {
      if (batches.delete(JSON.stringify(ev.id))) showBatches();
      // Reply to a panel's `call`: the id is [panel key, panel's own id].
      const [key, id] = Array.isArray(ev.id) ? ev.id : [];
      const panel = findPanel(key);
      if (panel) post(panel, 'result', { id, ok: ev.ok, value: ev.value, error: ev.error });
      return;
    }
    case 'exported': {
      if (!ev.ok) return log('err', 'export', `line ${ev.error.line}, col ${ev.error.col}: ${ev.error.msg}`);
      // The translation opens in its own tab, next to the program.
      const name = app.docs[0].name.replace(/\.[^.]*$/, '') + (ev.format === 'qr2' ? '.export.qr2' : ev.hardware ? '.hardware.qasm' : '.export.qasm');
      app.docs = app.docs.filter((d) => d.kind !== 'export' || d.news);
      app.docs.push({ kind: 'export', name, text: ev.text });
      showDoc(app.docs.length - 1);
      if (ev.format === 'qr2') return log('ok', 'converted to .qr2', `${ev.text.split('\n').length} lines in the “${name}” tab, checked to be the same circuit. To go on with it, choose “open as program” in that tab.`);
      return log('ok', 'exported to OpenQASM 3', `${ev.text.split('\n').length} lines in the “${name}” tab. ${ev.hardware ? 'It is the circuit gate by gate: Qiskit, Cirq or Braket can open it.' : 'It keeps your loops, names and comments. For Qiskit or a device, choose “Export for hardware”.'}`);
    }
    case 'vars': app.vars = ev.vars; return renderCregs();
    case 'estimated': {
      if (!ev.ok) return log('err', 'resources', `line ${ev.error.line}, col ${ev.error.col}: ${ev.error.msg}`);
      const e = ev.estimate, c = e.census, big = (v) => (v >= 1e6 ? v.toExponential(2).replace('e+', '·10^') : Math.round(v).toLocaleString('en'));
      const time = (s) => (s < 1e-3 ? `${(s * 1e6).toFixed(0)} µs` : s < 1 ? `${(s * 1e3).toFixed(1)} ms` : s < 120 ? `${s.toFixed(1)} s` : s < 7200 ? `${(s / 60).toFixed(1)} min` : s < 172800 ? `${(s / 3600).toFixed(1)} hours` : s < 6.3e7 ? `${(s / 86400).toFixed(1)} days` : `${big(s / 3.156e7)} years`);
      const lines = [
        c.dynamic ? `What ONE pass through the program contains (it has run-time loops or branches, so each body is counted once):` : `What the program contains (exact count, lowered to elementary gates):`,
        `  logical qubits   ${c.logical_qubits}${c.multi_control_ancillas ? ` + ${c.multi_control_ancillas} for multi-controlled gates` : ''}`,
        `  Clifford gates   ${big(c.clifford_1q)} one-qubit · ${big(c.clifford_2q)} two-qubit (cheap)`,
        `  T gates ${big(c.t_gates)} · Toffolis ${big(c.toffolis)} · arbitrary rotations ${big(c.rotations)} · measurements ${big(c.measurements)}`,
        `  T count          ${big(e.t_count)}  (7 per Toffoli${c.rotations ? `, ${e.t_per_rotation} per synthesized rotation` : ''})`,
        ``,
        e.feasible
          ? `What machine that needs (rough textbook model):\n  code distance    ${e.code_distance}\n  physical qubits  ${big(e.physical_qubits)}  (${big(e.physical_qubits_data)} data + ${big(e.physical_qubits_factory)} T factory)\n  run time         ${time(e.runtime_seconds)}`
          : `No machine estimate: ${e.assumptions.physical_error_rate < 1e-2 ? `with a physical error rate of ${e.assumptions.physical_error_rate}, so close to the surface-code threshold (1e-2), no reasonable code reaches the failure budget` : `a physical error rate of ${e.assumptions.physical_error_rate} is not below the surface-code threshold (1e-2)`}.`,
        ``,
        `Assumptions: surface code, error rate ${e.assumptions.physical_error_rate} per operation, ${e.assumptions.cycle_seconds * 1e6} µs cycle, ${e.assumptions.error_budget * 100}% total failure budget, ${e.distillation_levels || 'no'} level(s) of 15-to-1 distillation, one T factory. Good for orders of magnitude, not for exact figures.`,
      ];
      showOutput('log', true);
      return log('info mono', 'resource estimate', lines.join('\n'));
    }
    case 'collapsed': return log('info', 'manual collapse', `${app.names[ev.qubit] ?? 'q' + ev.qubit} → |${ev.outcome}⟩   (a real projective measurement: watch the entangled qubits)`);
    case 'error':
      if (ev.lost) app.compiled = null;   // the next command compiles again
      toPanels('error', { msg: ev.msg });
      return log('err', 'error', ev.msg);
  }
}

const backendName = (id) => (id === 'camps' ? 'CAMPS' : id === 'mps' ? 'MPS' : [...$('sel-backend').options].find((o) => o.value === id)?.textContent || id);
function onCompiled(ev) {
  const info = $('compile-info');
  renderRam(ev.ram);
  if (!ev.ok) {
    app.compileError = ev.error; $('btn-error').hidden = false;
    offerFix(ev.error);
    if (!batches.size && app.frame?.state !== 'running') setState('error');
    app.compiled = null; app.circ = null; $('circ-info').textContent = ''; app.errorLine = ev.error.line; app.activeLine = 0;
    info.className = 'compile-info err';
    info.textContent = `✗ line ${ev.error.line}, col ${ev.error.col}: ${ev.error.msg}`;
    markLines(true);
    if (app.fresh && compilesDone >= compilesSent) { app.fresh = false; clearScene(); }
    toPanels('compiled', { ok: false, error: ev.error });
    if (compilesDone < compilesSent) return;
    // Run was pressed and nothing can run: show why.
    if (app.pending.some((c) => !c.id)) goToError();
    for (const c of app.pending.splice(0)) if (c.id) onEvent({ type: 'result', id: c.id, ok: false, error: `line ${ev.error.line}: ${ev.error.msg}` });
    return;
  }
  app.compileError = null; $('btn-error').hidden = true;
  offerFix(null);
  if (document.body.dataset.broken === 'true') setState('idle');
  layoutCircuit(ev);
  app.vars = [];
  // What was written while it compiled still has to be compiled.
  const last = compilesDone >= compilesSent;
  if (last) app.fresh = false;
  app.dirty = !last || JSON.stringify(compileCmd()) !== compileSent;
  app.compiled = ev; app.names = ev.qubits; app.errorLine = 0; app.activeLine = 0; app.disp = []; clearRuns(); app.lastClbits = null;
  const s = ev.stats;
  const anc = ev.qregs.filter((r) => r.ancilla).reduce((a, r) => a + r.size, 0);
  info.className = 'compile-info';
  info.innerHTML = [
    `✓ <b>${ev.qubits.length}</b> qubit${ev.qubits.length === 1 ? '' : 's'}${anc ? ` (${anc} compiler ancillas)` : ''} · RAM <b>${fmtBytes(ev.memory_bytes)}</b> · ${fmtMs(ev.compile_ms)}`,
    `HIR <b>${s.hir_ops}</b> → gates <b>${s.lowered_ops}</b> → QBC <b>${s.final_ops}</b> · depth <b>${s.depth}</b>`,
  ].join('<br>');
  if (ev.auto) {
    const line = document.createElement('div');   // the reason may quote an outside service
    line.id = 'auto-choice';
    line.textContent = `Auto → ${backendName(ev.auto.backend)}: ${ev.auto.why}`;
    info.append(line);
  }
  $('m-qubits').textContent = ev.qubits.length;
  $('m-qubits-word').textContent = ev.qubits.length === 1 ? 'qubit' : 'qubits';
  $('m-ram').textContent = fmtBytes(ev.memory_bytes);
  const e = ev.engine;
  const level = e.fuse_max_qubits === 0 ? 'off' : e.fuse_max_qubits >= 3 ? `up to ${e.fuse_max_qubits}Q` : `${e.fuse_max_qubits}Q`;
  $('eng-fusion-info').innerHTML = s.fused_blocks
    ? `<b>${s.fused_inputs}</b> gates → <b>${s.fused_blocks}</b> fused blocks\n${s.cancelled} cancelled · fusion ${level}${e.fusion_global ? ' (global)' : ''}`
    : `no fused blocks · fusion ${level}${e.kind === 'Camps' || e.kind === 'Clifford' ? ' (this backend needs to see every gate)' : ''}`;
  const pct = (v) => `${+(v * 100).toFixed(3)} %`;
  $('eng-noise-info').textContent = e.noise
    ? `noisy run: 1q ${pct(e.noise.p1)} · 2q ${pct(e.noise.p2)} · readout ${pct(e.noise.readout)} · decay ${pct(e.noise.damping)}\nerrors are sampled per run (quantum trajectories); gate fusion is off`
    : 'ideal: no errors';
  const chip = $('st-noise');
  chip.hidden = !e.noise;
  if (e.noise) chip.textContent = `noise ${pct(Math.max(e.noise.p1, e.noise.p2, e.noise.readout, e.noise.damping))}`;
  renderParams(ev.params);
  syncDocs(ev.ui);
  mountPanels(ev.ui);
  markLines(false);
  toPanels('compiled', { ok: true, ram: ev.ram, n_qubits: ev.qubits.length, ops: s.final_ops, qregs: ev.qregs, cregs: ev.cregs, params: ev.params, stats: s, backend: ev.backend });
  if (last) app.pending.splice(0).forEach(send);
}

function onFrame(f) {
  app.frame = f;
  if (batches.size) showBatches(); else setState(f.state);
  const follow = f.line !== app.activeLine;
  app.activeLine = f.line;
  $('m-pc').textContent = `${f.pc}/${f.total}`;
  const drift = Math.abs(1 - f.norm);
  $('m-norm').textContent = drift < 5e-8 ? '0' : drift.toExponential(1);
  $('m-fid').textContent = f.fidelity >= 0.999995 ? '1.000000' : f.fidelity.toFixed(6);
  const isMps = f.bonds.length > 0;
  $('m-chi-wrap').hidden = !isMps;
  if (isMps) { let c = 1; for (let i = 1; i < f.bonds.length; i += 2) c = Math.max(c, f.bonds[i]); $('m-chi').textContent = c; }
  renderCregs(f);
  renderTelemetry();
  markLines(follow && f.state !== 'idle');
  if (f.clbits !== app.lastClbits) {
    app.lastClbits = f.clbits;
    toPanels('measurement', { cregs: cregValues(f.clbits), state: f.state, pc: f.pc, total: f.total });
  }
}

function onPerf(ev) {
  app.perf = ev;
  $('m-ram').textContent = fmtBytes(ev.memory_bytes);
  if (ev.gates_per_s) $('m-gps').textContent = fmtRate(ev.gates_per_s);
  $('m-bw').textContent = ev.gb_per_s ? ev.gb_per_s.toFixed(ev.gb_per_s < 10 ? 2 : 1) : '–';
  renderTelemetry();
}

function setState(s, text) {
  // A program that does not compile is not ready to run, whatever the qubits show.
  if (app.compileError && s !== 'running' && s !== 'off') { s = 'error'; text = `error in line ${app.compileError.line}`; }
  const el = $('st-state');
  el.dataset.state = s; el.textContent = text || STATE_LABEL[s] || s;
  document.body.dataset.broken = String(s === 'error');
  document.body.dataset.running = String(s === 'running');
  $('btn-stop').classList.toggle('on', s === 'running');
}
