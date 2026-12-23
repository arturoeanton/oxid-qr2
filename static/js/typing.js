// What the editor does while you type: indentation, comments, and where an
// error is. Text goes in through `insertText`, so the browser's undo works.
import { $, app } from './state.js';
import { curDoc, showDoc } from './editor.js';
import { revealLine } from './circuit.js';

const STEP = '  ';
const type = (text) => (text ? document.execCommand('insertText', false, text) : document.execCommand('delete'));

/** The whole lines touched by the selection. */
function lines(src) {
  const from = src.value.lastIndexOf('\n', src.selectionStart - 1) + 1;
  // A selection that ends at the start of a line does not include that line.
  const last = src.selectionEnd > src.selectionStart && src.value[src.selectionEnd - 1] === '\n' ? src.selectionEnd - 1 : src.selectionEnd;
  const end = src.value.indexOf('\n', last);
  const to = end < 0 ? src.value.length : end;
  return { from, to, rows: src.value.slice(from, to).split('\n') };
}
/** Replaces those lines; one line keeps its caret, several stay selected. */
function rewrite(src, change) {
  const { from, to, rows } = lines(src), { selectionStart: start, selectionEnd: end } = src;
  const after = change(rows).join('\n');
  if (after === rows.join('\n')) return;
  src.setSelectionRange(from, to);
  type(after);
  if (rows.length > 1) src.setSelectionRange(from, from + after.length);
  else {
    const moved = after.length - (to - from);
    src.setSelectionRange(Math.max(from, start + moved), Math.max(from, end + moved));
  }
}
const indent = (rows) => rows.map((r) => (r ? STEP + r : r));
const outdent = (rows) => rows.map((r) => r.replace(/^(\t| {1,2})/, ''));
function comment(rows) {
  const code = rows.filter((r) => r.trim());
  if (code.length && code.every((r) => r.trimStart().startsWith('//'))) return rows.map((r) => r.replace(/^(\s*)\/\/ ?/, '$1'));
  const margin = Math.min(...code.map((r) => r.search(/\S/)));
  return rows.map((r) => (r.trim() ? `${r.slice(0, margin)}// ${r.slice(margin)}` : r));
}

function newLine(src) {
  const { value, selectionStart: at, selectionEnd: end } = src;
  const before = value.slice(value.lastIndexOf('\n', at - 1) + 1, at);
  const margin = before.match(/^[ \t]*/)[0], opens = /\{\s*$/.test(before);
  type(`\n${margin}${opens ? STEP : ''}`);
  // Between braces, the closing one goes to its own line.
  if (opens && value[end] === '}') {
    const caret = src.selectionStart;
    type(`\n${margin}`);
    src.setSelectionRange(caret, caret);
  }
}

/** A key pressed in the editor. Returns whether it has been dealt with. */
function onKey(src, ev) {
  if (ev.isComposing || curDoc().kind === 'export') return false;
  const command = ev.ctrlKey || ev.metaKey, several = src.value.slice(src.selectionStart, src.selectionEnd).includes('\n');
  if (command && ev.key === '/' && curDoc().kind === 'qr2') rewrite(src, comment);
  else if (command || ev.altKey) return false;
  else if (ev.key === 'Tab' && several) rewrite(src, ev.shiftKey ? outdent : indent);
  // Shift+Tab without a selection leaves the editor: the keyboard is never trapped.
  else if (ev.key === 'Tab' && !ev.shiftKey) type(STEP);
  else if (ev.key === 'Enter' && !ev.shiftKey) newLine(src);
  else if (ev.key === '}' && src.selectionStart === src.selectionEnd && /(^|\n)[ \t]*[ ]{2}$/.test(src.value.slice(0, src.selectionStart))) {
    src.setSelectionRange(src.selectionStart - STEP.length, src.selectionStart);
    type('}');
  } else return false;
  return true;
}

/** Where a line and a column of the program are in its text. */
function placeOf({ line, col }) {
  const text = app.docs[0].text, rows = text.split('\n');
  const start = rows.slice(0, line - 1).reduce((n, r) => n + r.length + 1, 0);
  return Math.min(text.length, start + [...(rows[line - 1] || '')].slice(0, col - 1).join('').length);
}

/** What can be done about an error with one click: `[words of the button, action]`, or nothing. */
function fixFor(error) {
  const [, wrong, right] = /`([^`]+)` — did you mean `([^`]+)`\?/.exec(error.msg) || [];
  if (right) {
    // The error may point at the start of the statement: the word is there or after it, on that line.
    const text = app.docs[0].text, from = placeOf(error), end = (text + '\n').indexOf('\n', from);
    const word = new RegExp(`(?<![\\w.])${wrong.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}(?!\\w)`).exec(text.slice(from, end));
    if (!word) return null;
    return [`Change to ${right}`, () => {
      if (app.doc !== 0) showDoc(0);
      const src = $('src'), at = from + word.index;
      src.focus({ preventScroll: true });
      src.setSelectionRange(at, at + wrong.length);
      type(right);
    }];
  }
  if (/this backend supports up to \d+.*MPS/.test(error.msg) && $('sel-backend').value !== 'mps') {
    return ['Use MPS', () => { $('sel-backend').value = 'mps'; $('sel-backend').dispatchEvent(new Event('change')); }];
  }
  return null;
}
/** Shows the button that corrects `error`, when there is something to do about it. */
export function offerFix(error) {
  const b = $('btn-fix'), fix = error && fixFor(error);
  b.hidden = !fix;
  if (fix) [b.textContent, b.onclick] = fix;
}

/** Puts the caret where the compiler found the error. */
export function goToError() {
  const at = app.compileError;
  if (!at) return;
  if (app.doc !== 0) showDoc(0);
  const src = $('src'), caret = placeOf(at);
  revealLine(at.line);
  src.focus({ preventScroll: true });
  src.setSelectionRange(caret, caret);
}

export function initTyping() {
  const src = $('src');
  src.addEventListener('keydown', (ev) => { if (onKey(src, ev)) ev.preventDefault(); });
  $('btn-error').onclick = goToError;
}
