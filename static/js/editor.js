// El editor: resaltado, pestañas y parámetros.
import { $, app } from './state.js';
import { recompile } from './engine.js';
import { addForm, removeForm } from './projects.js';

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
export const esc = (s) => s.replace(/[&<>]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;' }[c]));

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
export function showDoc(index) {
  app.doc = Math.min(index, app.docs.length - 1);
  $('src').value = curDoc().text;
  $('editor').scrollTop = 0; $('editor').scrollLeft = 0;
  $('param-strip').classList.toggle('off-doc', app.doc !== 0);
  renderTabs();
  refreshEditor();
}
/** Tras compilar: una pestaña por cada panel declarado con `html "archivo.html"`. */
export function syncDocs(ui) {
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

export function refreshEditor() {
  const hl = $('hl');
  const lines = curDoc().kind === 'html' ? highlightHtml($('src').value) : highlightLines($('src').value);
  hl.innerHTML = lines.map((html) => `<div class="ln">${html}</div>`).join('');
  app.lineEls = hl.children;
  // Ancho de la columna de números según la cantidad de líneas.
  $('editor').style.setProperty('--gutter', `${Math.max(3, String(app.lineEls.length).length + 1)}ch`);
  markLines(false);
}
/** Marca la línea activa / con error / con `param` y, si se pide, la trae a la vista. */
export function markLines(follow) {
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
export function setSource(name, text) {
  app.docs = [{ kind: 'qr2', name, text }];
  app.dirty = true; app.errorLine = 0; app.activeLine = 0;
  showDoc(0);
}
export function setWrap(on) {
  $('editor').classList.toggle('wrap', on);
  $('src').wrap = on ? 'soft' : 'off';
  $('chk-wrap').checked = on;
  try { localStorage.setItem('oxid-qr2.wrap', on ? '1' : '0'); } catch { /* sin almacenamiento */ }
}

/** Tira de parámetros: qué valores usa la compilación actual. */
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
