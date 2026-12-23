// oxid-qr2 — Thin Web IDE. No quantum logic and no algorithms here: this file
// only (1) sends code, parameters and engine settings over a WebSocket,
// (2) draws the binary telemetry frames computed by the Rust engine, and
// (3) bridges the program and its `ui` panel (an isolated iframe). What is
// specific to each demo lives in its .qr2.

import { $, app, saveFile } from './js/state.js';
import { compileCmd, compileSoon, connect, editedAssets, exec, send, stopAll } from './js/session.js';
import { chooseEngine, recompile, syncBackendUi } from './js/engine.js';
import { curDoc, esc, refreshEditor, renderTabs, setSource, setWrap } from './js/editor.js';
import { onPanelMessage } from './js/panel.js';
import { qubitAt } from './js/qubits.js';
import { specHit } from './js/spectrum.js';
import { circuitItemAt, revealLine, saveCircuit, tick } from './js/circuit.js';
import { log, say } from './js/log.js';
import { initChrome, setSpecMode } from './js/chrome.js';
import { deleteAllProjects, deleteProject, initProjects, keepLesson, loadProjects, newProject, openEntry, refreshSelector, resetExercises, resetSettings, restoreOriginal, saveCopy, saveProject, scheduleSave, showNextLesson, toggleArchive } from './js/projects.js';
import { initPicker } from './js/picker.js';
import { isUnsaved } from './js/drafts.js';
import { initAssistant } from './js/assistant.js';
import { initRuns } from './js/runs.js';
import { initFooter, paintPanels } from './js/footer.js';
import { initTyping } from './js/typing.js';
import { initTwin } from './js/twin.js';
import { initExplain } from './js/explain.js';
import { closeExercise, initExercises } from './js/exercises.js';
import { paintNote } from './js/lesson_note.js';
import { flushOnExit, initStore, isLeaving, saveSetting, setting } from './js/store.js';

// ─────────────────────────────────────────────────────────────────────────
// Utilities and event wiring
// ─────────────────────────────────────────────────────────────────────────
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

/** A program from disk (.qr2 or OpenQASM; the language is detected automatically). */
async function openFile(file) {
  if (!/\.(qr2|qasm|inc|txt)$/i.test(file.name)) return log('err', 'open', `“${file.name}” is not a .qr2 or OpenQASM (.qasm) program`);
  if (file.size > 2 * 2 ** 20) return log('err', 'open', `“${file.name}” is larger than 2 MB`);
  openText(file.name, await file.text(), 'Opened from your disk. Changes are not written back to the file: use Menu ▾ → Download this file, or save a copy as a project.');
}

/** A program that is not in any list: a file, or a translation. */
function openText(name, text, note) {
  saveProject();
  closeExercise();
  app.project = null;
  app.lesson = null;                // it is not part of the lesson path
  showNextLesson(false);
  setSource(name, text);
  paintNote();
  refreshSelector('');
  chooseEngine();
  app.params = {};
  $('lesson-card').innerHTML = '';
  $('log').innerHTML = '';
  say(name, note);
  log('info', 'program opened', `${name} · compiled with the exact simulator: change it under Engine`);
  recompile();
}

function init() {
  // Diagram: the scroll layer receives the mouse (the canvas sits underneath).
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
  app.docs = [{ kind: 'qr2', name: 'program.qr2', text: '' }];
  initStore();
  Dock.init({ root: $('dock'), store: $('panel-store'), saved: setting('layout', null), onSave: (state) => saveSetting('layout', state), narrowOpen: ['editor', 'qubits'], onChange: paintPanels });
  Dock.setHidden('ui', true);
  initChrome();
  initRuns();
  initFooter();
  $('btn-svg').onclick = saveCircuit;
  initProjects();
  $('btn-layout-reset').onclick = () => Dock.reset();
  $('btn-reload').onclick = restoreOriginal;
  $('btn-reset-settings').onclick = resetSettings;
  $('btn-delete-all').onclick = deleteAllProjects;
  $('btn-reset-exercises').onclick = resetExercises;
  initExercises();
  initAssistant();

  const src = $('src');
  src.addEventListener('input', () => {
    const d = curDoc(), wasEdited = d.text !== d.original;
    if (d.kind === 'export') { src.value = d.text; return; } // read-only copy
    d.text = src.value;
    app.dirty = true; app.errorLine = 0;
    if (d.kind === 'html' && !d.local && wasEdited !== (d.text !== d.original)) renderTabs();
    refreshEditor();
    scheduleSave();
    compileSoon();
  });
  src.addEventListener('keydown', (ev) => {
    if (ev.key === 'Enter' && (ev.ctrlKey || ev.metaKey)) { ev.preventDefault(); send(compileCmd()); }
    else if (ev.key === 'Enter' && ev.shiftKey) { ev.preventDefault(); $('btn-run').click(); }
  });
  initTyping();
  setWrap(setting('wrap', true));
  initTwin(setting('twin', false));
  initExplain();
  $('chk-wrap').onchange = (ev) => setWrap(ev.target.checked);

  $('btn-run').onclick = () => exec({ cmd: 'run', delay_ms: $('chk-anim').checked ? 90 : 0 });
  $('btn-step').onclick = () => exec({ cmd: 'step' });
  $('btn-back').onclick = () => send({ cmd: 'step_back' });
  $('btn-prev').onclick = () => send({ cmd: 'prev_breakpoint' });
  $('btn-next').onclick = () => exec({ cmd: 'next_breakpoint' });
  $('btn-stop').onclick = stopAll;
  $('btn-pause').onclick = () => send({ cmd: 'pause' });
  $('btn-reset').onclick = () => exec({ cmd: 'reset' });
  $('btn-log-clear').onclick = () => { $('log').innerHTML = ''; };
  initPicker();
  $('btn-new').onclick = newProject;
  $('btn-copy').onclick = saveCopy;
  $('btn-archive').onclick = toggleArchive;
  $('btn-delete').onclick = deleteProject;
  for (const id of ['sel-backend', 'eng-camps', 'eng-n1', 'eng-n2', 'eng-nr', 'eng-nd']) $(id).addEventListener('change', scheduleSave);
  // A phone may close the page without saying so: it only hides it.
  document.addEventListener('visibilitychange', () => { if (document.hidden) keepLesson(); });
  // What was just typed is stored now; the browser asks only if something could not be.
  window.addEventListener('beforeunload', (ev) => { keepLesson(); if (isUnsaved()) ev.preventDefault(); if (!isLeaving()) { saveProject(); flushOnExit(ev); } });
  $('btn-estimate').onclick = () => send({ cmd: 'estimate', source: app.docs[0].text, params: app.params, assets: editedAssets() });
  const translate = (how) => () => send({ cmd: 'export', ...how, source: app.docs[0].text, params: app.params, assets: editedAssets() });
  $('btn-export').onclick = translate({});
  $('btn-export-hardware').onclick = translate({ hardware: true });
  $('btn-export-qr2').onclick = translate({ qr2: true });
  $('btn-open').onclick = () => $('file-open').click();
  $('file-open').onchange = (ev) => {
    const file = ev.target.files[0];
    ev.target.value = '';
    if (file) openFile(file);
  };
  $('btn-download').onclick = () => saveFile(curDoc().name, curDoc().text);
  document.addEventListener('qr2:open-text', (ev) => openText(ev.detail.name, ev.detail.text, 'A translation, now a program of its own. To keep it, save a copy as a project (Menu ▾) or download it.'));
  // Or dropped anywhere on the page.
  const carries = (ev) => ev.dataTransfer?.types.includes('Files');
  window.addEventListener('dragover', (ev) => { if (carries(ev)) { ev.preventDefault(); ev.dataTransfer.dropEffect = 'copy'; } });
  window.addEventListener('drop', (ev) => { if (carries(ev)) { ev.preventDefault(); if (ev.dataTransfer.files[0]) openFile(ev.dataTransfer.files[0]); } });

  // Any engine change recompiles on the fly: nothing has to be restarted.
  for (const id of ['sel-backend', 'eng-fusion', 'eng-global', 'eng-tile', 'eng-chi', 'eng-cut', 'eng-camps', 'eng-ram', 'eng-n1', 'eng-n2', 'eng-nr', 'eng-nd']) $(id).addEventListener('change', recompile);
  $('eng-chi').addEventListener('input', () => { $('eng-chi-val').textContent = $('eng-chi').value; });
  $('eng-cut').addEventListener('input', () => { $('eng-cut-val').textContent = `1e-${$('eng-cut').value}`; });
  syncBackendUi();

  $('cv-qubits').addEventListener('click', (ev) => { const k = qubitAt(ev); if (k >= 0 && app.compiled) send({ cmd: 'collapse', qubit: k }); });
  bindTooltip('cv-qubits', 'tip', (ev) => {
    const k = app.hover = qubitAt(ev);
    if (k < 0) return '';
    const q = app.frame.qubits, p1 = q[k * 5];
    return `${app.names[k] ?? 'q' + k}\nP(|1⟩) = ${(p1 * 100).toFixed(2)}%\nBloch = (${q[k * 5 + 1].toFixed(3)}, ${q[k * 5 + 2].toFixed(3)}, ${(1 - 2 * p1).toFixed(3)})\nφ = ${(q[k * 5 + 3] * 180 / Math.PI).toFixed(1)}°\npurity = ${q[k * 5 + 4].toFixed(4)}\n(click: collapse)`;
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

  Promise.all([fetch('/api/examples').then((r) => r.json()), fetch('/api/exercises').then((r) => r.json()), system]).then(([list, exercises]) => {
    app.examples = list;
    app.exercises = exercises;
    // Deep link: `#<lesson-id>[:run]`, `#e:<exercise>` or `#p:<project>` (so it survives a reload).
    let hash = '';
    try { hash = decodeURIComponent(location.hash.slice(1)); } catch { /* a mistyped address: start from the beginning */ }
    const run = hash.endsWith(':run');
    const target = run ? hash.slice(0, -4) : hash;
    const known = (target.startsWith('p:') && Object.hasOwn(loadProjects(), target.slice(2))) || list.some((e) => e.id === target) || exercises.some((e) => `e:${e.id}` === target);
    const start = () => {
      if (!app.ws) return setTimeout(start, 60);
      openEntry(known ? target : list[0].id);
      if (run) exec({ cmd: 'run', delay_ms: 0 });
    };
    start();
  }).catch(() => {
    $('open-name').textContent = 'Lessons unavailable';
    for (const id of ['btn-choose', 'btn-exercises']) $(id).disabled = true;
    say('Could not load the lessons.', 'The simulator (oxid-qr2d) did not answer. Check that it is still running, then reload this page.');
  });
}
init();

// What the neighbouring modules use (ibm.js).
window.qr2ide = { app, esc, openEntry };
