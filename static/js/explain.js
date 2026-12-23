// What an OpenQASM instruction does, in one line, when the mouse rests on it. The
// server writes the explanations of a whole program at once; here, the one under the
// mouse is found and shown.
import { $ } from './state.js';
import { curDoc, isQasm } from './editor.js';

const REST = 350;                 // ms with the mouse still
let known = { text: null, notes: null }, timer = 0, at = null;

const hide = () => { clearTimeout(timer); $('explain').hidden = true; at = null; };

/** The notes of a program: `[line, column, line, column, text]`. */
async function notesOf(text) {
  if (known.text === text) return known.notes;
  const mine = { text, notes: null };
  mine.notes = fetch('/api/explain', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ source: text }) })
    .then((r) => r.json()).then((a) => (a.ok ? a.value : []))
    .catch(() => { if (known === mine) known = { text: null, notes: null }; return []; });
  known = mine;
  return mine.notes;
}

/** Where the text of a note is on one line of the screen: columns `from` to `to`, counted from 1. */
function boxes(row, from, to) {
  const range = document.createRange(), walk = document.createTreeWalker(row, NodeFilter.SHOW_TEXT);
  let seen = 0, started = false;
  for (let node = walk.nextNode(); node; node = walk.nextNode()) {
    // The server counts characters; the page, UTF-16 units.
    const letters = [...node.data], unit = (n) => letters.slice(0, n).join('').length;
    if (!started && from - 1 < seen + letters.length) { range.setStart(node, unit(from - 1 - seen)); started = true; }
    if (started) range.setEnd(node, unit(Math.min(letters.length, to - seen)));
    seen += letters.length;
    if (seen >= to) break;
  }
  return started ? [...range.getClientRects()] : [];
}

/** The part of a note that is on a line. */
const span = ([l1, c1, l2, c2], line) => (line < l1 || line > l2 ? null : [line === l1 ? c1 : 1, line === l2 ? c2 : Infinity]);

function show(note, box) {
  const tip = $('explain'), key = note.join();
  if (at === key && !tip.hidden) return;
  at = key;
  tip.textContent = note[4];
  tip.hidden = false;
  const size = tip.getBoundingClientRect();
  tip.style.left = `${Math.max(8, Math.min(box.left, innerWidth - size.width - 8))}px`;
  // Below the instruction, or above it if there is no room.
  tip.style.top = `${box.bottom + 6 + size.height > innerHeight ? box.top - size.height - 6 : box.bottom + 6}px`;
}

/** The surface under the mouse: its lines and its text. */
const surfaces = {
  editor: () => ({ rows: $('hl').children, text: $('src').value, on: curDoc()?.kind !== 'html' }),
  'twin-code': () => ({ rows: $('twin-hl').children, text: [...$('twin-hl').children].map((r) => r.textContent).join('\n'), on: true }),
};

function rowAt(rows, y) {
  let low = 0, high = rows.length - 1;
  while (low <= high) {
    const mid = (low + high) >> 1, r = rows[mid].getBoundingClientRect();
    if (y < r.top) high = mid - 1;
    else if (y >= r.bottom) low = mid + 1;
    else return mid + 1;
  }
  return 0;
}
async function under(id, x, y) {
  const { rows, text, on } = surfaces[id]();
  if (!on || !isQasm(text)) return hide();
  const line = rowAt(rows, y);
  if (!line) return hide();
  const notes = await notesOf(text);
  if (surfaces[id]().text !== text) return;       // it changed meanwhile
  for (const note of notes) {
    if (note[0] > line) break;
    const part = span(note, line);
    const hit = part && boxes(rows[line - 1], ...part).find((r) => x >= r.left - 2 && x <= r.right + 2 && y >= r.top - 3 && y <= r.bottom + 3);
    if (hit) return show(note, hit);
  }
  hide();
}

/** For the keyboard: the instruction where the caret is. */
export async function explainCaret() {
  const src = $('src'), text = src.value;
  if (curDoc()?.kind === 'html' || !isQasm(text)) return;
  const before = text.slice(0, src.selectionStart).split('\n'), line = before.length, col = [...before[line - 1]].length + 1;
  const notes = await notesOf(text), on = notes.filter((n) => span(n, line));
  const note = on.find((n) => { const [a, b] = span(n, line); return col >= a && col <= b + 1; }) || on[0];
  const box = note && boxes($('hl').children[line - 1], ...span(note, line))[0];
  if (box) show(note, box);
}

export function initExplain() {
  for (const id of Object.keys(surfaces)) {
    $(id).addEventListener('mousemove', (ev) => {
      if (ev.buttons) return hide();
      clearTimeout(timer);
      const { clientX: x, clientY: y } = ev;
      // Once one is on screen, the next ones come at once.
      timer = setTimeout(() => under(id, x, y), $('explain').hidden ? REST : 40);
    });
    $(id).addEventListener('mouseleave', hide);
    $(id).addEventListener('scroll', hide);
  }
  $('src').addEventListener('input', hide);
  document.addEventListener('mousedown', hide);
  document.addEventListener('keydown', (ev) => {
    if ((ev.ctrlKey || ev.metaKey) && !ev.shiftKey && !ev.altKey && ev.key === '.' && document.activeElement === $('src')) {
      ev.preventDefault();
      explainCaret();
    } else hide();
  });
}
