// The user's projects, the lessons and the thread between them.
import { $, app } from './state.js';
import { IDEAL, chooseEngine, engineChoice, recompile } from './engine.js';
import { curDoc, renderTabs, setSource, showDoc } from './editor.js';
import { log, say } from './log.js';
import { setSpecMode } from './chrome.js';
import { closeExercise, exerciseDone, openExercise, saveDraft } from './exercises.js';
import { redrawPicker } from './picker.js';
import { allProjects, clearTable, isLeaving, onOtherTab, removeProjectData, saveProjectData, saveSetting, setting } from './store.js';

// ─────────────────────────────────────────────────────────────────────────
// The user's projects: program + forms, stored on the server (store.js)
// ─────────────────────────────────────────────────────────────────────────
//
// A project is `{ main, backend, camps, noise, archived, files: { name: text } }`. Its forms
// travel to the simulator with every `compile` (the `assets` field), so
// compiling never depends on what has been stored.
const NAME_RE = /^[A-Za-z_][A-Za-z0-9_-]{0,39}$/;

export const loadProjects = allProjects;
/** Stores what is in the tabs of the open project. */
export function saveProject() {
  if (isLeaving()) return;
  if (app.exercise) return saveDraft();
  if (!app.project) return;
  const files = {};
  for (const d of app.docs) if (d.kind === 'qr2' || (d.kind === 'html' && d.local)) files[d.name] = d.text;
  saveProjectData(app.project, { ...loadProjects()[app.project], main: app.docs[0].name, ...engineChoice(), files });
}
let saveTimer = 0;
export function scheduleSave() {
  if (!app.project && !app.exercise) return;
  clearTimeout(saveTimer);
  saveTimer = setTimeout(() => { saveTimer = 0; saveProject(); }, 400);
}
/** The project was saved or deleted from another tab of the browser. */
function changedElsewhere(name, project) {
  if (app.project !== name) return refreshSelector(app.entry);
  if (!project) {
    app.project = app.lesson = null;
    refreshSelector('');
    return say(`“${name}” was deleted in another tab.`, 'What you see here is no longer stored. Menu ▾ → Save a copy… keeps it.');
  }
  if (saveTimer) return;   // being written here right now: this is the latest version
  const mine = app.docs.filter((d) => d.kind === 'qr2' || (d.kind === 'html' && d.local));
  const files = Object.keys(project.files);
  if (mine.length !== files.length || !mine.every((d) => d.name in project.files)) return openProject(name);
  const engine = JSON.stringify(engineChoice());
  chooseEngine(project);
  if (mine.every((d) => d.text === project.files[d.name])) return JSON.stringify(engineChoice()) === engine ? undefined : recompile();
  for (const d of mine) d.text = project.files[d.name];
  const box = $('editor'), at = [box.scrollTop, box.scrollLeft], src = $('src'), caret = src.selectionStart;
  showDoc(app.doc);
  [box.scrollTop, box.scrollLeft] = at;
  src.setSelectionRange(caret, caret);
  recompile();
}
export const initProjects = () => onOtherTab(changedElsewhere);

/** Asks for a valid, free name. Returns null if cancelled. */
function askName(message, suggestion, taken, valid = NAME_RE, rule = 'letters, digits, hyphens and underscores (starting with a letter)') {
  for (let text = suggestion; ;) {
    text = prompt(message, text);
    if (text == null) return null;
    text = text.trim();
    if (!valid.test(text)) message = `Invalid name: use ${rule}.`;
    else if (taken(text)) message = `“${text}” already exists. Pick another name.`;
    else return text;
  }
}

/** What is open, by its name. */
export const whatIsOpen = () => app.entryName || app.docs[0].name;

/** What a lesson that some device cannot take says next to its title, or nothing. */
const PROVIDERS = { ibm: 'IBM', ionq: 'IonQ' };
function deviceMark(lesson) {
  const missing = Object.keys(PROVIDERS).filter((p) => !(lesson?.devices || Object.keys(PROVIDERS)).includes(p));
  if (!missing.length) return '';
  return missing.length === Object.keys(PROVIDERS).length ? 'simulator only' : `not on ${missing.map((p) => PROVIDERS[p]).join(', ')}`;
}

const hasForm = (source) => /^[ \t]*(?:(?:\/\/\s*@|pragma\s+)qr2\s+)?ui\s+\w+/m.test(source);
const plain = (text) => text.replace(/`/g, '');
/** The first comment of a program that says something, as its summary. */
function firstComment(source) {
  const line = source.split('\n').slice(0, 20).map((l) => /^\s*\/\/+!?\s*(.*\w.*)$/.exec(l)?.[1]).find(Boolean);
  return line || '';
}

/**
 * Everything that can be opened, in order: `{ value, section, number, title, name,
 * summary, topic, done, marks }`. `value` is what `openEntry` takes; `name`, the
 * whole name; `marks`, pairs of a short text and why.
 */
export function entries() {
  const done = lessonsDone(), all = loadProjects();
  const lessons = app.examples.map((e) => {
    const [, number = '', title = e.title] = /^(\w+) · (.*)$/.exec(e.title) || [];
    const devices = e.devices.map((p) => [PROVIDERS[p], `Runs on ${PROVIDERS[p]}'s devices${e.devices_why ? `. ${e.devices_why}` : ''}`]);
    const marks = [...(hasForm(e.source) ? [['Form', 'It brings its own form']] : []), ...(devices.length ? devices : [['Simulator only', e.devices_why]])];
    return { value: e.id, section: 'lesson', number, title: plain(title), name: e.title, summary: e.summary, topic: '', done: done.has(e.id), marks };
  });
  const exercises = app.exercises.map((e) => ({ value: `e:${e.id}`, section: 'exercise', number: '', title: e.title, name: e.title, summary: plain(e.task), topic: e.topic, done: exerciseDone(e.id), marks: [] }));
  const names = Object.keys(all).sort((x, y) => all[x].archived - all[y].archived || x.localeCompare(y));
  const projects = names.map((n) => {
    const p = all[n], forms = Object.keys(p.files).length - 1;
    const marks = [...(forms > 0 ? [[forms === 1 ? 'Form' : `${forms} forms`, '']] : []), ...(p.archived ? [['Archived', 'Menu ▾ → Restore brings it back']] : [])];
    return { value: `p:${n}`, section: 'project', number: '', title: n, name: n, summary: firstComment(p.files[p.main] || '') || 'Your own program.', topic: '', done: false, marks };
  });
  return [...lessons, ...exercises, ...projects];
}

/** What is open changed, or something about it: the name, the marks and the menu follow. */
export function refreshSelector(selected) {
  const all = loadProjects();
  app.entry = selected || '';
  // A file from the disk is in no list: it goes by its own name.
  app.entryName = entries().find((e) => e.value === app.entry)?.name || app.docs[0].name;
  $('open-name').textContent = plain(app.entryName);
  document.title = `${plain(app.entryName)} · oxid-qr2`;
  redrawPicker();
  const lesson = app.examples.find((e) => e.id === selected), mark = deviceMark(lesson);
  const chip = $('st-devices');
  chip.hidden = !mark;
  chip.textContent = mark;
  chip.title = mark ? `As written, this lesson does not run on every remote device. ${lesson.devices_why}` : '';
  const p = app.project && all[app.project];
  $('btn-archive').hidden = $('btn-delete').hidden = !p;
  $('btn-reload').hidden = !!app.project || !app.lesson;
  if (p) $('btn-archive').textContent = p.archived ? 'Restore' : 'Archive';
}

// Lessons are not saved, but what was changed in one is still there when the
// user comes back to it. Until the page is reloaded.
const edits = new Map();         // lesson id → { source, forms: { name: { text, original } } }
export function keepLesson() {
  const ex = !app.project && !app.exercise && app.examples.find((e) => e.id === app.lesson);
  if (!ex) return;
  const forms = {};
  for (const d of app.docs) if (d.kind === 'html' && d.text !== d.original) forms[d.name] = { text: d.text, original: d.original };
  if (app.docs[0].text !== ex.source || Object.keys(forms).length) edits.set(ex.id, { source: app.docs[0].text, forms });
  else edits.delete(ex.id);
}

/** Opens an entry of the picker: `p:<name>` is a project, `e:<id>` an exercise, the rest are lessons. */
export function openEntry(value, again = false) {
  keepLesson();
  if (again) edits.delete(value);
  clearTimeout(saveTimer);
  saveTimer = 0;
  saveProject();
  closeExercise();
  if (value.startsWith('p:')) openProject(value.slice(2));
  else if (value.startsWith('e:')) openExercise(value.slice(2));
  else loadExample(value);
  history.replaceState(null, '', `#${encodeURIComponent(value)}`);
}

function openProject(name) {
  const p = loadProjects()[name];
  if (!p) return loadExample(app.examples[0].id);
  app.project = name;
  app.lesson = null;                // what is typed now is not a change to the last lesson
  showNextLesson(false);
  setSource(p.main, p.files[p.main] ?? '');
  for (const [file, text] of Object.entries(p.files)) {
    if (file !== p.main) app.docs.push({ kind: 'html', local: true, name: file, panel: file.replace(/\.html$/, ''), text, original: text });
  }
  renderTabs();
  chooseEngine(p);
  app.params = {};
  const card = $('lesson-card');
  card.innerHTML = '';
  const h = document.createElement('h4'); h.textContent = `Project · ${name}`;
  card.append(h, document.createTextNode(`${Object.keys(p.files).length} file(s). It saves itself as you type. “＋ form” adds an HTML panel; “export QASM” takes it to other tools.${p.archived ? ' It is archived: “restore” puts it back in the main list.' : ''}`));
  say(`Project · ${name}`, 'Your own program. It saves itself as you type.');
  $('log').innerHTML = '';
  setSpecMode('state');
  refreshSelector(`p:${name}`);
  recompile();
}

const NEW_PROGRAM = (name) => `// Project “${name}” — your own .qr2 program.
// It saves itself. “＋ form” adds an HTML panel.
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
const values = {};

// One control per program \`param\`: they build themselves.
function controls(params) {
  const box = document.getElementById('params');
  box.textContent = '';
  for (const p of params) {
    values[p.name] = p.value;
    const row = document.createElement('div'); row.className = 'row';
    const label = document.createElement('label'); label.textContent = p.name + ' ';
    const input = document.createElement('input');
    input.type = 'number'; input.step = 'any'; input.value = p.value;
    input.oninput = () => { values[p.name] = +input.value; };
    label.append(input); row.append(label); box.append(row);
  }
}
qr2.compile().then((prog) => controls(prog.params));

document.getElementById('go').onclick = async () => {
  qr2.setParams(values);          // 1. inject the form values
  await qr2.compile();             // 2. compile the program in the editor
  const counts = {};
  for (let i = 0; i < +document.getElementById('n').value; i++) {
    const end = await qr2.run();   // 3. run and read the classical registers
    const outcome = Object.entries(end.cregs).map(([k, v]) => k + ' = ' + v).join(', ');
    counts[outcome] = (counts[outcome] || 0) + 1;
  }
  const body = document.getElementById('out');
  body.textContent = '';
  for (const [outcome, times] of Object.entries(counts).sort((a, b) => b[1] - a[1])) {
    const tr = document.createElement('tr');
    for (const text of [outcome, times]) { const td = document.createElement('td'); td.textContent = text; tr.append(td); }
    body.append(tr);
  }
};
<\/script>
`;

function createProject(name, main, files, engine) {
  saveProject();
  saveProjectData(name, { main, ...engine, archived: false, files });
  app.project = app.exercise = null; // what was open must not overwrite the new one
  openEntry(`p:${name}`);
}
export function newProject() {
  const name = askName('Name of the new project:', 'my_project', (n) => Object.hasOwn(loadProjects(), n));
  if (name) createProject(name, `${name}.qr2`, { [`${name}.qr2`]: NEW_PROGRAM(name) }, IDEAL);
}
/** Saves what is open (lesson, file or project) as a new project. */
export function saveCopy() {
  const base = (app.project || app.docs[0].name.replace(/\.[^.]*$/, '').replace(/[^A-Za-z0-9_-]/g, '_').replace(/^[^A-Za-z_]+/, '') || 'project') + '_copy';
  const name = askName('Save a copy as a project:', base, (n) => Object.hasOwn(loadProjects(), n));
  if (!name) return null;
  const files = {};
  for (const d of app.docs) if (d.kind === 'qr2' || d.kind === 'html') files[d.name] = d.text;
  createProject(name, app.docs[0].name, files, engineChoice());
  return name;
}
export function addForm() {
  // A form belongs to a project: a lesson is copied first.
  if (!app.project && !saveCopy()) return;
  const taken = (n) => app.docs.some((d) => d.name === `${n}.html`) || new RegExp(`\\bui\\s+${n}\\b`).test(app.docs[0].text);
  const name = askName('Name of the form (it will also be the panel name):', 'panel', taken, /^[A-Za-z_]\w{0,39}$/, 'letters, digits and underscores (starting with a letter)');
  if (!name) return;
  const main = app.docs[0];
  // The declaration is written in the program's language.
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
  // Remove the file and the statement that declared it (in .qr2 or in OpenQASM).
  app.docs[0].text = app.docs[0].text
    .replace(new RegExp(`^[ \\t]*// (?:Formulario propio|Project form):[^\\n]*\\n(?=[ \\t]*ui\\s+\\w+\\s*=\\s*html\\s*"${file}")`, 'm'), '')
    .replace(new RegExp(`^[ \\t]*(ui\\s+\\w+\\s*=\\s*html\\s*"${file}"\\s*;|(?://\\s*@|pragma\\s+)qr2\\s+ui\\s+\\w+\\s+"${file}")[ \\t]*\\n?`, 'm'), '');
  app.docs.splice(app.doc, 1);
  saveProject();
  showDoc(0);
  recompile();
}
export function toggleArchive() {
  if (!app.project || !loadProjects()[app.project]) return;
  saveProject();
  const project = loadProjects()[app.project];
  project.archived = !project.archived;
  saveProjectData(app.project, project);
  refreshSelector(`p:${app.project}`);
  log('info', 'project', project.archived ? `“${app.project}” archived: it now goes after your other projects.` : `“${app.project}” restored.`);
}
export function deleteProject() {
  const name = app.project;
  if (!name || !confirm(`Delete the project “${name}” and its forms? This cannot be undone.`)) return;
  clearTimeout(saveTimer);
  saveTimer = 0;
  removeProjectData(name);
  app.project = null;
  openEntry(app.examples[0].id);
}
const reset = (table) => clearTable(table).catch((e) => log('err', 'reset', `Nothing was reset: ${e.message}`));
export function resetSettings() {
  if (confirm('Reset the layout, the view mode, the theme and the finished lessons? Your projects stay as they are.')) reset('settings');
}
export function deleteAllProjects() {
  const n = Object.keys(loadProjects()).length;
  if (!n) return log('info', 'projects', 'There are no projects to delete.');
  if (confirm(`Delete your ${n} project(s), archived ones included, and their forms? This cannot be undone.`)) reset('projects');
}
export function resetExercises() {
  if (confirm('Forget your answers to every exercise and start them again? This cannot be undone.')) reset('exercises');
}

// ── The thread between lessons ───────────────────────────────────────────
const lessonsDone = () => new Set(setting('lessonsDone', []));
/** The open lesson (or `null` for a project) and the one that follows. */
export function lessonThread() {
  const i = app.project ? -1 : app.examples.findIndex((e) => e.id === app.lesson);
  return { current: app.examples[i] || null, previous: app.examples[i - 1] || null, next: i >= 0 ? app.examples[i + 1] || null : null };
}
/** Shows (or hides) the "what comes next" strip under the lesson's message. */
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
/** A run finished: the lesson is marked as done and the next one is offered. */
export function lessonDone() {
  const { current } = lessonThread();
  if (!current) return;
  const done = lessonsDone();
  if (!done.has(current.id)) {
    done.add(current.id);
    saveSetting('lessonsDone', [...done]);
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
  const edited = edits.get(id);
  setSource(ex.file, edited?.source ?? ex.source);
  for (const [name, form] of Object.entries(edited?.forms || {})) app.docs.push({ kind: 'html', name, panel: name.replace(/\.html$/, ''), ...form });
  // `camps` is the MPS backend with the "Absorb Cliffords" switch on. A lesson
  // may also ask for noise (`//! noise: …`).
  chooseEngine({ backend: ex.backend === 'camps' ? 'mps' : ex.backend, camps: ex.backend === 'camps', noise: (ex.noise || []).map((p) => +(p * 100).toFixed(4)) });
  app.params = {};
  const card = $('lesson-card');
  card.innerHTML = '';
  const h = document.createElement('h4'); h.textContent = ex.title;
  const mark = deviceMark(ex);
  const text = mark ? `${ex.card} On remote devices: ${mark}. ${ex.devices_why}` : ex.card;
  card.append(h, document.createTextNode(text));
  say(ex.title, text);
  $('log').innerHTML = '';
  if (edited) log('info', 'lesson', 'This is the lesson with your changes. Menu ▾ → Restore the original lesson brings back the first version.');
  setSpecMode('state');
  recompile();
}
