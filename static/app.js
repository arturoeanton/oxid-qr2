// oxid-qr2 — Thin Web IDE. Cero lógica cuántica y cero algoritmos acá: este
// archivo sólo (1) envía código, parámetros y configuración de motor por
// WebSocket, (2) dibuja los frames binarios de telemetría que calcula el motor
// Rust, y (3) hace de puente entre el programa y su panel `ui` (un iframe
// aislado). Lo específico de cada demo vive en su .qr2.

const $ = (id) => document.getElementById(id);
const TAU = Math.PI * 2;

// ─────────────────────────────────────────────────────────────────────────
// Estado de la aplicación
// ─────────────────────────────────────────────────────────────────────────
const app = {
  ws: null,
  examples: [],
  system: null,          // /api/system: RAM, núcleos, GPU
  compiled: null,        // metadatos del último `compiled` ok
  project: null,         // nombre del proyecto propio abierto (null = lección o archivo suelto)
  docs: [],              // pestañas del editor: el .qr2 y el HTML de cada panel `ui` que viene de un archivo
  doc: 0,                // pestaña visible
  dirty: true,           // el fuente, los parámetros o el motor cambiaron desde la última compilación
  pending: null,         // comando a enviar apenas compile
  params: {},            // valores inyectados por el panel (`set_params`)
  frame: null,           // último frame decodificado
  disp: [],              // valores interpolados que realmente se dibujan
  activeLine: 0,
  vars: [],              // variables `int` de ejecución (último valor conocido)
  circ: null,            // diagrama de circuito ya acomodado en columnas
  errorLine: 0,
  lineEls: [],
  specMode: 'state',
  out: 'log',            // pestaña visible del panel Output
  mode: 'learn',         // vista: learn (lo esencial) o lab (todo)
  shots: [],             // valores de los creg al terminar cada corrida
  hover: -1,
  panels: [],            // paneles `ui` montados: {name, html, iframe}
  lastClbits: null,
  perf: null,
};

// ─────────────────────────────────────────────────────────────────────────
// Protocolo binario de telemetría (ver qr2-engine/src/telemetry.rs)
// ─────────────────────────────────────────────────────────────────────────
const MAGIC = 0x32525851; // "QXR2"
const STATES = ['idle', 'running', 'paused', 'finished'];
const STATE_LABEL = { idle: 'ready', running: 'running', paused: 'paused', finished: 'finished', off: 'disconnected' };

function decodeFrame(buf) {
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

// ─────────────────────────────────────────────────────────────────────────
// WebSocket
// ─────────────────────────────────────────────────────────────────────────
function connect() {
  const ws = new WebSocket(`${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/ws`);
  ws.binaryType = 'arraybuffer';
  ws.onopen = () => { app.ws = ws; app.everConnected = true; setState('idle'); app.dirty = true; setOffline(false); };
  // Un corte breve (recarga, reinicio del servidor) no merece un cartel: se espera un momento.
  ws.onclose = () => { app.ws = null; setState('off'); setOffline(true); setTimeout(connect, 1200); };
  ws.onmessage = (ev) => {
    if (typeof ev.data === 'string') onEvent(JSON.parse(ev.data));
    else { const f = decodeFrame(ev.data); if (f) onFrame(f); }
  };
}
/** Cartel de «sin conexión con el simulador» y controles de ejecución apagados. */
let offlineTimer = 0, offlineWanted = false;
function setOffline(off) {
  // Cada reintento fallido vuelve a pasar por acá: el reloj no se reinicia.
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
function send(obj) { if (app.ws && app.ws.readyState === 1) app.ws.send(JSON.stringify(obj)); }

/** Configuración de motor tal como está en el panel: viaja en cada `compile`. */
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
  };
}
/** HTML de panel que el servidor no tiene: los del proyecto y los retocados en el editor. */
function editedAssets() {
  const assets = {};
  for (const d of app.docs) if (d.kind === 'html' && (d.local || d.text !== d.original)) assets[d.name] = d.text;
  return assets;
}
function compileCmd() {
  // Los HTML de panel retocados en el editor viajan con la compilación.
  const assets = {};
  Object.assign(assets, editedAssets());
  return { cmd: 'compile', source: app.docs[0].text, backend: $('sel-backend').value, engine: engineSettings(), params: app.params, assets };
}
/** Envía un comando de ejecución, compilando antes si algo cambió. */
function exec(cmd) {
  if (app.dirty || !app.compiled) { app.pending = cmd; send(compileCmd()); } else send(cmd);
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
      app.shots.push(ev.cregs || {});
      if (app.shots.length > 4096) app.shots.shift();
      toPanels('finished', { cregs: ev.cregs || {}, elapsed_ms: ev.elapsed_ms, ops: ev.ops });
      const regs = Object.entries(ev.cregs || {}).map(([k, v]) => `${k} = ${v}`).join('   ');
      const rate = ev.gates_per_s ? ` · ${fmtRate(ev.gates_per_s)} gates/s` : '';
      const noise = ev.noise_events != null ? ` · ${ev.noise_events} noise error${ev.noise_events === 1 ? '' : 's'}` : '';
      say('Run finished', `${regs}${noise}`);
      lessonDone();
      return logRun(`${fmtMs(ev.elapsed_ms)}${rate}${noise}${regs ? '\n' + regs : ''}`);
    }
    case 'perf': return onPerf(ev);
    case 'result': {
      // Respuesta a un `call` de un panel: el id es [clave del panel, id del panel].
      const [key, id] = Array.isArray(ev.id) ? ev.id : [];
      const panel = app.panels.find((p) => p.key === key);
      if (panel) post(panel, 'result', { id, ok: ev.ok, value: ev.value, error: ev.error });
      return;
    }
    case 'exported': {
      if (!ev.ok) return log('err', 'export', `line ${ev.error.line}, col ${ev.error.col}: ${ev.error.msg}`);
      // La traducción se abre en una pestaña propia, al lado del programa.
      const name = app.docs[0].name.replace(/\.[^.]*$/, '') + '.export.qasm';
      app.docs = app.docs.filter((d) => d.kind !== 'export');
      app.docs.push({ kind: 'export', name, text: ev.text });
      showDoc(app.docs.length - 1);
      return log('ok', 'exported to OpenQASM 3', `${ev.text.split('\n').length} lines in the “${name}” tab. It is the circuit lowered to elementary gates: Qiskit, Cirq or Braket can open it.`);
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
          : `No machine estimate: a physical error rate of ${e.assumptions.physical_error_rate} is not below the surface-code threshold (1e-2).`,
        ``,
        `Assumptions: surface code, error rate ${e.assumptions.physical_error_rate} per operation, ${e.assumptions.cycle_seconds * 1e6} µs cycle, ${e.assumptions.error_budget * 100}% total failure budget, ${e.distillation_levels || 'no'} level(s) of 15-to-1 distillation, one T factory. Good for orders of magnitude, not for exact figures.`,
      ];
      showOutput('log', true);
      return log('info mono', 'resource estimate', lines.join('\n'));
    }
    case 'collapsed': return log('info', 'manual collapse', `${app.compiled?.qubits[ev.qubit] ?? 'q' + ev.qubit} → |${ev.outcome}⟩   (a real projective measurement: watch the entangled qubits)`);
    case 'error':
      toPanels('error', { msg: ev.msg });
      return log('err', 'error', ev.msg);
  }
}

function onCompiled(ev) {
  const info = $('compile-info');
  renderRam(ev.ram);
  if (!ev.ok) {
    app.compiled = null; app.circ = null; $('circ-info').textContent = ''; app.pending = null; app.errorLine = ev.error.line; app.activeLine = 0;
    info.className = 'compile-info err';
    info.textContent = `✗ line ${ev.error.line}, col ${ev.error.col}: ${ev.error.msg}`;
    markLines(true);
    toPanels('compiled', { ok: false, error: ev.error });
    return;
  }
  layoutCircuit(ev);
  app.vars = [];
  app.compiled = ev; app.dirty = false; app.errorLine = 0; app.activeLine = 0; app.disp = []; app.shots = []; app.lastClbits = null;
  const s = ev.stats;
  const anc = ev.qregs.filter((r) => r.ancilla).reduce((a, r) => a + r.size, 0);
  info.className = 'compile-info';
  info.innerHTML = [
    `✓ <b>${ev.qubits.length}</b> qubits${anc ? ` (${anc} compiler ancillas)` : ''} · RAM <b>${fmtBytes(ev.memory_bytes)}</b> · ${fmtMs(ev.compile_ms)}`,
    `HIR <b>${s.hir_ops}</b> → gates <b>${s.lowered_ops}</b> → QBC <b>${s.final_ops}</b> · depth <b>${s.depth}</b>`,
  ].join('<br>');
  $('m-qubits').textContent = ev.qubits.length;
  $('m-ram').textContent = fmtBytes(ev.memory_bytes);
  const e = ev.engine;
  const level = e.fuse_max_qubits === 0 ? 'off' : e.fuse_max_qubits >= 3 ? `up to ${e.fuse_max_qubits}Q` : `${e.fuse_max_qubits}Q`;
  $('eng-fusion-info').innerHTML = s.fused_blocks
    ? `<b>${s.fused_inputs}</b> gates → <b>${s.fused_blocks}</b> fused blocks\n${s.cancelled} cancelled · fusion ${level}${e.fusion_global ? ' (global)' : ''}`
    : `no fused blocks · fusion ${level}${e.kind === 'Camps' || e.kind === 'Clifford' ? ' (this backend needs to see every gate)' : ''}`;
  const pct = (v) => `${+(v * 100).toFixed(3)} %`;
  $('eng-noise-info').textContent = e.noise
    ? `noisy run: 1q ${pct(e.noise.p1)} · 2q ${pct(e.noise.p2)} · readout ${pct(e.noise.readout)}\nerrors are sampled per run (quantum trajectories); gate fusion is off`
    : 'ideal: no errors';
  const chip = $('st-noise');
  chip.hidden = !e.noise;
  if (e.noise) chip.textContent = `noise ${pct(Math.max(e.noise.p1, e.noise.p2, e.noise.readout))}`;
  renderParams(ev.params);
  syncDocs(ev.ui);
  mountPanels(ev.ui);
  markLines(false);
  toPanels('compiled', { ok: true, n_qubits: ev.qubits.length, ops: s.final_ops, qregs: ev.qregs, cregs: ev.cregs, params: ev.params, stats: s, backend: ev.backend });
  if (app.pending) { const c = app.pending; app.pending = null; send(c); }
}

function onFrame(f) {
  app.frame = f;
  setState(f.state);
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

function setState(s) {
  const el = $('st-state');
  el.dataset.state = s; el.textContent = STATE_LABEL[s] || s;
}

// ─────────────────────────────────────────────────────────────────────────
// Panel de motor: RAM Guard y telemetría física
// ─────────────────────────────────────────────────────────────────────────
function renderRam(ram) {
  if (!ram) { // el programa no llegó a la etapa de reserva (error de compilación)
    $('eng-meter').dataset.level = 'idle';
    $('eng-meter').firstElementChild.style.width = '0';
    $('eng-ram-info').dataset.level = 'idle';
    $('eng-ram-info').textContent = '—';
    return;
  }
  const ratio = ram.estimate_bytes / ram.guard_bytes;
  const level = ratio > 1 ? 'red' : ratio > 0.5 ? 'yellow' : 'green';
  $('eng-meter').dataset.level = level;
  $('eng-meter').firstElementChild.style.width = `${Math.min(100, Math.max(1.5, ratio * 100))}%`;
  const el = $('eng-ram-info');
  el.dataset.level = level;
  const what = { green: 'fits comfortably', yellow: 'fits, but uses more than half the limit', red: 'does NOT fit: no memory was allocated' }[level];
  el.textContent = `needs ${fmtBytes(ram.estimate_bytes)} of ${fmtBytes(ram.guard_bytes)} (${(ratio * 100).toFixed(ratio < 0.1 ? 2 : 0)}%) · ${what}`;
}
function renderTelemetry() {
  const f = app.frame, p = app.perf;
  if (!f) return;
  const drift = Math.abs(1 - f.norm);
  $('eng-telemetry').innerHTML =
    `RAM used <b>${p ? fmtBytes(p.memory_bytes) : '–'}</b>\n` +
    `throughput <b>${p?.gates_per_s ? fmtRate(p.gates_per_s) : '–'}</b> gates/s · <b>${p?.gb_per_s ? p.gb_per_s.toFixed(2) : '–'}</b> GB/s\n` +
    `norm drift |1 − ‖ψ‖²| <b>${drift < 5e-8 ? '< 6e-8' : drift.toExponential(2)}</b>\n` +
    `fidelity F <b>${f.fidelity.toFixed(6)}</b>`;
}
function syncBackendUi() {
  const b = $('sel-backend').value;
  $('eng-mps').hidden = b !== 'mps';
  // Fusión y tiles sólo aplican a los backends de amplitudes.
  const noFusion = b === 'clifford' || (b === 'mps' && $('eng-camps').checked);
  $('eng-fusion').disabled = $('eng-global').disabled = noFusion;
  $('eng-tile').disabled = b === 'mps' || b === 'clifford' || b === 'metal';
}
function recompile() { app.dirty = true; syncBackendUi(); send(compileCmd()); }

// ─────────────────────────────────────────────────────────────────────────
// Editor: textarea transparente sobre líneas coloreadas (un <div> por línea)
// ─────────────────────────────────────────────────────────────────────────
const KW = new Set(['qreg', 'creg', 'let', 'param', 'ui', 'html', 'for', 'in', 'if', 'while', 'switch', 'case', 'default', 'def', 'array', 'delay', 'box', 'duration', 'ctrl', 'inv', 'compute', 'action', 'uncompute',
  // OpenQASM
  'OPENQASM', 'include', 'qubit', 'bit', 'gate', 'input', 'output', 'const', 'int', 'uint', 'float', 'angle', 'bool', 'else', 'negctrl', 'pow', 'pragma', 'true', 'false']);
const GATES = new Set(['U', 'u', 'u1', 'u2', 'u3', 'sx', 'sxdg', 'id', 'gphase', 'ch', 'crx', 'cry', 'crz', 'cu', 'cswap', 'rzz', 'rxx', 'h', 'x', 'y', 'z', 's', 'sdg', 't', 'tdg', 'rx', 'ry', 'rz', 'phase', 'p', 'cnot', 'cx', 'cz', 'cy', 'cphase', 'cp', 'ccx', 'toffoli', 'swap', 'qft', 'iqft', 'aqft', 'mod_mul']);
const MEAS = new Set(['measure', 'measure_reset', 'breakpoint', 'reset', 'barrier']);
const FNS = new Set(['pow_mod', 'mod_inv', 'gcd', 'sqrt', 'sin', 'cos', 'asin', 'acos', 'floor', 'ceil', 'round', 'log2', 'min', 'max', 'pow', 'len']);
const TOKEN = /(\/\/[^\n]*|\/\*[\s\S]*?\*\/)|("""[\s\S]*?(?:"""|$)|"(?:[^"\\\n]|\\[\s\S])*"?)|(\b\d+(?:\.\d+)?(?:[eE][+-]?\d+)?\b)|([A-Za-z_]\w*)/g;
const esc = (s) => s.replace(/[&<>]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;' }[c]));

/** Devuelve el HTML coloreado de cada línea. Un token multilínea (comentario
 *  de bloque, HTML entre comillas triples) se parte en un <span> por línea. */
function highlightLines(src) {
  const lines = [''];
  const emit = (text, cls) => {
    text.split('\n').forEach((piece, i) => {
      if (i > 0) lines.push('');
      if (piece) lines[lines.length - 1] += cls ? `<span class="${cls}">${esc(piece)}</span>` : esc(piece);
    });
  };
  let last = 0;
  for (const m of src.matchAll(TOKEN)) {
    emit(src.slice(last, m.index), '');
    last = m.index + m[0].length;
    const w = m[4];
    emit(m[0], m[1] ? 'tk-com' : m[2] ? 'tk-str' : m[3] ? 'tk-num'
      : KW.has(w) ? 'tk-kw' : GATES.has(w) ? 'tk-gate' : MEAS.has(w) ? 'tk-meas' : FNS.has(w) ? 'tk-fn' : w === 'pi' ? 'tk-num' : '');
  }
  emit(src.slice(last), '');
  return lines;
}

// Resaltado mínimo para los HTML de panel: comentarios, etiquetas, atributos y cadenas.
const HTML_TOKEN = /(<!--[\s\S]*?(?:-->|$))|(<\/?[A-Za-z][\w-]*|\/?>)|("[^"\n]*"|'[^'\n]*')|(\b[a-z][\w-]*(?==))/g;
function highlightHtml(src) {
  const lines = [''];
  const emit = (text, cls) => {
    text.split('\n').forEach((piece, i) => {
      if (i > 0) lines.push('');
      if (piece) lines[lines.length - 1] += cls ? `<span class="${cls}">${esc(piece)}</span>` : esc(piece);
    });
  };
  let last = 0;
  for (const m of src.matchAll(HTML_TOKEN)) {
    emit(src.slice(last, m.index), '');
    last = m.index + m[0].length;
    emit(m[0], m[1] ? 'tk-com' : m[2] ? 'tk-tag' : m[3] ? 'tk-str' : 'tk-attr');
  }
  emit(src.slice(last), '');
  return lines;
}

// ── Pestañas: el .qr2 y, al lado, el HTML de cada panel que viene de un archivo ──
const curDoc = () => app.docs[app.doc];
function renderTabs() {
  const box = $('doc-tabs');
  box.innerHTML = '';
  app.docs.forEach((d, i) => {
    const b = document.createElement('button');
    b.className = `tab${i === app.doc ? ' active' : ''}${d.kind === 'html' && !d.local && d.text !== d.original ? ' edited' : ''}`;
    b.textContent = d.name;
    b.setAttribute('role', 'tab');
    b.setAttribute('aria-selected', String(i === app.doc));
    b.title = d.kind === 'html' ? `HTML of the “${d.panel}” panel. You can edit it: Compile (Ctrl+Enter) reloads it.`
      : d.kind === 'export' ? 'OpenQASM 3 translation of the program (read-only: a copy to take away)' : 'Program';
    b.onclick = () => showDoc(i);
    box.append(b);
  });
  const d = curDoc();
  const spacer = document.createElement('span');
  spacer.className = 'spacer';
  box.append(spacer);
  const mini = (text, title, fn) => {
    const b = document.createElement('button');
    b.className = 'mini'; b.textContent = text; b.title = title; b.onclick = fn;
    box.append(b);
  };
  if (d.kind === 'html' && d.local) mini('remove form', 'Deletes this form from the project, together with its `ui` declaration', removeForm);
  mini('＋ form', 'Adds a new HTML form to the project, declared with `ui`', addForm);
  if (d.kind === 'html' && !d.local && d.text !== d.original) {
    const b = document.createElement('button');
    b.className = 'mini'; b.textContent = 'discard changes';
    b.onclick = () => { curDoc().text = curDoc().original; showDoc(app.doc); recompile(); };
    box.append(b);
  }
  if (d.kind === 'export') {
    const b = document.createElement('button');
    b.className = 'mini'; b.textContent = 'download';
    b.onclick = () => {
      const link = document.createElement('a');
      link.href = URL.createObjectURL(new Blob([d.text], { type: 'text/plain' }));
      link.download = d.name;
      link.click();
      URL.revokeObjectURL(link.href);
    };
    box.append(b);
  }
}
function showDoc(index) {
  app.doc = Math.min(index, app.docs.length - 1);
  $('src').value = curDoc().text;
  $('editor').scrollTop = 0; $('editor').scrollLeft = 0;
  $('param-strip').classList.toggle('off-doc', app.doc !== 0);
  renderTabs();
  refreshEditor();
}
/** Tras compilar: una pestaña por cada panel declarado con `html "archivo.html"`. */
function syncDocs(ui) {
  const current = curDoc().name;
  const docs = [app.docs[0]];
  for (const u of ui) {
    if (!u.file || docs.some((d) => d.name === u.file)) continue;
    const old = app.docs.find((d) => d.kind === 'html' && d.name === u.file);
    // Los archivos del proyecto mandan; si está editado se conserva el original
    // conocido; si no, lo que compiló ES el original.
    docs.push(old && (old.local || old.text !== old.original) ? Object.assign(old, { panel: u.name }) : { kind: 'html', name: u.file, panel: u.name, text: u.html, original: u.html });
  }
  // Formularios del proyecto que el programa (todavía) no declara: siguen abiertos.
  docs.push(...app.docs.filter((d) => d.kind === 'html' && d.local && !docs.includes(d)));
  // La traducción exportada (si hay) sigue abierta hasta que se cargue otro programa.
  docs.push(...app.docs.filter((d) => d.kind === 'export'));
  app.docs = docs;
  const at = docs.findIndex((d) => d.name === current);
  if (at < 0) showDoc(0);
  else { app.doc = at; renderTabs(); }
}

function refreshEditor() {
  const hl = $('hl');
  const lines = curDoc().kind === 'html' ? highlightHtml($('src').value) : highlightLines($('src').value);
  hl.innerHTML = lines.map((html) => `<div class="ln">${html}</div>`).join('');
  app.lineEls = hl.children;
  // Ancho de la columna de números según la cantidad de líneas.
  $('editor').style.setProperty('--gutter', `${Math.max(3, String(app.lineEls.length).length + 1)}ch`);
  markLines(false);
}
/** Marca la línea activa / con error / con `param` y, si se pide, la trae a la vista. */
function markLines(follow) {
  $('hl').querySelectorAll('.active, .error, .param').forEach((e) => e.classList.remove('active', 'error', 'param'));
  if (app.doc !== 0) return; // las marcas de línea son del .qr2
  for (const p of app.compiled?.params || []) app.lineEls[p.line - 1]?.classList.add('param');
  const active = app.lineEls[app.activeLine - 1], error = app.lineEls[app.errorLine - 1];
  if (active) active.classList.add('active');
  if (error) error.classList.add('error');
  const target = error || (follow && document.activeElement !== $('src') ? active : null);
  if (target && !Dock.isCollapsed('editor')) {
    const box = $('editor').getBoundingClientRect(), r = target.getBoundingClientRect();
    if (r.top < box.top + 4 || r.bottom > box.bottom - 24) $('editor').scrollTop += r.top - box.top - box.height / 2;
  }
}
function setSource(name, text) {
  app.docs = [{ kind: 'qr2', name, text }];
  app.dirty = true; app.errorLine = 0; app.activeLine = 0;
  showDoc(0);
}
function setWrap(on) {
  $('editor').classList.toggle('wrap', on);
  $('src').wrap = on ? 'soft' : 'off';
  $('chk-wrap').checked = on;
  try { localStorage.setItem('oxid-qr2.wrap', on ? '1' : '0'); } catch { /* sin almacenamiento */ }
}

/** Tira de parámetros: qué valores usa la compilación actual. */
function renderParams(params) {
  const strip = $('param-strip');
  strip.hidden = !params.length;
  strip.innerHTML = '';
  if (!params.length) return;
  strip.append('param:');
  let over = false;
  for (const p of params) {
    const changed = p.value !== p.default;
    over ||= changed;
    const c = document.createElement('span');
    c.className = `chip${changed ? ' over' : ''}`;
    c.textContent = `${p.name} = ${p.value}`;
    c.title = changed ? `injected by the panel (in the code: ${p.default})` : 'value from the code';
    strip.append(c);
  }
  if (over) {
    const b = document.createElement('button');
    b.className = 'mini'; b.textContent = 'use the code values';
    b.onclick = () => { app.params = {}; recompile(); };
    strip.append(b);
  }
}

// ─────────────────────────────────────────────────────────────────────────
// Panel del programa: iframe aislado + puente postMessage
// ─────────────────────────────────────────────────────────────────────────
//
// Modelo de seguridad: el HTML de un `ui` es código que viene con el programa,
// así que se trata como no confiable.
//   · <iframe sandbox="allow-scripts"> SIN allow-same-origin: origen opaco. No
//     puede leer el DOM del IDE, ni cookies, ni localStorage, ni navegar la
//     página, ni abrir ventanas.
//   · Content-Security-Policy `default-src 'none'`: sin red (fetch, WebSocket,
//     imágenes o scripts externos). Sólo su propio HTML/CSS/JS inline.
//   · Lo único que puede hacer es postMessage con este protocolo, y el IDE
//     valida cada mensaje. El servidor además rechaza WebSockets con otro origen.
//
// Protocolo (todos los mensajes llevan `qr2: 1`):
//   panel → IDE   set_params {params}, compile, run, step, reset,
//                 call {id, fn, args}, log {text}
//   IDE → panel   compiled {ok, …stats | error}, measurement {cregs, pc, total},
//                 finished {cregs, elapsed_ms}, error {msg}, log {text},
//                 result {id, ok, value | error}
//
// Dentro del iframe se inyecta además el objeto `qr2`, un envoltorio de ~30
// líneas sobre ese protocolo (promesas para compile / run / call).
const PANEL_CSP = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; form-action 'none'; base-uri 'none'";
const PANEL_STYLE = `
  :root { --bg:#0e131b; --panel-2:#131a24; --line:#1f2937; --text:#d7dee8; --soft:#b6c0cc; --dim:#7b8794;
          --accent:#37e0c8; --accent-2:#b48cff; --warn:#ffb454; --err:#ff5d6c; --ok:#7ee787; color-scheme: dark; }
  * { box-sizing: border-box; }
  body { margin: 0; padding: 10px; background: var(--bg); color: var(--text); font: 12.5px/1.45 ui-monospace, "SF Mono", Menlo, Consolas, monospace; }
  label { display: flex; flex-direction: column; gap: 3px; font-size: 11px; color: var(--dim); flex: 1; min-width: 0; }
  label b { color: var(--text); }
  .row { display: flex; gap: 8px; align-items: end; flex-wrap: wrap; margin: 6px 0; }
  select, input[type=text], input[type=number] { background: var(--panel-2); color: var(--text); border: 1px solid var(--line); border-radius: 5px; padding: 4px 7px; font: inherit; width: 100%; min-width: 0; }
  input[type=range] { accent-color: var(--accent); width: 100%; }
  button { background: var(--panel-2); color: var(--text); border: 1px solid var(--line); border-radius: 5px; padding: 4px 10px; font: inherit; cursor: pointer; white-space: nowrap; }
  button:hover:not(:disabled) { border-color: var(--accent); color: var(--accent); }
  button:disabled { opacity: .45; cursor: not-allowed; }
  button.primary { background: rgba(55,224,200,.12); border-color: var(--accent); color: var(--accent); }
  :focus-visible { outline: 1px solid var(--accent); }
  table { width: 100%; border-collapse: collapse; font-size: 11.5px; margin: 4px 0; }
  th, td { text-align: left; padding: 3px 6px; border-bottom: 1px solid var(--line); vertical-align: top; }
  th { color: var(--dim); font-weight: 600; }
  code { color: var(--accent); }
`;
// Envoltorio que corre DENTRO del iframe (se serializa con toString()).
function panelBridge() {
  const handlers = {}, calls = new Map();
  let waiters = [], seq = 0;
  const post = (type, data) => parent.postMessage({ qr2: 1, type, ...(data || {}) }, '*');
  addEventListener('message', (ev) => {
    const m = ev.data;
    if (ev.source !== parent || !m || m.qr2 !== 1) return;
    if (m.type === 'result') {
      const c = calls.get(m.id);
      calls.delete(m.id);
      if (c) m.ok ? c.resolve(m.value) : c.reject(new Error(m.error));
      return;
    }
    (handlers[m.type] || []).forEach((h) => h(m));
    const hit = waiters.filter((w) => w.types.includes(m.type));
    waiters = waiters.filter((w) => !hit.includes(w));
    hit.forEach((w) => w.resolve(m));
  });
  const next = (...types) => new Promise((resolve) => waiters.push({ types, resolve }));
  const expect = async (type) => {
    const m = await next(type, 'error');
    if (m.type === 'error') throw new Error(m.msg);
    if (m.ok === false) throw new Error(`line ${m.error.line}: ${m.error.msg}`);
    return m;
  };
  window.qr2 = {
    post, next,
    on(type, handler) { (handlers[type] = handlers[type] || []).push(handler); },
    setParams(params) { post('set_params', { params }); },
    compile() { post('compile'); return expect('compiled'); },
    run() { post('run'); return expect('finished'); },
    step() { post('step'); },
    reset() { post('reset'); },
    /** Many runs in one go: resolves to { shots, strategy, results: [{ cregs, count }] }. */
    shots(count) { const id = ++seq; post('shots', { id, count }); return new Promise((resolve, reject) => calls.set(id, { resolve, reject })); },
    call(fn, ...args) { const id = ++seq; post('call', { id, fn, args }); return new Promise((resolve, reject) => calls.set(id, { resolve, reject })); },
    log(text) { post('log', { text: String(text) }); },
  };
}
const panelDoc = (html) =>
  `<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${PANEL_CSP}">` +
  `<style>${PANEL_STYLE}</style><script>(${panelBridge.toString()})();<\/script></head><body>${html}</body></html>`;

let panelSeq = 0;
function mountPanels(list) {
  // Si el programa declara los mismos paneles, se conservan (con su estado).
  const same = list.length === app.panels.length && list.every((u, i) => u.name === app.panels[i].name && u.html === app.panels[i].html);
  if (same) return;
  for (const p of app.panels) p.iframe.remove();
  app.panels = list.map((u) => {
    const iframe = document.createElement('iframe');
    iframe.setAttribute('sandbox', 'allow-scripts');
    iframe.setAttribute('referrerpolicy', 'no-referrer');
    iframe.title = `Program panel: ${u.name}`;
    iframe.srcdoc = panelDoc(u.html);
    $('ui-host').append(iframe);
    return { name: u.name, html: u.html, iframe, key: `p${++panelSeq}` };
  });
  const tabs = $('ui-tabs');
  tabs.innerHTML = '';
  if (list.length > 1) {
    app.panels.forEach((p, i) => {
      const b = document.createElement('button');
      b.textContent = p.name;
      b.onclick = () => showPanel(i);
      tabs.append(b);
    });
  }
  showPanel(0);
  Dock.setTitle('ui', list.length === 1 ? `Program panel · ${list[0].name}` : 'Program panel');
  // Sin formulario el panel no existe: no hay nada que mostrar.
  Dock.setHidden('ui', list.length === 0);
  if (list.length) Dock.collapse('ui', false);
}
function showPanel(index) {
  app.panels.forEach((p, i) => { p.iframe.hidden = i !== index; });
  [...$('ui-tabs').children].forEach((b, i) => b.classList.toggle('active', i === index));
}
function post(panel, type, data) {
  // El iframe tiene origen opaco: no hay otro targetOrigin posible que '*'.
  panel.iframe.contentWindow?.postMessage({ qr2: 1, type, ...data }, '*');
}
function toPanels(type, data) { for (const p of app.panels) post(p, type, data); }

function onPanelMessage(ev) {
  const panel = app.panels.find((p) => p.iframe.contentWindow === ev.source);
  const m = ev.data;
  if (!panel || !m || m.qr2 !== 1 || typeof m.type !== 'string') return;
  switch (m.type) {
    case 'set_params': {
      if (!m.params || typeof m.params !== 'object') return;
      for (const [name, value] of Object.entries(m.params)) {
        if (/^[A-Za-z_]\w{0,63}$/.test(name) && typeof value === 'number' && Number.isFinite(value)) app.params[name] = value;
      }
      app.dirty = true;
      return;
    }
    case 'compile': return send(compileCmd());
    case 'run': return exec({ cmd: 'run', delay_ms: 0 });
    case 'shots':
      if (!Number.isInteger(m.count) || m.count < 1) return;
      return exec({ cmd: 'shots', id: [panel.key, m.id], count: m.count });
    case 'step': return exec({ cmd: 'step' });
    case 'reset': return exec({ cmd: 'reset' });
    case 'call':
      if (typeof m.fn !== 'string' || m.fn.length > 64) return;
      return send({ cmd: 'call', id: [panel.key, m.id], fn: m.fn, args: Array.isArray(m.args) ? m.args.slice(0, 16) : [] });
    case 'log': return log('info', `panel · ${panel.name}`, String(m.text).slice(0, 4000));
  }
}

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
const phaseColor = (phi, sat = 90, light = 60) => `hsl(${phaseHue(phi).toFixed(0)} ${sat}% ${light}%)`;

function fitCanvas(cv) {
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

function drawQubits(time) {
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
function qubitAt(ev) {
  if (!layout || !app.frame) return -1;
  const r = $('cv-qubits').getBoundingClientRect();
  const col = Math.floor((ev.clientX - r.left) / layout.cw), row = Math.floor((ev.clientY - r.top - layout.oy) / layout.ch);
  const k = row * layout.cols + col;
  return col >= 0 && col < layout.cols && row >= 0 && k < app.frame.n ? k : -1;
}

// ─────────────────────────────────────────────────────────────────────────
// Espectro de amplitudes / valores singulares / histograma de mediciones
// ─────────────────────────────────────────────────────────────────────────
/** Etiqueta un índice de base por registros: `cnt=64 work=7`. */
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
let specHit = [];

function drawSpectrum() {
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
  // --- top-K de estados base: altura = probabilidad, color = fase ---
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

  // --- espectro de Schmidt (sólo MPS) ---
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

/** Histograma de los valores de un creg a lo largo de las corridas. */
function drawShots(ctx, w, h, mono) {
  const pad = { l: 30, r: 10, t: 16, b: 28 };
  const plotW = w - pad.l - pad.r, plotH = h - pad.t - pad.b;
  ctx.font = `10px ${mono}`;
  // Se grafica el registro clásico más ancho del programa.
  const reg = [...(app.compiled?.cregs || [])].sort((a, b) => b.size - a.size)[0];
  if (!reg || !app.shots.length) {
    ctx.fillStyle = '#7b8794'; ctx.textAlign = 'center';
    ctx.fillText(reg ? 'Run the program several times: the measurement histogram builds up here' : 'The program declares no creg', w / 2, h / 2);
    return;
  }
  const M = 2 ** reg.size;
  const xOf = (y) => pad.l + ((y + 0.5) / M) * plotW;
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

function cregValues(clbits) {
  const out = {};
  for (const r of app.compiled?.cregs || []) out[r.name] = Number((clbits >> BigInt(r.start)) & ((1n << BigInt(r.size)) - 1n));
  return out;
}
function renderCregs(f = app.frame) {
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
  // Variables `int` de ejecución (los arreglos largos se recortan).
  if (app.vars.length) {
    parts.push('int: ' + app.vars.map((v) => `${esc(v.name)} = <b>${v.values ? `[${v.values.slice(0, 12).join(', ')}${v.values.length > 12 ? ', …' : ''}]` : v.value}</b>`).join(' · '));
  }
  el.innerHTML = parts.join('   ');
  el.title = el.textContent;
}

// ─────────────────────────────────────────────────────────────────────────
// Diagrama de circuito
// ─────────────────────────────────────────────────────────────────────────
//
// El servidor manda el programa tal como se escribió (un `qft` es una caja).
// Acá sólo se acomoda en columnas y se pinta: lo ya ejecutado, la sentencia
// actual y lo que falta. El enlace con la ejecución es el `group` (sentencia)
// de cada operación del bytecode, que llega comprimido por rachas.
const CIRC = { colW: 46, rowH: 30, gutter: 78, top: 10 };

function layoutCircuit(ev) {
  const src = ev.circuit;
  const n = ev.qubits.length;
  const next = new Array(n + 1).fill(0);   // próxima columna libre por cable (el último es el riel clásico)
  const items = src.items.map((it) => {
    const wires = [...it.c, ...it.t];
    let lo = 0, hi = n;
    const full = it.k === 'breakpoint' || it.k === 'flow' || it.k === 'assign';   // cruzan todos los cables
    if (!full) { lo = Math.min(...wires); hi = it.k === 'measure' ? n : Math.max(...wires); }
    let col = 0;
    for (let w = lo; w <= hi; w++) col = Math.max(col, next[w]);
    for (let w = lo; w <= hi; w++) next[w] = col + 1;
    return { ...it, col, lo, hi };
  });
  // Rachas [grupo, cuántas] → comienzos acumulados, para buscar el grupo de un pc.
  const starts = [], groups = [];
  for (let i = 0, pc = 0; i < src.groups.length; i += 2) { starts.push(pc); groups.push(src.groups[i]); pc += src.groups[i + 1]; }
  app.circ = { items, n, cols: Math.max(1, ...next), starts, groups, total: src.total, shown: -2 };
  $('circ-space').style.width = `${CIRC.gutter + app.circ.cols * CIRC.colW + 24}px`;
  $('circ-space').style.height = `${CIRC.top + (n + 1) * CIRC.rowH + 12}px`;
  $('circ-scroll').scrollLeft = 0;
  $('circ-info').textContent = src.total > items.length ? `first ${items.length} of ${src.total} operations` : `${items.length} operations · ${app.circ.cols} columns`;
}
/** Sentencia que está por ejecutarse (Infinity si el programa terminó). */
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
    ctx.fillStyle = '#7b8794'; ctx.font = `13px ${mono}`; ctx.textAlign = 'center';
    ctx.fillText('Compile a program to see its circuit', w / 2, h / 2);
    return;
  }
  const sc = $('circ-scroll'), { colW, rowH, gutter, top } = CIRC;
  const cur = currentGroup();
  // Seguir la ejecución: traer a la vista la primera caja de la sentencia actual.
  if (cur !== c.shown) {
    c.shown = cur;
    const it = c.items.find((i) => i.g === cur);
    if (it && $('chk-circ-follow').checked) {
      const x = it.col * colW;
      if (x < sc.scrollLeft || x + colW > sc.scrollLeft + sc.clientWidth - gutter) sc.scrollLeft = Math.max(0, x - (sc.clientWidth - gutter) / 3);
    }
  }
  const sx = sc.scrollLeft, sy = sc.scrollTop;
  const X = (col) => gutter + col * colW + colW / 2 - sx, Y = (wire) => top + wire * rowH + rowH / 2 - sy;
  const labels = app.compiled.qubits;

  // Cables: uno por qubit y, abajo, el riel clásico (doble línea).
  ctx.lineWidth = 1;
  for (let q = 0; q <= c.n; q++) {
    const y = Math.round(Y(q)) + 0.5;
    if (y < -rowH || y > h + rowH) continue;
    ctx.strokeStyle = q === c.n ? '#3a4757' : '#263242';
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
    const ink = now ? '#37e0c8' : done ? '#b9c6d6' : '#566579';
    const fill = now ? '#123a37' : done ? '#1b2533' : '#121923';
    ctx.strokeStyle = ink; ctx.fillStyle = ink; ctx.lineWidth = now ? 1.6 : 1;
    if (it.k === 'breakpoint') {
      ctx.setLineDash([3, 4]); ctx.strokeStyle = now ? '#37e0c8' : done ? '#2a8f82' : '#24504b';
      ctx.beginPath(); ctx.moveTo(x, Y(0) - rowH / 2 + 2); ctx.lineTo(x, Y(c.n) + 6); ctx.stroke();
      ctx.setLineDash([]);
      ctx.fillStyle = ctx.strokeStyle; ctx.font = `10px ${mono}`; ctx.fillText('⏸', x, Y(0) - rowH / 2 + 6);
      continue;
    }
    if (it.k === 'flow' || it.k === 'assign') {
      // Control de flujo: una línea de lado a lado con su texto en vertical.
      // Asignación: lo mismo, apoyada sobre el riel clásico.
      const flow = it.k === 'flow', tone = flow ? (now ? '#b48cff' : done ? '#8f74c9' : '#4b3f6b') : (now ? '#d7dee8' : done ? '#8a97a8' : '#4a5361');
      ctx.strokeStyle = tone; ctx.fillStyle = tone; ctx.lineWidth = flow ? 2 : 1;
      const y0 = Y(0) - rowH / 2 + 2, y1 = Y(c.n) + 6;
      ctx.beginPath(); ctx.moveTo(x - 9, y0); ctx.lineTo(x - 9, y1);
      if (flow) { const tip = it.l.startsWith('end') ? -5 : 5; ctx.moveTo(x - 9, y0); ctx.lineTo(x - 9 + tip, y0); ctx.moveTo(x - 9, y1); ctx.lineTo(x - 9 + tip, y1); }
      ctx.stroke();
      ctx.save(); ctx.translate(x + 3, (y0 + y1) / 2); ctx.rotate(-Math.PI / 2); ctx.font = `10px ${mono}`;
      ctx.fillText(it.l, 0, 0, y1 - y0 - 4); ctx.restore();
      continue;
    }
    // Línea vertical que une controles y targets (o el qubit medido con el riel clásico).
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
      const y = Y(it.t[0]);                 // CNOT / Toffoli: el clásico ⊕
      ctx.fillStyle = fill; ctx.beginPath(); ctx.arc(x, y, 8, 0, 7); ctx.fill(); ctx.stroke();
      ctx.beginPath(); ctx.moveTo(x - 8, y); ctx.lineTo(x + 8, y); ctx.moveTo(x, y - 8); ctx.lineTo(x, y + 8); ctx.stroke();
    } else {
      box(Y(it.t[0]) - 10, Y(it.t[0]) + 10, it.l.toUpperCase());
    }
    if (it.if) { ctx.fillStyle = '#b48cff'; ctx.font = `9px ${mono}`; ctx.fillText('if', x, Y(it.lo) - 15); }
  }
  ctx.restore();

  // Margen con los nombres de los qubits: fijo aunque se desplace el diagrama.
  ctx.fillStyle = '#0e131b'; ctx.fillRect(0, 0, gutter - 2, h);
  ctx.textAlign = 'right'; ctx.textBaseline = 'middle'; ctx.font = `10px ${mono}`;
  for (let q = 0; q <= c.n; q++) {
    const y = Y(q);
    if (y < -rowH || y > h + rowH) continue;
    ctx.fillStyle = q === c.n ? '#5f6b7a' : '#8a97a8';
    ctx.fillText(q === c.n ? 'classical' : labels[q] || `q${q}`, gutter - 8, y, gutter - 12);
  }
}
/** Elemento del diagrama bajo el mouse (coordenadas relativas al panel). */
function circuitItemAt(x, y) {
  const c = app.circ;
  if (!c || !app.compiled || x < CIRC.gutter) return null;
  const sc = $('circ-scroll');
  const col = Math.floor((x - CIRC.gutter + sc.scrollLeft) / CIRC.colW);
  const wire = Math.floor((y - CIRC.top + sc.scrollTop) / CIRC.rowH);
  return c.items.find((it) => it.col === col && wire >= it.lo && wire <= it.hi) || null;
}
/** Lleva el editor a una línea del programa y la resalta un momento. */
function revealLine(line) {
  if (app.doc !== 0) showDoc(0);
  const el = app.lineEls[line - 1];
  if (!el) return;
  if (Dock.isCollapsed('editor')) Dock.collapse('editor', false);
  const box = $('editor').getBoundingClientRect(), r = el.getBoundingClientRect();
  $('editor').scrollTop += r.top - box.top - box.height / 2;
  el.classList.add('peek');
  setTimeout(() => el.classList.remove('peek'), 1400);
}

function tick(time) {
  if (!Dock.isCollapsed('circuit')) drawCircuit();
  if (!Dock.isCollapsed('qubits')) drawQubits(time);
  if (app.out === 'spectrum' && !Dock.isHidden('output') && !Dock.isCollapsed('output')) drawSpectrum();
  requestAnimationFrame(tick);
}

// ─────────────────────────────────────────────────────────────────────────
// Bitácora
// ─────────────────────────────────────────────────────────────────────────
function log(cls, tag, text) {
  const box = $('log');
  const e = document.createElement('div');
  e.className = `entry ${cls}`;
  const t = document.createElement('span'); t.className = 'tag'; t.textContent = tag;
  e.append(t, document.createTextNode(text));
  box.append(e);
  // En la vista Learn la bitácora no está a la vista: los errores van también al cartel.
  if (cls.startsWith('err')) say(`Error · ${tag}`, text);
  while (box.children.length > 400) box.firstElementChild.remove();
  e.scrollIntoView({ block: 'nearest' });
  return e;
}
/** Las corridas consecutivas (un panel puede lanzar cientos) se resumen en una sola entrada. */
function logRun(text) {
  const last = $('log').lastElementChild;
  if (last?.dataset.runs) {
    last.dataset.runs = +last.dataset.runs + 1;
    last.firstElementChild.textContent = `run finished · ${last.dataset.runs} runs (latest)`;
    last.lastChild.textContent = text;
    return;
  }
  log('ok', 'run finished', text).dataset.runs = 1;
}
/** El mensaje que acompaña al programa: la tarjeta de la lección o el último breakpoint. */
function say(title, text) {
  const el = $('say');
  el.hidden = !title && !text;
  el.innerHTML = '';
  const b = document.createElement('b'); b.textContent = title;
  el.append(b, document.createTextNode(text ? ` ${text}` : ''));
}
/** Elige la pestaña del panel Output; con `reveal` lo trae a la vista (pasa a Lab si hace falta). */
function showOutput(tab, reveal = false) {
  app.out = tab;
  document.querySelectorAll('[data-out]').forEach((b) => b.classList.toggle('active', b.dataset.out === tab));
  $('out-log').hidden = tab !== 'log';
  $('out-spectrum').hidden = tab !== 'spectrum';
  $('spec-modes').hidden = tab !== 'spectrum';
  $('btn-log-clear').hidden = tab !== 'log';
  if (reveal) { if (app.mode !== 'lab') setMode('lab'); Dock.collapse('output', false); }
}
function setMode(mode) {
  app.mode = mode === 'lab' ? 'lab' : 'learn';
  document.body.dataset.mode = app.mode;
  document.querySelectorAll('[data-mode]').forEach((b) => b.classList.toggle('active', b.dataset.mode === app.mode));
  Dock.setHidden('output', app.mode === 'learn');
  try { localStorage.setItem('oxid-qr2.mode', app.mode); } catch { /* sin almacenamiento */ }
}
function toggleDrawer(open = $('drawer').hidden, focus = null) {
  $('drawer').hidden = !open;
  $('btn-engine').setAttribute('aria-expanded', String(open));
  $('btn-engine').classList.toggle('active', open);
  if (open && focus) $(focus).focus();
}

// ─────────────────────────────────────────────────────────────────────────
// Menú «Project», cajón del motor, modos de vista y paleta de comandos
// ─────────────────────────────────────────────────────────────────────────
function commands() {
  const click = (id) => () => $(id).click();
  const list = [
    ['Run to the end', click('btn-run')],
    ['Step: execute one statement', click('btn-step')],
    ['Step back: undo the last statement', click('btn-back')],
    ['Run to the next breakpoint', click('btn-next')],
    ['Back to the previous breakpoint', click('btn-prev')],
    ['Pause', click('btn-pause')],
    ['Reset the qubits', click('btn-reset')],
    ['Compile now', () => send(compileCmd())],
    ['Lessons in English', () => setLessonLanguage('en')],
    ['Lecciones en español (lessons in Spanish)', () => setLessonLanguage('es')],
    ...(lessonThread().next ? [['Next lesson', () => openEntry(lessonThread().next.id)]] : []),
    ...(lessonThread().previous ? [['Previous lesson', () => openEntry(lessonThread().previous.id)]] : []),
    // Lo mismo que hacer click sobre un qubit del visor.
    ...(app.compiled?.qubits || []).slice(0, 24).map((name, k) => [`Measure by hand: ${name}`, () => send({ cmd: 'collapse', qubit: k })]),
    ['New project…', click('btn-new')],
    ['Save a copy as my project…', click('btn-copy')],
    ['Open file from disk…', click('btn-open')],
    ['Export to OpenQASM 3', click('btn-export')],
    ['Estimate resources (fault-tolerant machine)', click('btn-estimate')],
    ['IBM Quantum: run on a real quantum computer', () => window.openIbm('run')],
    ['IBM Quantum: jobs and results', () => window.openIbm('jobs')],
    ['Help: getting started', () => openHelp('start')],
    ['Help: the .qr2 language', () => openHelp('language')],
    ['Help: controls and shortcuts', () => openHelp('shortcuts')],
    ['About oxid-qr2 (version)', () => openHelp('about')],
    ['Engine settings', () => toggleDrawer(true)],
    ['Noise model', () => toggleDrawer(true, 'eng-n1')],
    ['Animated run: toggle', () => { $('chk-anim').checked = !$('chk-anim').checked; }],
    ['View: Learn (only the essentials)', () => setMode('learn')],
    ['View: Lab (log, spectrum and every tool)', () => setMode('lab')],
    ['Show the log', () => showOutput('log', true)],
    ['Show the spectrum (amplitudes)', () => { setSpecMode('state'); showOutput('spectrum', true); }],
    ['Show the measurement histogram', () => { setSpecMode('shots'); showOutput('spectrum', true); }],
    ['Clear the log', click('btn-log-clear')],
    ['Wrap long lines: toggle', () => $('chk-wrap').click()],
    ['Reset layout', click('btn-layout-reset')],
  ];
  if (!$('btn-archive').hidden) list.push([`${$('btn-archive').textContent} this project`, click('btn-archive')], ['Delete this project', click('btn-delete')]);
  for (const o of $('sel-backend').options) if (!o.disabled) list.push([`Backend: ${o.textContent}`, () => { $('sel-backend').value = o.value; $('sel-backend').dispatchEvent(new Event('change')); }]);
  for (const o of $('sel-example').options) list.push([`Open: ${o.textContent}`, () => openEntry(o.value)]);
  return list;
}
function openPalette() {
  const box = $('palette'), input = $('palette-input'), out = $('palette-list');
  const all = commands();
  let shown = [], cur = 0;
  const paint = () => {
    const words = input.value.toLowerCase().split(/\s+/).filter(Boolean);
    shown = all.filter(([name]) => words.every((w) => name.toLowerCase().includes(w))).slice(0, 60);
    cur = Math.min(cur, Math.max(0, shown.length - 1));
    out.innerHTML = '';
    shown.forEach(([name], i) => {
      const b = document.createElement('button');
      b.textContent = name; b.setAttribute('role', 'option');
      b.classList.toggle('active', i === cur);
      b.onclick = () => run(i);
      out.append(b);
    });
    if (!shown.length) out.textContent = 'Nothing matches.';
    out.children[cur]?.scrollIntoView?.({ block: 'nearest' });
  };
  const close = () => { box.hidden = true; input.onkeydown = input.oninput = box.onclick = null; };
  const run = (i) => { const c = shown[i]; close(); if (c) c[1](); };
  input.value = ''; box.hidden = false; input.focus();
  input.oninput = () => { cur = 0; paint(); };
  input.onkeydown = (ev) => {
    if (ev.key === 'ArrowDown') { cur = Math.min(shown.length - 1, cur + 1); paint(); ev.preventDefault(); }
    else if (ev.key === 'ArrowUp') { cur = Math.max(0, cur - 1); paint(); ev.preventDefault(); }
    else if (ev.key === 'Enter') { ev.preventDefault(); run(cur); }
    else if (ev.key === 'Escape') { ev.stopPropagation(); close(); }
  };
  box.onclick = (ev) => { if (ev.target === box) close(); };
  paint();
}
function openHelp(page = 'start') {
  $('help').hidden = false;
  document.querySelectorAll('[data-help]').forEach((b) => b.classList.toggle('active', b.dataset.help === page));
  document.querySelectorAll('[data-help-page]').forEach((s) => (s.hidden = s.dataset.helpPage !== page));
  $('help').querySelector('.help-body').scrollTop = 0;
}
function initChrome() {
  $('btn-help').onclick = () => openHelp();
  $('btn-help-close').onclick = () => { $('help').hidden = true; };
  $('help').onclick = (ev) => { if (ev.target === $('help')) $('help').hidden = true; };
  document.querySelectorAll('[data-help]').forEach((b) => (b.onclick = () => openHelp(b.dataset.help)));
  // Menú desplegable: se cierra al elegir o al hacer click afuera.
  const menu = $('menu-project'), btn = menu.querySelector('.menu-btn'), list = menu.querySelector('.menu-list');
  const setMenu = (open) => { list.hidden = !open; btn.setAttribute('aria-expanded', String(open)); };
  btn.onclick = (ev) => { ev.stopPropagation(); setMenu(list.hidden); };
  list.addEventListener('click', () => setMenu(false));
  document.addEventListener('click', (ev) => { if (!menu.contains(ev.target)) setMenu(false); });
  $('btn-palette').onclick = () => setTimeout(openPalette, 0);
  $('btn-engine').onclick = () => toggleDrawer();
  $('btn-drawer-close').onclick = () => toggleDrawer(false);
  $('st-noise').onclick = () => toggleDrawer(true, 'eng-n1');
  document.querySelectorAll('[data-mode]').forEach((b) => (b.onclick = () => setMode(b.dataset.mode)));
  document.querySelectorAll('[data-out]').forEach((b) => (b.onclick = () => showOutput(b.dataset.out)));
  document.addEventListener('keydown', (ev) => {
    if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === 'k') { ev.preventDefault(); openPalette(); }
    else if (ev.key === 'F1') { ev.preventDefault(); openHelp(); }
    else if (ev.key === 'Escape') { setMenu(false); if (!$('palette').hidden) $('palette').hidden = true; else if (!$('help').hidden) $('help').hidden = true; else if (!$('ibm').hidden) window.closeIbm(); else toggleDrawer(false); }
  });
  let mode = 'learn';
  try { mode = localStorage.getItem('oxid-qr2.mode') || 'learn'; } catch { /* sin almacenamiento */ }
  setMode(mode);
  showOutput('log');
}

function setSpecMode(mode) {
  app.specMode = mode;
  document.querySelectorAll('[data-spec]').forEach((b) => b.classList.toggle('active', b.dataset.spec === mode));
}

// ─────────────────────────────────────────────────────────────────────────
// Proyectos propios: programa + formularios, guardados en este navegador
// ─────────────────────────────────────────────────────────────────────────
//
// Un proyecto es `{ main, backend, archived, files: { nombre: texto } }` en
// localStorage. Sus formularios viajan al servidor con cada `compile` (campo
// `assets`), así que no hace falta escribir nada en el disco del servidor.
const PROJECTS_KEY = 'oxid-qr2.projects.v1';
const NAME_RE = /^[A-Za-z_][A-Za-z0-9_-]{0,39}$/;

function loadProjects() {
  try {
    const all = JSON.parse(localStorage.getItem(PROJECTS_KEY) || '{}');
    return all && typeof all === 'object' ? all : {};
  } catch { return {}; }
}
function storeProjects(all) {
  try { localStorage.setItem(PROJECTS_KEY, JSON.stringify(all)); return true; } catch {
    log('err', 'projects', 'Could not save in the browser (storage full or disabled).');
    return false;
  }
}
/** Vuelca al almacenamiento lo que está en las pestañas del proyecto abierto. */
function saveProject() {
  if (!app.project) return;
  const all = loadProjects();
  const files = {};
  for (const d of app.docs) if (d.kind === 'qr2' || (d.kind === 'html' && d.local)) files[d.name] = d.text;
  all[app.project] = { ...all[app.project], main: app.docs[0].name, backend: $('sel-backend').value, files };
  storeProjects(all);
}
let saveTimer = 0;
function scheduleSave() {
  if (!app.project) return;
  clearTimeout(saveTimer);
  saveTimer = setTimeout(saveProject, 400);
}

/** Pide un nombre válido y libre. Devuelve null si se cancela. */
function askName(message, suggestion, taken) {
  for (let text = suggestion; ;) {
    text = prompt(message, text);
    if (text == null) return null;
    text = text.trim();
    if (!NAME_RE.test(text)) message = 'Invalid name: use letters, digits, hyphens and underscores (starting with a letter).';
    else if (taken(text)) message = `“${text}” already exists. Pick another name.`;
    else return text;
  }
}

function refreshSelector(selected) {
  const sel = $('sel-example');
  const all = loadProjects();
  sel.innerHTML = '';
  const group = (label, entries) => {
    if (!entries.length) return;
    const g = document.createElement('optgroup');
    g.label = label;
    for (const [value, text] of entries) g.append(new Option(text, value));
    sel.append(g);
  };
  const names = Object.keys(all).sort((x, y) => x.localeCompare(y));
  group('My projects', names.filter((n) => !all[n].archived).map((n) => [`p:${n}`, n]));
  const done = lessonsDone();
  // En inglés, una lección todavía sin traducir se abre en español y lo dice.
  const label = (e) => `${e.title}${e.lang !== app.lang ? ` (${e.lang})` : ''}${done.has(e.id) ? '  ✓' : ''}`;
  group('Lessons', app.examples.map((e) => [e.id, label(e)]));
  group('Archived', names.filter((n) => all[n].archived).map((n) => [`p:${n}`, `${n} (archived)`]));
  if (selected) sel.value = selected;
  const p = app.project && all[app.project];
  $('btn-archive').hidden = $('btn-delete').hidden = !p;
  if (p) $('btn-archive').textContent = p.archived ? 'Restore' : 'Archive';
}

/** Abre lo elegido en el selector: `p:<nombre>` es un proyecto, el resto lecciones. */
function openEntry(value) {
  clearTimeout(saveTimer);
  saveProject();
  if (value.startsWith('p:')) openProject(value.slice(2)); else loadExample(value);
  history.replaceState(null, '', `#${encodeURIComponent(value)}`);
}

function openProject(name) {
  const p = loadProjects()[name];
  if (!p) return loadExample(app.examples[0].id);
  app.project = name;
  showNextLesson(false);
  setSource(p.main, p.files[p.main] ?? '');
  for (const [file, text] of Object.entries(p.files)) {
    if (file !== p.main) app.docs.push({ kind: 'html', local: true, name: file, panel: file.replace(/\.html$/, ''), text, original: text });
  }
  renderTabs();
  if (p.backend && [...$('sel-backend').options].some((o) => o.value === p.backend && !o.disabled)) $('sel-backend').value = p.backend;
  app.params = {};
  const card = $('lesson-card');
  card.innerHTML = '';
  const h = document.createElement('h4'); h.textContent = `Project · ${name}`;
  card.append(h, document.createTextNode(`${Object.keys(p.files).length} file(s). It saves itself in this browser as you type. “＋ form” adds an HTML panel; “export QASM” takes it to other tools.${p.archived ? ' It is archived: “restore” puts it back in the main list.' : ''}`));
  say(`Project · ${name}`, 'Your own program. It saves itself in this browser as you type.');
  $('log').innerHTML = '';
  setSpecMode('state');
  refreshSelector(`p:${name}`);
  recompile();
}

const NEW_PROGRAM = (name) => `// Project “${name}” — your own .qr2 program.
// It saves itself in this browser. “＋ form” adds an HTML panel.
param theta = 1.0;       // a form can change this value

qreg q[2];
creg c[2];

ry(theta) q[0];          // q[0] becomes cos(θ/2)|0> + sin(θ/2)|1>
cnot q[0], q[1];         // and drags q[1] along: an entangled pair
breakpoint "Entangled pair. Change theta and watch P(|1>) move.";
measure q -> c;
`;
const NEW_FORM = (name) => `<!-- Form “${name}”. Plain HTML + JS, isolated in an iframe.
     It talks to the IDE only through the \`qr2\` object (see lesson 8, the hello-form lesson). -->
<h3 style="margin:0 0 6px">${name}</h3>
<div id="params"></div>
<div class="row">
  <label>Runs <input id="n" type="number" value="100" min="1" max="2000"></label>
  <button id="go" class="primary">Run</button>
</div>
<table><thead><tr><th>outcome</th><th>count</th></tr></thead><tbody id="out"></tbody></table>

<script>
const valores = {};

// One control per program \`param\`: they build themselves.
function controles(params) {
  const caja = document.getElementById('params');
  caja.textContent = '';
  for (const p of params) {
    valores[p.name] = p.value;
    const fila = document.createElement('div'); fila.className = 'row';
    const label = document.createElement('label'); label.textContent = p.name + ' ';
    const input = document.createElement('input');
    input.type = 'number'; input.step = 'any'; input.value = p.value;
    input.oninput = () => { valores[p.name] = +input.value; };
    label.append(input); fila.append(label); caja.append(fila);
  }
}
qr2.compile().then((prog) => controles(prog.params));

document.getElementById('go').onclick = async () => {
  qr2.setParams(valores);          // 1. inject the form values
  await qr2.compile();             // 2. compile the program in the editor
  const cuentas = {};
  for (let i = 0; i < +document.getElementById('n').value; i++) {
    const fin = await qr2.run();   // 3. run and read the classical registers
    const clave = Object.entries(fin.cregs).map(([k, v]) => k + ' = ' + v).join(', ');
    cuentas[clave] = (cuentas[clave] || 0) + 1;
  }
  const cuerpo = document.getElementById('out');
  cuerpo.textContent = '';
  for (const [clave, veces] of Object.entries(cuentas).sort((a, b) => b[1] - a[1])) {
    const tr = document.createElement('tr');
    for (const texto of [clave, veces]) { const td = document.createElement('td'); td.textContent = texto; tr.append(td); }
    cuerpo.append(tr);
  }
};
<\/script>
`;

function createProject(name, main, files) {
  const all = loadProjects();
  all[name] = { main, backend: $('sel-backend').value, archived: false, files };
  if (!storeProjects(all)) return;
  app.project = null;               // lo abierto antes no debe pisar al nuevo
  openEntry(`p:${name}`);
}
function newProject() {
  const name = askName('Name of the new project:', 'my_project', (n) => n in loadProjects());
  if (name) createProject(name, `${name}.qr2`, { [`${name}.qr2`]: NEW_PROGRAM(name) });
}
/** Guarda lo que está abierto (lección, archivo o proyecto) como un proyecto nuevo. */
function saveCopy() {
  const base = (app.project || app.docs[0].name.replace(/\.[^.]*$/, '').replace(/[^A-Za-z0-9_-]/g, '_').replace(/^[^A-Za-z_]+/, '') || 'project') + '_copy';
  const name = askName('Save a copy as a project:', base, (n) => n in loadProjects());
  if (!name) return null;
  const files = {};
  for (const d of app.docs) if (d.kind === 'qr2' || d.kind === 'html') files[d.name] = d.text;
  createProject(name, app.docs[0].name, files);
  return name;
}
function addForm() {
  // Un formulario pertenece a un proyecto: una lección se copia primero.
  if (!app.project && !saveCopy()) return;
  const taken = (n) => app.docs.some((d) => d.name === `${n}.html`) || new RegExp(`\\bui\\s+${n}\\b`).test(app.docs[0].text);
  const name = askName('Name of the form (it will also be the panel name):', 'panel', (n) => !/^[A-Za-z_]\w*$/.test(n) || taken(n));
  if (!name) return;
  const main = app.docs[0];
  // La declaración va en el idioma del programa.
  const isQasm = /^\s*(\/\/[^\n]*\n|\/\*[\s\S]*?\*\/|\s)*OPENQASM/.test(main.text);
  main.text = main.text.replace(/\s*$/, '\n') + (isQasm ? `// @qr2 ui ${name} "${name}.html"\n` : `\n// Project form: edit it in the “${name}.html” tab.\nui ${name} = html "${name}.html";\n`);
  const text = NEW_FORM(name);
  app.docs.splice(1 + app.docs.filter((d) => d.kind === 'html').length, 0, { kind: 'html', local: true, name: `${name}.html`, panel: name, text, original: text });
  saveProject();
  showDoc(app.docs.findIndex((d) => d.name === `${name}.html`));
  recompile();
}
function removeForm() {
  const d = curDoc();
  if (!app.project || d.kind !== 'html' || !d.local || !confirm(`Remove the form “${d.name}” from the project?`)) return;
  const file = d.name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  // Se van el archivo y la sentencia que lo declaraba (en .qr2 o en OpenQASM).
  app.docs[0].text = app.docs[0].text
    .replace(new RegExp(`^[ \\t]*// (?:Formulario propio|Project form):[^\\n]*\\n(?=[ \\t]*ui\\s+\\w+\\s*=\\s*html\\s*"${file}")`, 'm'), '')
    .replace(new RegExp(`^[ \\t]*(ui\\s+\\w+\\s*=\\s*html\\s*"${file}"\\s*;|(?://\\s*@|pragma\\s+)qr2\\s+ui\\s+\\w+\\s+"${file}")[ \\t]*\\n?`, 'm'), '');
  app.docs.splice(app.doc, 1);
  saveProject();
  showDoc(0);
  recompile();
}
function toggleArchive() {
  const all = loadProjects();
  if (!app.project || !all[app.project]) return;
  saveProject();
  const again = loadProjects();
  again[app.project].archived = !again[app.project].archived;
  storeProjects(again);
  refreshSelector(`p:${app.project}`);
  log('info', 'project', again[app.project].archived ? `“${app.project}” archived: it is now in the “Archived” group of the selector.` : `“${app.project}” restored.`);
}
function deleteProject() {
  const name = app.project;
  if (!name || !confirm(`Delete the project “${name}” and its forms? This cannot be undone.`)) return;
  clearTimeout(saveTimer);
  const all = loadProjects();
  delete all[name];
  storeProjects(all);
  app.project = null;
  openEntry(app.examples[0].id);
}

// ── Idioma de las lecciones ──────────────────────────────────────────────
const LANG_KEY = 'oxid-qr2.lang';
/** El idioma elegido; la primera vez, el del navegador. */
function lessonLanguage() {
  let lang = null;
  try { lang = localStorage.getItem(LANG_KEY); } catch { /* sin almacenamiento */ }
  return lang === 'es' || lang === 'en' ? lang : (navigator.language || 'en').toLowerCase().startsWith('es') ? 'es' : 'en';
}
/** Una lección por id en el idioma pedido; la que no esté traducida, en español. */
function lessonsIn(lang) {
  const all = app.allExamples || [];
  return all.filter((e) => e.lang === 'es').map((es) => all.find((e) => e.id === es.id && e.lang === lang) || es);
}
/** Cambia el idioma, lo recuerda y vuelve a abrir la lección en ese idioma. */
function setLessonLanguage(lang) {
  app.lang = lang === 'es' ? 'es' : 'en';
  try { localStorage.setItem(LANG_KEY, app.lang); } catch { /* sin almacenamiento */ }
  $('sel-lang').value = app.lang;
  app.examples = lessonsIn(app.lang);
  if (!app.examples.length) return;
  if (!app.project && app.lesson) loadExample(app.lesson); else refreshSelector($('sel-example').value);
}

// ── El hilo entre lecciones ──────────────────────────────────────────────
const DONE_KEY = 'oxid-qr2.lessons-done';
function lessonsDone() {
  try { return new Set(JSON.parse(localStorage.getItem(DONE_KEY) || '[]')); } catch { return new Set(); }
}
/** La lección abierta (o `null` si es un proyecto) y la que le sigue. */
function lessonThread() {
  const i = app.project ? -1 : app.examples.findIndex((e) => e.id === app.lesson);
  return { current: app.examples[i] || null, previous: app.examples[i - 1] || null, next: i >= 0 ? app.examples[i + 1] || null : null };
}
/** Muestra (o esconde) la franja «qué sigue» bajo el mensaje de la lección. */
function showNextLesson(show) {
  const { current, next } = lessonThread();
  const box = $('next-lesson');
  box.hidden = !show || !current || !current.next;
  if (box.hidden) return;
  $('next-why').textContent = current.next;
  const b = $('btn-next-lesson');
  b.textContent = next ? `Next: ${next.title} →` : 'New project…';
  b.onclick = () => (next ? openEntry(next.id) : $('btn-new').click());
}
/** Una corrida terminó: la lección queda marcada como hecha y aparece la siguiente. */
function lessonDone() {
  const { current } = lessonThread();
  if (!current) return;
  const done = lessonsDone();
  if (!done.has(current.id)) {
    done.add(current.id);
    try { localStorage.setItem(DONE_KEY, JSON.stringify([...done])); } catch { /* sin almacenamiento */ }
    refreshSelector(current.id);
  }
  showNextLesson(true);
}

function loadExample(id) {
  const ex = app.examples.find((e) => e.id === id);
  if (!ex) return;
  app.project = null;
  app.lesson = id;
  showNextLesson(false);
  refreshSelector(id);
  setSource(ex.file, ex.source);
  // `camps` es el backend MPS con el interruptor «Absorber Cliffords» encendido.
  $('sel-backend').value = ex.backend === 'camps' ? 'mps' : ex.backend;
  if (ex.backend === 'camps' || ex.backend === 'mps') $('eng-camps').checked = ex.backend === 'camps';
  if ($('sel-backend').selectedOptions[0]?.disabled) $('sel-backend').value = 'exact';
  // Una lección puede pedir ruido (`//! ruido: …`); las demás vuelven al caso ideal.
  const noise = ex.noise || [0, 0, 0];
  ['eng-n1', 'eng-n2', 'eng-nr'].forEach((id, i) => { $(id).value = +(noise[i] * 100).toFixed(4); });
  app.params = {};
  const card = $('lesson-card');
  card.innerHTML = '';
  const h = document.createElement('h4'); h.textContent = ex.title;
  card.append(h, document.createTextNode(ex.card));
  say(ex.title, ex.card);
  $('log').innerHTML = '';
  setSpecMode('state');
  recompile();
}

// ─────────────────────────────────────────────────────────────────────────
// Utilidades y cableado de eventos
// ─────────────────────────────────────────────────────────────────────────
function fmtBytes(b) {
  if (b < 1024) return `${b} B`;
  if (b < 1 << 20) return `${(b / 1024).toFixed(1)} KB`;
  if (b < 2 ** 30) return `${(b / 2 ** 20).toFixed(1)} MB`;
  return `${(b / 2 ** 30).toFixed(2)} GB`;
}
function fmtMs(ms) { return ms < 1 ? `${(ms * 1000).toFixed(0)} µs` : ms < 1000 ? `${ms.toFixed(1)} ms` : `${(ms / 1000).toFixed(2)} s`; }
function fmtRate(v) { return v >= 1e6 ? `${(v / 1e6).toFixed(2)} M` : v >= 1e3 ? `${(v / 1e3).toFixed(1)} k` : v.toFixed(0); }

function bindTooltip(canvasId, tipId, pick) {
  const cv = $(canvasId), tip = $(tipId);
  cv.addEventListener('mousemove', (ev) => {
    const r = cv.getBoundingClientRect();
    const text = pick(ev, r);
    tip.hidden = !text;
    if (text) {
      tip.textContent = text;
      tip.style.left = `${Math.max(2, Math.min(r.width - tip.offsetWidth - 4, ev.clientX - r.left + 14))}px`;
      tip.style.top = `${Math.max(2, Math.min(r.height - tip.offsetHeight - 4, ev.clientY - r.top + 12))}px`;
    }
  });
  cv.addEventListener('mouseleave', () => { tip.hidden = true; app.hover = -1; });
}

function init() {
  // Diagrama: la capa de scroll recibe el mouse (el canvas queda debajo).
  {
    const sc = $('circ-scroll'), tip = $('tip3');
    const at = (ev) => { const r = sc.getBoundingClientRect(); return [circuitItemAt(ev.clientX - r.left, ev.clientY - r.top), r]; };
    sc.addEventListener('mousemove', (ev) => {
      const [it, r] = at(ev);
      tip.hidden = !it;
      if (!it) return;
      const where = it.k === 'breakpoint' || it.k === 'flow' || it.k === 'assign' ? '' : `\n${[...it.c.map((q) => `● ${app.compiled.qubits[q]}`), ...it.t.map((q) => app.compiled.qubits[q])].join('  ')}`;
      tip.textContent = `${it.k === 'breakpoint' ? `breakpoint: ${it.l}` : it.l}${where}${it.if ? `\nif (${it.if})` : ''}\nline ${it.ln} · click to go there`;
      tip.style.left = `${Math.max(2, Math.min(r.width - tip.offsetWidth - 4, ev.clientX - r.left + 14))}px`;
      tip.style.top = `${Math.max(2, Math.min(r.height - tip.offsetHeight - 4, ev.clientY - r.top + 12))}px`;
    });
    sc.addEventListener('mouseleave', () => { tip.hidden = true; });
    sc.addEventListener('click', (ev) => { const [it] = at(ev); if (it) revealLine(it.ln); });
  }
  app.docs = [{ kind: 'qr2', name: 'programa.qr2', text: '' }];
  Dock.init({ root: $('dock'), store: $('panel-store'), storageKey: 'oxid-qr2.layout.v2', narrowOpen: ['editor', 'qubits'] });
  Dock.setHidden('ui', true);
  initChrome();
  $('btn-layout-reset').onclick = () => Dock.reset();

  const src = $('src');
  src.addEventListener('input', () => {
    const d = curDoc(), wasEdited = d.text !== d.original;
    if (d.kind === 'export') { src.value = d.text; return; } // copia de sólo lectura
    d.text = src.value;
    app.dirty = true; app.errorLine = 0;
    if (d.kind === 'html' && !d.local && wasEdited !== (d.text !== d.original)) renderTabs();
    refreshEditor();
    scheduleSave();
  });
  src.addEventListener('keydown', (ev) => {
    if (ev.key === 'Tab') { ev.preventDefault(); document.execCommand('insertText', false, '  '); }
    if (ev.key === 'Enter' && (ev.ctrlKey || ev.metaKey)) { ev.preventDefault(); send(compileCmd()); }
  });
  let wrap = false;
  try { wrap = localStorage.getItem('oxid-qr2.wrap') === '1'; } catch { /* sin almacenamiento */ }
  setWrap(wrap);
  $('chk-wrap').onchange = (ev) => setWrap(ev.target.checked);

  $('btn-run').onclick = () => exec({ cmd: 'run', delay_ms: $('chk-anim').checked ? 90 : 0 });
  $('btn-step').onclick = () => exec({ cmd: 'step' });
  $('btn-back').onclick = () => send({ cmd: 'step_back' });
  $('btn-prev').onclick = () => send({ cmd: 'prev_breakpoint' });
  $('btn-next').onclick = () => exec({ cmd: 'next_breakpoint' });
  $('btn-pause').onclick = () => send({ cmd: 'pause' });
  $('btn-reset').onclick = () => exec({ cmd: 'reset' });
  $('btn-log-clear').onclick = () => { $('log').innerHTML = ''; };
  $('sel-example').onchange = (ev) => openEntry(ev.target.value);
  $('sel-lang').onchange = (ev) => setLessonLanguage(ev.target.value);
  $('btn-new').onclick = newProject;
  $('btn-copy').onclick = saveCopy;
  $('btn-archive').onclick = toggleArchive;
  $('btn-delete').onclick = deleteProject;
  $('sel-backend').addEventListener('change', scheduleSave);
  window.addEventListener('beforeunload', saveProject);
  $('btn-estimate').onclick = () => send({ cmd: 'estimate', source: app.docs[0].text, params: app.params, assets: editedAssets() });
  $('btn-export').onclick = () => {
    send({ cmd: 'export', source: app.docs[0].text, params: app.params, assets: editedAssets() });
  };
  // Abrir un programa del disco (.qr2 u OpenQASM): el idioma se detecta solo.
  $('btn-open').onclick = () => $('file-open').click();
  $('file-open').onchange = async (ev) => {
    const file = ev.target.files[0];
    ev.target.value = '';
    if (!file) return;
    if (file.size > 2 * 2 ** 20) return log('err', 'open', `“${file.name}” is larger than 2 MB`);
    saveProject();
    app.project = null;
    app.lesson = null;                // un archivo del disco no es parte del recorrido
    showNextLesson(false);
    refreshSelector('');
    setSource(file.name, await file.text());
    app.params = {};
    $('lesson-card').innerHTML = '';
    $('log').innerHTML = '';
    say(file.name, 'Opened from your disk.');
    log('info', 'file opened', `${file.name} · compiled with the selected backend`);
    recompile();
  };

  // Cualquier cambio de motor recompila en caliente: no hay que reiniciar nada.
  for (const id of ['sel-backend', 'eng-fusion', 'eng-global', 'eng-tile', 'eng-chi', 'eng-cut', 'eng-camps', 'eng-ram', 'eng-n1', 'eng-n2', 'eng-nr']) $(id).addEventListener('change', recompile);
  $('eng-chi').addEventListener('input', () => { $('eng-chi-val').textContent = $('eng-chi').value; });
  $('eng-cut').addEventListener('input', () => { $('eng-cut-val').textContent = `1e-${$('eng-cut').value}`; });
  syncBackendUi();

  $('cv-qubits').addEventListener('click', (ev) => { const k = qubitAt(ev); if (k >= 0 && app.compiled) send({ cmd: 'collapse', qubit: k }); });
  bindTooltip('cv-qubits', 'tip', (ev) => {
    const k = app.hover = qubitAt(ev);
    if (k < 0) return '';
    const q = app.frame.qubits, p1 = q[k * 5];
    return `${app.compiled?.qubits[k] ?? 'q' + k}\nP(|1⟩) = ${(p1 * 100).toFixed(2)}%\nBloch = (${q[k * 5 + 1].toFixed(3)}, ${q[k * 5 + 2].toFixed(3)}, ${(1 - 2 * p1).toFixed(3)})\nφ = ${(q[k * 5 + 3] * 180 / Math.PI).toFixed(1)}°\npurity = ${q[k * 5 + 4].toFixed(4)}\n(click: collapse)`;
  });
  bindTooltip('cv-spec', 'tip2', (ev, r) => {
    const x = ev.clientX - r.left;
    return specHit.find((b) => x >= b.x && x < b.x + b.w)?.text || '';
  });
  document.querySelectorAll('[data-spec]').forEach((b) => (b.onclick = () => setSpecMode(b.dataset.spec)));
  window.addEventListener('message', onPanelMessage);

  connect();
  requestAnimationFrame(tick);

  const system = fetch('/api/system').then((r) => r.json()).then((sys) => {
    app.system = sys;
    $('about-version').textContent = $('about-version-2').textContent = sys.version ? `v${sys.version}` : '–';
    $('about-system').textContent = `${sys.os}/${sys.arch} · ${sys.cores} cores · ${(sys.ram_bytes / 2 ** 30).toFixed(0)} GB RAM · Metal GPU: ${sys.metal ? 'yes' : 'no'}`;
    $('eng-ram').value = (sys.ram_guard_bytes / 2 ** 30).toFixed(1);
    $('eng-ram').max = (sys.ram_bytes / 2 ** 30).toFixed(1);
    $('eng-system').textContent = `${(sys.ram_bytes / 2 ** 30).toFixed(0)} GB RAM · ${sys.cores} cores · ${sys.os}/${sys.arch} · Metal GPU: ${sys.metal ? 'yes' : 'no'}`;
    const metal = [...$('sel-backend').options].find((o) => o.value === 'metal');
    metal.disabled = !sys.metal;
    if (!sys.metal) metal.textContent += ' — not available';
  }).catch(() => {});

  Promise.all([fetch('/api/examples').then((r) => r.json()), system]).then(([every]) => {
    app.allExamples = every;
    app.lang = lessonLanguage();
    $('sel-lang').value = app.lang;
    const list = app.examples = lessonsIn(app.lang);
    // Deep-link: `#<id-de-lección>[:run]` o `#p:<proyecto>` (así sobrevive a una recarga).
    const hash = decodeURIComponent(location.hash.slice(1));
    const run = hash.endsWith(':run');
    const target = run ? hash.slice(0, -4) : hash;
    const known = (target.startsWith('p:') && target.slice(2) in loadProjects()) || list.some((e) => e.id === target);
    const start = () => {
      if (!app.ws) return setTimeout(start, 60);
      openEntry(known ? target : list[0].id);
      if (run) exec({ cmd: 'run', delay_ms: 0 });
    };
    start();
  }).catch(() => {
    $('sel-example').innerHTML = '<option>Lessons unavailable</option>';
    say('Could not load the lessons.', 'The simulator (oxid-qr2d) did not answer. Check that it is still running, then reload this page.');
  });
}
init();

// Lo que usan los módulos vecinos (ibm.js).
window.qr2ide = { app, esc };
