// The menu, engine drawer, view modes, palette and help.
import { $, app, nameKeys } from './state.js';
import { compileCmd, send } from './session.js';
import { setMode, showOutput, toggleDrawer } from './log.js';
import { entries, lessonThread, openEntry } from './projects.js';
import { openPicker } from './picker.js';
import { matches, wordsOf } from './search.js';
import { checkExercise } from './exercises.js';
import { setting } from './store.js';
import { isQasm } from './editor.js';
import { explainCaret } from './explain.js';
import { goToError } from './typing.js';
import { runMany } from './runs.js';
import { newChat, openAiSettings, openAssistant } from './assistant.js';
import { initTheme, setTheme } from './theme.js';
import { arrowKeys, panelEntries } from './footer.js';

// ─────────────────────────────────────────────────────────────────────────
// The menu, engine drawer, view modes and command palette
// ─────────────────────────────────────────────────────────────────────────
function commands() {
  const click = (id) => () => $(id).click();
  const list = [
    ['Run to the end', click('btn-run')],
    ['Run many times and count the measurements', runMany],
    ['Step: execute one statement', click('btn-step')],
    ['Step back: undo the last statement', click('btn-back')],
    ['Run to the next breakpoint', click('btn-next')],
    ['Back to the previous breakpoint', click('btn-prev')],
    ['Stop: end whatever is running', click('btn-stop')],
    ['Pause', click('btn-pause')],
    ['Reset the qubits', click('btn-reset')],
    ...(app.compileError ? [['Go to the error', goToError]] : []),
    ['Compile now', () => send(compileCmd())],
    ...(lessonThread().next ? [['Next lesson', () => openEntry(lessonThread().next.id)]] : []),
    ...(lessonThread().previous ? [['Previous lesson', () => openEntry(lessonThread().previous.id)]] : []),
    // The same as clicking a qubit in the viewer.
    ...(app.compiled?.qubits || []).slice(0, 24).map((name, k) => [`Measure by hand: ${name}`, () => send({ cmd: 'collapse', qubit: k })]),
    ...(app.exercise ? [['Exercise: check my answer', checkExercise], ['Exercise: next hint', click('btn-ex-hint')], ['Exercise: start over', click('btn-ex-restart')]] : []),
    ['Open a lesson, exercise or project…', () => openPicker()],
    ['New project…', click('btn-new')],
    ['Save a copy as my project…', click('btn-copy')],
    ['Open file from disk…', click('btn-open')],
    ['Download this file', click('btn-download')],
    ['Save the circuit as a drawing (SVG)', click('btn-svg')],
    ...(isQasm(app.docs[0].text) ? [['Convert to .qr2', click('btn-export-qr2')]] : [['Export to OpenQASM 3', click('btn-export')]]),
    ['Export to OpenQASM 3 for hardware, gate by gate', click('btn-export-hardware')],
    ['Estimate resources (fault-tolerant machine)', click('btn-estimate')],
    ['IBM Quantum: run on a real quantum computer', () => window.openRemote('ibm', 'run')],
    ['IBM Quantum: jobs and results', () => window.openRemote('ibm', 'jobs')],
    ['Compare devices for this program', () => window.openRemote('compare')],
    ['IonQ: run on its simulators', () => window.openRemote('ionq', 'run')],
    ['IonQ: jobs and results', () => window.openRemote('ionq', 'jobs')],
    ['AI assistant: open', openAssistant],
    ['AI assistant: new chat', () => { openAssistant(); newChat(); }],
    ['AI assistant: provider, key and model', openAiSettings],
    ['Help: getting started', () => openHelp('start')],
    ['Help: the .qr2 language', () => openHelp('language')],
    ['Help: controls and shortcuts', () => openHelp('shortcuts')],
    ['About oxid-qr2 (version)', () => openHelp('about')],
    ['Engine settings', () => toggleDrawer(true)],
    ['Noise model', () => toggleDrawer(true, 'eng-n1')],
    ['Animated run: toggle', () => { $('chk-anim').checked = !$('chk-anim').checked; }],
    ['View: Learn (only the essentials)', () => setMode('learn')],
    ['View: Lab (log, spectrum and every tool)', () => setMode('lab')],
    ['Theme: light', () => setTheme('light')],
    ['Theme: dark', () => setTheme('dark')],
    ['Theme: follow the system', () => setTheme('system')],
    ['Show the log', () => showOutput('log', true)],
    ['Show the spectrum (amplitudes)', () => { setSpecMode('state'); showOutput('spectrum', true); }],
    ['Show the measurement histogram', () => { setSpecMode('shots'); showOutput('spectrum', true); }],
    ['Clear the log', click('btn-log-clear')],
    ...(app.runs.total ? [['Download the counted runs (CSV)', click('btn-csv')]] : []),
    ...(isQasm($('src').value) ? [['Explain the OpenQASM instruction at the caret', () => { $('src').focus(); setTimeout(explainCaret); }]] : []),
    ['Side by side with OpenQASM: toggle', () => $('chk-twin').click()],
    ['Wrap long lines: toggle', () => $('chk-wrap').click()],
    ...panelEntries().map((p) => [`Panel: ${p.open ? 'close' : 'open'} ${p.title}`, p.toggle]),
    ['Panel: open them all', () => Dock.openAll()],
    ['Reset layout', click('btn-layout-reset')],
    ...(lessonThread().current ? [['Restore the original lesson', click('btn-reload')]] : []),
    ['Reset all settings…', click('btn-reset-settings')],
    ['Delete all projects…', click('btn-delete-all')],
    ['Reset all exercises…', click('btn-reset-exercises')],
  ];
  if (!$('btn-archive').hidden) list.push([`${$('btn-archive').textContent} this project`, click('btn-archive')], ['Delete this project', click('btn-delete')]);
  for (const o of $('sel-backend').options) if (!o.disabled) list.push([`Backend: ${o.textContent}`, () => { $('sel-backend').value = o.value; $('sel-backend').dispatchEvent(new Event('change')); }]);
  for (const e of entries()) list.push([`Open: ${e.name}${e.done ? '  ✓' : ''}`, () => openEntry(e.value)]);
  return list;
}
function openPalette() {
  const box = $('palette'), input = $('palette-input'), out = $('palette-list');
  const all = commands();
  let shown = [], cur = 0;
  const paint = () => {
    const words = wordsOf(input.value);
    shown = all.filter(([name]) => matches(words, name)).slice(0, 60);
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
export function initChrome() {
  $('btn-help').onclick = () => openHelp();
  $('btn-help-close').onclick = () => { $('help').hidden = true; };
  $('help').onclick = (ev) => { if (ev.target === $('help')) $('help').hidden = true; };
  document.querySelectorAll('[data-help]').forEach((b) => (b.onclick = () => openHelp(b.dataset.help)));
  // Drop-down menu: it closes on choosing an entry or clicking outside.
  const menu = $('menu-project'), btn = menu.querySelector('.menu-btn'), list = menu.querySelector('.menu-list');
  const setMenu = (open) => {
    // An OpenQASM program has nothing to export to OpenQASM: it can go the other way.
    if (open) { const qasm = isQasm(app.docs[0].text); $('btn-export').hidden = qasm; $('btn-export-qr2').hidden = !qasm; }
    list.hidden = !open; btn.setAttribute('aria-expanded', String(open));
  };
  btn.onclick = (ev) => { ev.stopPropagation(); setMenu(list.hidden); if (!list.hidden) list.querySelector('button').focus(); };
  arrowKeys(list);
  nameKeys();
  list.addEventListener('click', () => setMenu(false));
  document.addEventListener('click', (ev) => { if (!menu.contains(ev.target)) setMenu(false); });
  $('btn-palette').onclick = () => setTimeout(openPalette, 0);
  $('btn-engine').onclick = () => toggleDrawer();
  $('btn-drawer-close').onclick = () => toggleDrawer(false);
  $('st-noise').onclick = () => toggleDrawer(true, 'eng-n1');
  document.querySelectorAll('[data-mode]').forEach((b) => (b.onclick = () => setMode(b.dataset.mode)));
  document.querySelectorAll('[data-out]').forEach((b) => (b.onclick = () => showOutput(b.dataset.out)));
  document.addEventListener('keydown', (ev) => {
    if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === 'k') { ev.preventDefault(); if ($('ask').hidden) openPalette(); }
    else if ((ev.ctrlKey || ev.metaKey) && !ev.shiftKey && !ev.altKey && ev.key.toLowerCase() === 'o') { ev.preventDefault(); if (!document.querySelector('[aria-modal=true]:not([hidden], [hidden] *)')) openPicker(); }
    else if (ev.key === 'F1') { ev.preventDefault(); openHelp(); }
    else if ((ev.key === 'F8' || ev.key === 'F10') && !ev.ctrlKey && !ev.altKey && !ev.metaKey && !document.querySelector('[aria-modal=true]:not([hidden], [hidden] *)')) {
      ev.preventDefault();
      $(ev.key === 'F8' ? (ev.shiftKey ? 'btn-prev' : 'btn-next') : (ev.shiftKey ? 'btn-back' : 'btn-step')).click();
    }
    else if (ev.key === 'Escape') { if (!list.hidden) { setMenu(false); return btn.focus(); } if (!$('palette').hidden) $('palette').hidden = true; else if (!$('picker').hidden) $('picker').hidden = true; else if (!$('help').hidden) $('help').hidden = true; else if (!$('ibm').hidden) window.closeIbm(); else toggleDrawer(false); }
  });
  setMode(setting('mode', 'learn'));
  initTheme();
  showOutput('log');
}

export function setSpecMode(mode) {
  app.specMode = mode;
  document.querySelectorAll('[data-spec]').forEach((b) => b.classList.toggle('active', b.dataset.spec === mode));
  $('shots-tools').hidden = mode !== 'shots';
}
