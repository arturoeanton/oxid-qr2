// The program in the other language, next to the editor: OpenQASM 3 for a `.qr2`
// program, and `.qr2` for an OpenQASM one. The line of the caret is marked in both.
import { $, app } from './state.js';
import { editedAssets } from './session.js';
import { highlightLines, isQasm, revealSource } from './editor.js';
import { saveSetting } from './store.js';

const WAIT = 250;                // ms without typing before translating
const twin = { on: false, lines: [], shown: '', busy: false, again: false, timer: 0, marked: '' };

export const twinOn = () => twin.on;

export function setTwin(on) {
  twin.on = on;
  saveSetting('twin', on);
  $('chk-twin').checked = on;
  place();
  if (on) translate();
}
/** It goes with the program: the HTML of a form or an exported copy have no other side. */
function place() {
  const seen = twin.on && app.doc === 0;
  $('twin').hidden = !seen;
  Dock.widen('editor', seen ? 0.62 : 0);
}

/** What is in the editor changed, or another file is in front. */
export function refreshTwin() {
  if ($('twin').hidden !== !(twin.on && app.doc === 0)) place();
  if (!twin.on || app.doc !== 0) return;
  clearTimeout(twin.timer);
  twin.timer = setTimeout(translate, WAIT);
}

const request = () => JSON.stringify({ source: app.docs[0].text, params: app.params, assets: editedAssets() });
const say = (text, wrong = false) => { $('twin-state').textContent = text; $('twin-state').classList.toggle('wrong', wrong); };

/** One translation at a time; what is typed meanwhile is translated when it ends. */
async function translate() {
  clearTimeout(twin.timer);
  if (!twin.on) return;
  if (twin.busy) { twin.again = true; return; }
  const body = request();
  if (body === twin.shown) return;
  twin.busy = true;
  const slow = setTimeout(() => say('translating…'), 400);
  let answer;
  try {
    answer = await (await fetch('/api/translate', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body })).json();
  } catch { answer = { ok: false, error: 'the simulator did not answer' }; }
  clearTimeout(slow);
  twin.busy = false;
  if (answer.ok) {
    twin.shown = body;
    show(answer.value);
  } else {
    // The last good one stays, except if it was of another program.
    const other = twin.program !== app.docs[0].name;
    if (other) show({ text: '', lines: [], language: isQasm(app.docs[0].text) ? 'qr2' : 'qasm3' });
    say(other ? answer.error : `not up to date: ${answer.error}`, true);
  }
  if (twin.again) { twin.again = false; translate(); }
}

function show({ text, lines, language }) {
  twin.program = app.docs[0].name;
  twin.lines = lines;
  twin.marked = '';
  $('twin-name').textContent = language === 'qr2' ? '.qr2' : 'OpenQASM 3';
  const rows = text ? highlightLines(text.replace(/\n$/, '')) : [];
  $('twin-hl').innerHTML = rows.map((html) => `<div class="ln">${html}</div>`).join('');
  $('twin-code').style.setProperty('--gutter', `${Math.max(3, String(rows.length).length + 1)}ch`);
  say('');
  markTwin();
}

/** Line of the program that is being looked at: the caret's, or the one that runs. */
function current() {
  const src = $('src');
  if (document.activeElement !== src && app.activeLine) return app.activeLine;
  return src.value.slice(0, src.selectionStart).split('\n').length;
}
/** The lines written for one line of the program; if it has none, for the closest one before. */
function written(line) {
  let best = 0;
  for (const l of twin.lines) if (l <= line && l > best) best = l;
  return best ? twin.lines.flatMap((l, i) => (l === best ? [i] : [])) : [];
}
export function markTwin(line = current(), follow = true) {
  if (!twin.on || app.doc !== 0) return;
  const rows = written(line), key = `${line}:${rows}`;
  if (key === twin.marked) return;
  twin.marked = key;
  const hl = $('twin-hl');
  document.querySelectorAll('.ln.twin-mark').forEach((e) => e.classList.remove('twin-mark'));
  app.lineEls[line - 1]?.classList.add('twin-mark');
  for (const i of rows) hl.children[i]?.classList.add('twin-mark');
  const first = hl.children[rows[0]], last = hl.children[rows[rows.length - 1]];
  if (!follow || !first) return;
  const box = $('twin-code').getBoundingClientRect(), a = first.getBoundingClientRect(), b = last.getBoundingClientRect();
  if (a.top < box.top + 4 || Math.min(b.bottom, a.top + box.height / 2) > box.bottom - 24) $('twin-code').scrollTop += a.top - box.top - box.height / 3;
}

export function initTwin(on) {
  $('chk-twin').onchange = (ev) => setTwin(ev.target.checked);
  $('btn-twin-close').onclick = () => { setTwin(false); $('src').focus(); };
  document.addEventListener('selectionchange', () => { if (document.activeElement === $('src')) markTwin(); });
  // The other way round: a click on a line of the translation goes to where it comes from.
  $('twin-hl').addEventListener('click', (ev) => {
    if (String(getSelection())) return;   // text is being selected, to copy it
    const row = ev.target.closest('.ln'), line = row && twin.lines[[...$('twin-hl').children].indexOf(row)];
    if (line) { revealSource(line); markTwin(line, false); }
  });
  if (on) setTwin(true);
}
