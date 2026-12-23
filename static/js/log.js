// Log, message banner and output tabs.
import { $, app } from './state.js';
import { saveSetting } from './store.js';

// ─────────────────────────────────────────────────────────────────────────
// Log
// ─────────────────────────────────────────────────────────────────────────
export function log(cls, tag, text) {
  const box = $('log');
  const e = document.createElement('div');
  e.className = `entry ${cls}`;
  const t = document.createElement('span'); t.className = 'tag'; t.textContent = tag;
  e.append(t, document.createTextNode(text));
  box.append(e);
  // In the Learn view the log is not visible: errors also go to the banner.
  if (cls.startsWith('err')) say(tag === 'error' ? 'Error' : `Error · ${tag}`, text, true);
  while (box.children.length > 400) box.firstElementChild.remove();
  e.scrollIntoView({ block: 'nearest' });
  return e;
}
/** Consecutive runs (a panel can launch hundreds) are summed up in a single entry. */
export function logRun(text) {
  const last = $('log').lastElementChild;
  if (last?.dataset.runs) {
    last.dataset.runs = +last.dataset.runs + 1;
    last.firstElementChild.textContent = `run finished · ${last.dataset.runs} runs (latest)`;
    last.lastChild.textContent = text;
    return;
  }
  log('ok', 'run finished', text).dataset.runs = 1;
}
/** Text for the page, with what goes between backquotes as code. */
export const withCode = (text) => text.split(/`([^`\n]+)`/).map((part, i) => {
  if (i % 2 === 0) return document.createTextNode(part);
  const code = document.createElement('code');
  code.textContent = part;
  return code;
});
/** The message that goes with the program: the lesson card or the last breakpoint. */
export function say(title, text, wrong = false) {
  const el = $('say');
  el.classList.toggle('err', wrong);
  el.hidden = !title && !text;
  el.innerHTML = '';
  const b = document.createElement('b'); b.append(...withCode(title));
  el.append(b, ...withCode(text ? ` ${text}` : ''));
}
/** Selects the tab of the Output panel; with `reveal` it brings it into view (switching to Lab if needed). */
export function showOutput(tab, reveal = false) {
  app.out = tab;
  document.querySelectorAll('[data-out]').forEach((b) => b.classList.toggle('active', b.dataset.out === tab));
  $('out-log').hidden = tab !== 'log';
  $('out-spectrum').hidden = tab !== 'spectrum';
  $('spec-tools').hidden = tab !== 'spectrum';
  $('btn-log-clear').hidden = tab !== 'log';
  if (reveal) {
    if (app.mode !== 'lab') setMode('lab');
    Dock.open('output');
    // On a phone the panels are one under the other: go to where the answer is.
    if (matchMedia('(max-width: 900px)').matches) document.querySelector('[data-panel=output]').scrollIntoView({ block: 'end' });
  }
}
export function setMode(mode) {
  app.mode = mode === 'lab' ? 'lab' : 'learn';
  document.body.dataset.mode = app.mode;
  document.querySelectorAll('[data-mode]').forEach((b) => b.classList.toggle('active', b.dataset.mode === app.mode));
  Dock.setHidden('output', app.mode === 'learn');
  saveSetting('mode', app.mode);
}
export function toggleDrawer(open = $('drawer').hidden, focus = null) {
  $('drawer').hidden = !open;
  $('btn-engine').setAttribute('aria-expanded', String(open));
  $('btn-engine').classList.toggle('active', open);
  if (open && focus) $(focus).focus();
}
