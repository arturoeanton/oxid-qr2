// The editor: highlighting, tabs and parameters.
import { $, app, saveFile, keyNames } from './state.js';
import { saveSetting } from './store.js';
import { recompile } from './engine.js';
import { leaveProgram } from './session.js';
import { addForm, removeForm } from './projects.js';
import { markTwin, refreshTwin } from './twin.js';

// ─────────────────────────────────────────────────────────────────────────
// Editor: a transparent textarea over coloured lines (one <div> per line)
// ─────────────────────────────────────────────────────────────────────────
const KW = new Set(['qreg', 'creg', 'let', 'param', 'ui', 'html', 'for', 'in', 'if', 'while', 'switch', 'case', 'default', 'def', 'array', 'delay', 'box', 'duration', 'ctrl', 'inv', 'compute', 'action', 'uncompute',
  // OpenQASM
  'OPENQASM', 'include', 'qubit', 'bit', 'gate', 'input', 'output', 'const', 'int', 'uint', 'float', 'angle', 'bool', 'else', 'negctrl', 'pow', 'pragma', 'true', 'false']);
const GATES = new Set(['U', 'u', 'u1', 'u2', 'u3', 'sx', 'sxdg', 'id', 'gphase', 'ch', 'crx', 'cry', 'crz', 'cu', 'cswap', 'rzz', 'rxx', 'h', 'x', 'y', 'z', 's', 'sdg', 't', 'tdg', 'rx', 'ry', 'rz', 'phase', 'p', 'cnot', 'cx', 'cz', 'cy', 'cphase', 'cp', 'ccx', 'toffoli', 'swap', 'qft', 'iqft', 'aqft', 'mod_mul']);
const MEAS = new Set(['measure', 'measure_reset', 'breakpoint', 'reset', 'barrier']);
const FNS = new Set(['pow_mod', 'mod_inv', 'gcd', 'sqrt', 'sin', 'cos', 'tan', 'asin', 'acos', 'atan', 'exp', 'ln', 'floor', 'ceil', 'round', 'log2', 'min', 'max', 'pow', 'len']);
const TOKEN = /(\/\/[^\n]*|\/\*[\s\S]*?\*\/)|("""[\s\S]*?(?:"""|$)|"(?:[^"\\\n]|\\[\s\S])*"?)|(\b\d+(?:\.\d+)?(?:[eE][+-]?\d+)?\b)|([A-Za-z_]\w*)/g;
export const esc = (s) => s.replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));

/** Returns the coloured HTML of every line. A multi-line token (block
 *  comment, triple-quoted HTML) is split into one <span> per line. */
export function highlightLines(src) {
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

// Minimal highlighting for panel HTML: comments, tags, attributes and strings.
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

// ── Tabs: the .qr2 and, next to it, the HTML of every panel that comes from a file ──
/** Is it an OpenQASM program? (the compiler decides the same way) */
export const isQasm = (text) => /^(\ufeff|\s|\/\/[^\n]*\n|\/\*[\s\S]*?\*\/)*(OPENQASM|(include|defcalgrammar|qubit|bit)\b)/.test(text);
export const curDoc = () => app.docs[app.doc];
export function renderTabs() {
  const box = $('doc-tabs');
  box.innerHTML = '';
  app.docs.forEach((d, i) => {
    const b = document.createElement('button');
    b.className = `tab${i === app.doc ? ' active' : ''}${d.kind === 'html' && !d.local && d.text !== d.original ? ' edited' : ''}`;
    b.textContent = d.name;
    b.setAttribute('role', 'tab');
    b.setAttribute('aria-selected', String(i === app.doc));
    b.title = d.kind === 'html' ? `HTML of the “${d.panel}” panel. You can edit it: Compile (${keyNames('Ctrl Enter')}) reloads it.`
      : d.news ? 'The version that comes with oxid-qr2 now (read-only: yours is in the other tab)'
      : d.kind === 'export' ? 'Translation of the program (read-only: a copy to take away)' : 'Program';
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
  if (d.kind !== 'export') mini('＋ form', 'Adds a new HTML form to the project, declared with `ui`', addForm);
  if (d.kind === 'html' && !d.local && d.text !== d.original) {
    const b = document.createElement('button');
    b.className = 'mini'; b.textContent = 'discard changes';
    b.onclick = () => { curDoc().text = curDoc().original; showDoc(app.doc); recompile(); };
    box.append(b);
  }
  if (d.kind === 'export' && !d.news) {
    mini('open as program', 'Opens this translation as a program of its own, to run and change it', () => document.dispatchEvent(new CustomEvent('qr2:open-text', { detail: { name: d.name.replace('.export.', '.').replace('.hardware.', '.'), text: d.text } })));
    mini('download', 'Saves this translation as a file', () => saveFile(d.name, d.text));
    if (/^include "qr2\.inc";/m.test(d.text)) mini('qr2.inc', 'Saves the gates that this program includes. Keep the file next to the program: other tools need it, oxid-qr2 has it already', async () => saveFile('qr2.inc', await (await fetch('qr2.inc')).text()));
  }
}
export function showDoc(index) {
  app.doc = Math.min(index, app.docs.length - 1);
  $('src').value = curDoc().text;
  $('editor').scrollTop = 0; $('editor').scrollLeft = 0;
  $('param-strip').classList.toggle('off-doc', app.doc !== 0);
  renderTabs();
  refreshEditor();
}
/** After compiling: one tab per panel declared with `html "file.html"`. */
export function syncDocs(ui) {
  const current = curDoc().name;
  const docs = [app.docs[0]];
  for (const u of ui) {
    if (!u.file || docs.some((d) => d.name === u.file)) continue;
    const old = app.docs.find((d) => d.kind === 'html' && d.name === u.file);
    // Project files take precedence; an edited one keeps the original we already
    // knew; otherwise, what was compiled IS the original.
    docs.push(old && (old.local || old.text !== old.original) ? Object.assign(old, { panel: u.name }) : { kind: 'html', name: u.file, panel: u.name, text: u.html, original: u.html });
  }
  // Project forms the program does not declare (yet): they stay open.
  docs.push(...app.docs.filter((d) => d.kind === 'html' && d.local && !docs.includes(d)));
  // The exported translation (if any) stays open until another program is loaded.
  docs.push(...app.docs.filter((d) => d.kind === 'export'));
  app.docs = docs;
  const at = docs.findIndex((d) => d.name === current);
  if (at < 0) showDoc(0);
  else { app.doc = at; renderTabs(); }
}

/** Redraws only the lines that changed: a long program costs the same per key as a short one. */
let painted = [];
function paintLines(hl, lines) {
  const row = (html) => `<div class="ln">${html}</div>`;
  let from = 0, same = 0;
  const most = Math.min(painted.length, lines.length);
  while (from < most && painted[from] === lines[from]) from++;
  while (same < most - from && painted[painted.length - 1 - same] === lines[lines.length - 1 - same]) same++;
  if (from + same < most / 2) hl.innerHTML = lines.map(row).join('');
  else {
    const after = hl.children[painted.length - same] || null;
    for (let n = painted.length - same - from; n > 0; n--) hl.children[from].remove();
    const fresh = document.createElement('template');
    fresh.innerHTML = lines.slice(from, lines.length - same).map(row).join('');
    hl.insertBefore(fresh.content, after);
  }
  painted = lines;
}

export function refreshEditor() {
  const hl = $('hl');
  const lines = /\.html$/.test(curDoc().name) ? highlightHtml($('src').value) : highlightLines($('src').value);
  paintLines(hl, lines);
  app.lineEls = hl.children;
  // Width of the number column according to the number of lines.
  $('editor').style.setProperty('--gutter', `${Math.max(3, String(app.lineEls.length).length + 1)}ch`);
  markLines(false);
  refreshTwin();
}
/** Marks the active / error / `param` line and, if asked, brings it into view. */
export function markLines(follow) {
  $('hl').querySelectorAll('.active, .error, .param').forEach((e) => e.classList.remove('active', 'error', 'param'));
  if (app.doc !== 0) return; // line marks belong to the .qr2
  for (const p of app.compiled?.params || []) app.lineEls[p.line - 1]?.classList.add('param');
  markTwin();
  const active = app.lineEls[app.activeLine - 1], error = app.lineEls[app.errorLine - 1];
  if (active) active.classList.add('active');
  if (error) error.classList.add('error');
  const target = error || (follow && document.activeElement !== $('src') ? active : null);
  if (target && Dock.isOpen('editor')) {
    const box = $('editor').getBoundingClientRect(), r = target.getBoundingClientRect();
    if (r.top < box.top + 4 || r.bottom > box.bottom - 24) $('editor').scrollTop += r.top - box.top - box.height / 2;
  }
}
/** Puts the caret at the start of a line of the program, in view. */
export function revealSource(line) {
  const src = $('src'), at = src.value.split('\n').slice(0, line - 1).reduce((n, r) => n + r.length + 1, 0);
  src.focus({ preventScroll: true });
  src.setSelectionRange(at, at);
  const box = $('editor').getBoundingClientRect(), r = app.lineEls[line - 1]?.getBoundingClientRect();
  if (r && (r.top < box.top + 4 || r.bottom > box.bottom - 24)) $('editor').scrollTop += r.top - box.top - box.height / 3;
}
export function setSource(name, text) {
  app.docs = [{ kind: 'qr2', name, text }];
  leaveProgram();
  app.dirty = true; app.errorLine = 0; app.activeLine = 0;
  showDoc(0);
  // A lesson starts with lines for the IDE (`//! title: …`), which the page already
  // shows elsewhere: it opens at the first one written for the reader. They are just above.
  const first = text.split('\n').findIndex((l) => l.trim() && !l.startsWith('//!'));
  if (first > 0) $('editor').scrollTop = app.lineEls[first]?.offsetTop || 0;
}
export function setWrap(on) {
  for (const id of ['editor', 'twin-code']) $(id).classList.toggle('wrap', on);
  $('src').wrap = on ? 'soft' : 'off';
  $('chk-wrap').checked = on;
  saveSetting('wrap', on);
}

/** Parameter strip: the values the current compilation uses. */
export function renderParams(params) {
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
