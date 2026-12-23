// What the assistant can do in the IDE. The model asks for a tool by name, it
// runs here, in the page, and the text it returns goes back to the model.
//
// None of them can leave the lab: no network, no files outside the editor, no
// IBM jobs. Every change to the code is shown and can be undone.
import { $, app } from './state.js';
import { afterCommand, ask, compileNow, exec } from './session.js';
import { curDoc, refreshEditor, renderTabs, showDoc } from './editor.js';
import { saveProject, scheduleSave } from './projects.js';
import { checkExercise } from './exercises.js';
import { revealLine } from './circuit.js';
import { setMode, showOutput, toggleDrawer } from './log.js';
import { describeCounts, describeState } from './assistant_context.js';

const text = (description) => ({ type: 'string', description });
const tool = (name, description, properties = {}, required = Object.keys(properties)) => ({ name, description, parameters: { type: 'object', properties, required } });

// ── Pointing at a control ──────────────────────────────────────────────
const panel = (id) => () => { if (id === 'output') setMode('lab'); Dock.open(id); return document.querySelector(`[data-panel="${id}"]`); };
const button = (id) => () => $(id);
const TARGETS = {
  selector: () => document.querySelector('#menu-project .menu-btn'), project_menu: () => document.querySelector('#menu-project .menu-btn'),
  run: button('btn-run'), stop: button('btn-stop'), many_runs: button('btn-many'), step: button('btn-step'), step_back: button('btn-back'), next_breakpoint: button('btn-next'), previous_breakpoint: button('btn-prev'), reset: button('btn-stop'), pause: button('btn-pause'), panels: button('btn-panels'),
  backend: button('sel-backend'), view_mode: button('mode-switch'), ibm: button('btn-ibm'), help: button('btn-help'), engine_settings: button('btn-engine'),
  noise: () => { toggleDrawer(true); return $('eng-n1').closest('fieldset'); },
  editor: panel('editor'), qubits: panel('qubits'), circuit: panel('circuit'), form: panel('ui'),
  log: () => { showOutput('log', true); return panel('output')(); }, spectrum: () => { showOutput('spectrum', true); return panel('output')(); },
  exercise_check: button('btn-ex-check'), exercise_hint: button('btn-ex-hint'), new_form: () => [...document.querySelectorAll('#doc-tabs .mini')].find((b) => b.textContent.includes('form')),
};
let ringTimer = 0;
function pointAt(target, note) {
  const el = TARGETS[target]?.();
  if (!el || !el.getClientRects().length) return false;
  el.scrollIntoView({ block: 'nearest' });
  const ring = $('ai-ring');
  const place = () => {
    const r = el.getBoundingClientRect(), below = r.bottom + 44 < innerHeight;
    Object.assign(ring.style, { left: `${r.left - 5}px`, top: `${r.top - 5}px`, width: `${r.width + 10}px`, height: `${r.height + 10}px` });
    ring.dataset.side = below ? 'below' : r.height < 60 ? 'above' : 'inside';
    ring.classList.toggle('at-right', r.left > innerWidth * 0.6);
  };
  ring.firstElementChild.textContent = note || '';
  ring.firstElementChild.hidden = !note;
  ring.hidden = false;
  place();
  clearInterval(ringTimer);
  const until = Date.now() + 9000;
  ringTimer = setInterval(() => { if (Date.now() > until || !el.isConnected) hideRing(); else place(); }, 120);
  return true;
}
export function hideRing() { clearInterval(ringTimer); $('ai-ring').hidden = true; }

// ── Files ──────────────────────────────────────────────────────────────
const fileNames = () => app.docs.filter((d) => d.kind !== 'export').map((d) => d.name).join(', ');
function docNamed(name) {
  const docs = app.docs.filter((d) => d.kind !== 'export');
  return docs.find((d) => d.name === name) || (!name || name === 'program' ? docs[0] : null);
}

/** Puts `content` in a file of the editor (creating a form if needed). */
export function setFile(name, content) {
  let doc = docNamed(name);
  if (!doc) {
    if (!/^[A-Za-z_]\w{0,39}\.html$/.test(name)) throw new Error(`There is no file “${name}”. Files: ${fileNames()}. A new file must be a form, named like panel.html (letters, digits and underscores).`);
    doc = { kind: 'html', local: true, name, panel: name.replace(/\.html$/, ''), text: '', original: '' };
    app.docs.splice(1 + app.docs.filter((d) => d.kind === 'html').length, 0, doc);
  }
  const before = doc.text;
  doc.text = content;
  if (doc.local) doc.original = content;
  app.dirty = true; app.errorLine = 0;
  if (doc === curDoc()) {
    const box = $('editor'), at = box.scrollTop;
    $('src').value = content;
    refreshEditor();
    renderTabs();
    box.scrollTop = at;
  } else showDoc(app.docs.indexOf(doc));
  scheduleSave();
  return { name: doc.name, before, after: content };
}
/** Takes out a form that did not exist before the assistant created it. */
export function dropFile(name) {
  const i = app.docs.findIndex((d) => d.kind === 'html' && d.local && d.name === name);
  if (i < 0) return;
  app.docs.splice(i, 1);
  showDoc(0);
  saveProject();
}

async function compileReport() {
  app.formErrors = [];
  const ev = await compileNow();
  if (!ev.ok) return { ok: false, text: `The program does NOT compile: line ${ev.error.line}, column ${ev.error.col}: ${ev.error.msg}` };
  const lines = [`The program compiles: ${ev.qubits.length} qubits, ${ev.stats.lowered_ops} gates, depth ${ev.stats.depth}.`];
  const shown = new Set(ev.ui.map((u) => u.file));
  for (const d of app.docs) if (d.kind === 'html' && !shown.has(d.name)) lines.push(`The form ${d.name} is not shown yet: the program needs the line  ui ${d.name.replace(/\.html$/, '')} = html "${d.name}";`);
  if (ev.ui.length) {
    // A form with a mistake in its script says so while it loads.
    await new Promise((r) => setTimeout(r, 400));
    if (app.formErrors.length) lines.push(`JavaScript errors in the form: ${app.formErrors.slice(0, 5).join(' | ')}`);
  }
  return { ok: true, text: lines.join('\n') };
}

const TOOLS = [
  { ...tool('read_program', 'Reads the current text of a file of the editor, with line numbers. Without `file` it reads the program.', { file: text('File name, e.g. panel.html') }, []),
    say: () => 'Reading the code',
    run({ file }) {
      const d = docNamed(file);
      if (!d) throw new Error(`There is no file “${file}”. Files: ${fileNames()}.`);
      return `${d.name} (files open: ${fileNames()})\n${d.text.split('\n').map((l, i) => `${String(i + 1).padStart(4)}  ${l}`).join('\n')}`;
    } },
  { ...tool('edit_file', 'Replaces one fragment of a file and compiles. `old_text` must be copied exactly from the file, without line numbers, and appear only once; include neighbouring lines if needed. The user sees the difference and can undo it.',
      { file: text('File name'), old_text: text('Exact text to replace'), new_text: text('Text that takes its place') }),
    say: (a) => `Editing ${a.file || 'the program'}`,
    async run({ file, old_text: old, new_text: now }, turn) {
      const d = docNamed(file);
      if (!d) throw new Error(`There is no file “${file}”. Files: ${fileNames()}.`);
      if (typeof old !== 'string' || !old || typeof now !== 'string') throw new Error('old_text and new_text are required, and old_text cannot be empty. To write a whole file use write_file.');
      const times = d.text.split(old).length - 1;
      if (times !== 1) throw new Error(times ? `old_text appears ${times} times in ${d.name}. Include more of the lines around it.` : `old_text is not in ${d.name}. Read the file again and copy the text exactly.`);
      const at = d.text.indexOf(old);
      turn.changed(setFile(d.name, d.text.slice(0, at) + now + d.text.slice(at + old.length)));
      return (await compileReport()).text;
    } },
  { ...tool('write_file', 'Writes a whole file and compiles: the program, or an HTML form (a new name ending in .html creates it). Prefer edit_file for small changes. The user sees the difference and can undo it.',
      { file: text('File name'), content: text('Complete new contents') }),
    say: (a) => `Writing ${a.file || 'the program'}`,
    async run({ file, content }, turn) {
      if (typeof content !== 'string') throw new Error('content is required.');
      const created = !docNamed(file);
      turn.changed({ ...setFile(file, content), created });
      return (await compileReport()).text;
    } },
  { ...tool('run_program', 'Compiles and runs the program many times from the start, and returns how often each result came out.', { shots: { type: 'integer', description: 'Number of runs, 1 to 100000. Default 1000.' } }, []),
    say: (a) => `Running the program${a.shots ? ` ${a.shots} times` : ''}`,
    async run({ shots }) {
      const count = Math.min(100000, Math.max(1, Math.round(+shots || 1000)));
      const c = await compileReport();
      if (!c.ok) return c.text;
      const value = await ask({ cmd: 'shots', count });
      return `${value.shots} runs. Registers as numbers:\n${describeCounts(value.results, value.shots)}`;
    } },
  { ...tool('debug', 'Moves the visible debugger and returns the state of the qubits at that point. The user sees it move.', { action: { type: 'string', enum: ['reset', 'step', 'next_breakpoint', 'run'], description: 'reset: back to the start; step: one statement; next_breakpoint; run: to the end' } }),
    say: (a) => ({ reset: 'Resetting the qubits', step: 'Executing one statement', next_breakpoint: 'Running to the next breakpoint', run: 'Running to the end' }[a.action] || 'Moving the debugger'),
    async run({ action }) {
      if (!['reset', 'step', 'next_breakpoint', 'run'].includes(action)) throw new Error('action must be reset, step, next_breakpoint or run.');
      if (app.dirty || !app.compiled) { const c = await compileReport(); if (!c.ok) return c.text; }
      await afterCommand(() => exec(action === 'run' ? { cmd: 'run', delay_ms: 0 } : { cmd: action }));
      return describeState();
    } },
  { ...tool('inspect_state', 'Returns the state of every qubit where the debugger is now: probabilities, Bloch vectors, entanglement, most likely basis states, classical registers.'),
    say: () => 'Looking at the qubits', run: () => describeState() },
  { ...tool('check_exercise', 'Grades the open exercise with what is in the editor, and returns the verdict.'),
    say: () => 'Checking the exercise',
    async run() {
      if (!app.exercise) throw new Error('No exercise is open.');
      await checkExercise();
      return [...$('ex-verdict').children].map((c) => c.textContent).join('\n');
    } },
  { ...tool('point_at', 'Highlights a control or panel of the IDE for the user, with a short note. For a line of the program use target "line".',
      { target: { type: 'string', enum: [...Object.keys(TARGETS), 'line'] }, note: text('A few words shown next to it, in the user’s language'), line: { type: 'integer', description: 'Line number, only for target "line"' } }, ['target', 'note']),
    say: () => 'Showing you where',
    run({ target, note, line }) {
      if (target === 'line') { revealLine(+line); return pointAt('editor', note) ? 'Shown.' : 'The editor is not visible.'; }
      if (!TARGETS[target]) throw new Error(`Unknown target “${target}”.`);
      return pointAt(target, String(note || '').slice(0, 120)) ? 'The user sees it highlighted.' : 'That control is not on screen now.';
    } },
];
export const toolSpecs = TOOLS.map(({ name, description, parameters }) => ({ name, description, parameters }));
export const toolLabel = (name, args = {}) => TOOLS.find((t) => t.name === name)?.say(args) || name;

/** Runs a tool. It never throws: a failure is an answer the model can use. */
export async function runTool(call, turn) {
  try {
    if (call.invalid != null) throw new Error('The arguments are not valid JSON (the call may have been cut off). Send it again, complete.');
    const t = TOOLS.find((x) => x.name === call.name);
    if (!t) throw new Error(`There is no tool “${call.name}”. Available: ${TOOLS.map((x) => x.name).join(', ')}.`);
    if (!app.ws) throw new Error('The simulator is not connected right now.');
    const said = String(await t.run(call.args || {}, turn));
    return { content: said.length > 60000 ? `${said.slice(0, 60000)}\n… (cut)` : said, failed: false };
  } catch (e) {
    return { content: `Error: ${e.message}`, failed: true };
  }
}

/** “Use this” on a code block of the answer: the whole block becomes the program or the form. */
export function useCode(lang, code) {
  if (lang === 'html') {
    const form = app.docs.find((d) => d.kind === 'html');
    if (form) return [setFile(form.name, code)];
    const program = app.docs[0], declared = /\bui\s+\w+\s*=/.test(program.text);
    const made = [{ ...setFile('panel.html', code), created: true }];
    if (!declared) made.push(setFile(program.name, `${program.text.replace(/\s*$/, '\n')}\nui panel = html "panel.html";\n`));
    return made;
  }
  return [setFile(app.docs[0].name, code)];
}

/** Lines that differ: `[{kind: ' ' | '+' | '-', text}]`. */
export function lineDiff(before, after) {
  const a = before.split('\n'), b = after.split('\n');
  let start = 0, endA = a.length, endB = b.length;
  while (start < endA && start < endB && a[start] === b[start]) start++;
  while (endA > start && endB > start && a[endA - 1] === b[endB - 1]) { endA--; endB--; }
  const n = endA - start, m = endB - start, mid = [];
  if (n * m > 4e6) {
    for (let i = start; i < endA; i++) mid.push({ kind: '-', text: a[i] });
    for (let j = start; j < endB; j++) mid.push({ kind: '+', text: b[j] });
  } else {
    // Longest common subsequence.
    const w = m + 1, t = new Uint32Array((n + 1) * w);
    for (let i = n - 1; i >= 0; i--) for (let j = m - 1; j >= 0; j--) t[i * w + j] = a[start + i] === b[start + j] ? t[(i + 1) * w + j + 1] + 1 : Math.max(t[(i + 1) * w + j], t[i * w + j + 1]);
    for (let i = 0, j = 0; i < n || j < m;) {
      if (i < n && j < m && a[start + i] === b[start + j]) { mid.push({ kind: ' ', text: a[start + i] }); i++; j++; }
      else if (i < n && (j === m || t[(i + 1) * w + j] >= t[i * w + j + 1])) mid.push({ kind: '-', text: a[start + i++] });
      else mid.push({ kind: '+', text: b[start + j++] });
    }
  }
  const same = (l) => ({ kind: ' ', text: l });
  return [...a.slice(0, start).map(same), ...mid, ...a.slice(endA).map(same)];
}
