// oxid-qr2 — Thin Web IDE. Cero lógica cuántica y cero algoritmos acá: este
// archivo sólo (1) envía código, parámetros y configuración de motor por
// WebSocket, (2) dibuja los frames binarios de telemetría que calcula el motor
// Rust, y (3) hace de puente entre el programa y su panel `ui` (un iframe
// aislado). Lo específico de cada demo vive en su .qr2.

import { $, app } from './js/state.js';
import { compileCmd, connect, editedAssets, exec, send } from './js/session.js';
import { recompile, syncBackendUi } from './js/engine.js';
import { curDoc, esc, refreshEditor, renderTabs, setSource, setWrap } from './js/editor.js';
import { onPanelMessage } from './js/panel.js';
import { qubitAt } from './js/qubits.js';
import { specHit } from './js/spectrum.js';
import { circuitItemAt, revealLine, tick } from './js/circuit.js';
import { log, say } from './js/log.js';
import { initChrome, setSpecMode } from './js/chrome.js';
import { deleteProject, lessonLanguage, lessonsIn, loadProjects, newProject, openEntry, refreshSelector, saveCopy, saveProject, scheduleSave, setLessonLanguage, showNextLesson, toggleArchive } from './js/projects.js';

// ─────────────────────────────────────────────────────────────────────────
// Utilidades y cableado de eventos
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
