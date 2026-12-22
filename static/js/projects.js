// Proyectos propios, lecciones, idioma y el hilo entre lecciones.
import { $, app } from './state.js';
import { recompile } from './engine.js';
import { curDoc, renderTabs, setSource, showDoc } from './editor.js';
import { log, say } from './log.js';
import { setSpecMode } from './chrome.js';

// ─────────────────────────────────────────────────────────────────────────
// Proyectos propios: programa + formularios, guardados en este navegador
// ─────────────────────────────────────────────────────────────────────────
//
// Un proyecto es `{ main, backend, archived, files: { nombre: texto } }` en
// localStorage. Sus formularios viajan al servidor con cada `compile` (campo
// `assets`), así que no hace falta escribir nada en el disco del servidor.
const PROJECTS_KEY = 'oxid-qr2.projects.v1';
const NAME_RE = /^[A-Za-z_][A-Za-z0-9_-]{0,39}$/;

export function loadProjects() {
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
export function saveProject() {
  if (!app.project) return;
  const all = loadProjects();
  const files = {};
  for (const d of app.docs) if (d.kind === 'qr2' || (d.kind === 'html' && d.local)) files[d.name] = d.text;
  all[app.project] = { ...all[app.project], main: app.docs[0].name, backend: $('sel-backend').value, files };
  storeProjects(all);
}
let saveTimer = 0;
export function scheduleSave() {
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

export function refreshSelector(selected) {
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
export function openEntry(value) {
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
export function newProject() {
  const name = askName('Name of the new project:', 'my_project', (n) => n in loadProjects());
  if (name) createProject(name, `${name}.qr2`, { [`${name}.qr2`]: NEW_PROGRAM(name) });
}
/** Guarda lo que está abierto (lección, archivo o proyecto) como un proyecto nuevo. */
export function saveCopy() {
  const base = (app.project || app.docs[0].name.replace(/\.[^.]*$/, '').replace(/[^A-Za-z0-9_-]/g, '_').replace(/^[^A-Za-z_]+/, '') || 'project') + '_copy';
  const name = askName('Save a copy as a project:', base, (n) => n in loadProjects());
  if (!name) return null;
  const files = {};
  for (const d of app.docs) if (d.kind === 'qr2' || d.kind === 'html') files[d.name] = d.text;
  createProject(name, app.docs[0].name, files);
  return name;
}
export function addForm() {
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
export function removeForm() {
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
export function toggleArchive() {
  const all = loadProjects();
  if (!app.project || !all[app.project]) return;
  saveProject();
  const again = loadProjects();
  again[app.project].archived = !again[app.project].archived;
  storeProjects(again);
  refreshSelector(`p:${app.project}`);
  log('info', 'project', again[app.project].archived ? `“${app.project}” archived: it is now in the “Archived” group of the selector.` : `“${app.project}” restored.`);
}
export function deleteProject() {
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
export function lessonLanguage() {
  let lang = null;
  try { lang = localStorage.getItem(LANG_KEY); } catch { /* sin almacenamiento */ }
  return lang === 'es' || lang === 'en' ? lang : (navigator.language || 'en').toLowerCase().startsWith('es') ? 'es' : 'en';
}
/** Una lección por id en el idioma pedido; la que no esté traducida, en español. */
export function lessonsIn(lang) {
  const all = app.allExamples || [];
  return all.filter((e) => e.lang === 'es').map((es) => all.find((e) => e.id === es.id && e.lang === lang) || es);
}
/** Cambia el idioma, lo recuerda y vuelve a abrir la lección en ese idioma. */
export function setLessonLanguage(lang) {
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
export function lessonThread() {
  const i = app.project ? -1 : app.examples.findIndex((e) => e.id === app.lesson);
  return { current: app.examples[i] || null, previous: app.examples[i - 1] || null, next: i >= 0 ? app.examples[i + 1] || null : null };
}
/** Muestra (o esconde) la franja «qué sigue» bajo el mensaje de la lección. */
export function showNextLesson(show) {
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
export function lessonDone() {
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
