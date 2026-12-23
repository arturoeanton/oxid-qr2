// Questions to the user: a yes or no, or a name. The browser's own (`confirm`,
// `prompt`) stop the page, ignore the theme and are missing in some embedded ones.
import { $ } from './state.js';

let settle = null;               // answers the question on screen

/**
 * Asks and waits. `{ title, text, yes, no, danger, value, label, check }`. With a
 * `value` it asks for a text, which `check` refuses by returning why. Answers the
 * text or `true`, and `null` when the user cancels. `no: null` leaves one button.
 */
export function ask({ title, text = '', yes = 'OK', no = 'Cancel', danger = false, value = null, label = 'Name', check = () => '' }) {
  settle?.(null);
  const box = $('ask'), field = $('ask-input'), asksText = value != null;
  const opener = document.activeElement;
  $('ask-title').textContent = title;
  $('ask-text').textContent = text;
  $('ask-text').hidden = !text;
  $('ask-field').hidden = !asksText;
  $('ask-label').textContent = label;
  $('ask-yes').textContent = yes;
  $('ask-yes').className = danger ? 'danger' : 'primary';
  $('ask-no').hidden = no == null;
  $('ask-no').textContent = no ?? '';
  field.value = value ?? '';
  const why = () => (asksText ? check(field.value.trim()) : '');
  const paint = () => {
    const wrong = why();
    $('ask-error').textContent = wrong;
    field.setAttribute('aria-invalid', String(!!wrong));
    $('ask-yes').disabled = !!wrong;
  };
  paint();
  box.hidden = false;
  if (asksText) { field.focus(); field.select(); } else $(danger && no != null ? 'ask-no' : 'ask-yes').focus();
  return new Promise((resolve) => {
    settle = (answer) => {
      settle = null;
      box.hidden = true;
      // An entry of a menu is hidden by now: the keyboard goes back to the menu's button.
      const back = opener?.getClientRects().length ? opener : opener?.closest?.('.menu')?.querySelector('button');
      if (back?.isConnected) back.focus();
      resolve(answer);
    };
    field.oninput = paint;
    $('ask-form').onsubmit = (ev) => { ev.preventDefault(); if (!why()) settle?.(asksText ? field.value.trim() : true); };
    $('ask-no').onclick = () => settle?.(null);
    box.onclick = (ev) => { if (ev.target === box) settle?.(null); };
    box.onkeydown = (ev) => { if (ev.key === 'Escape') { ev.stopPropagation(); settle?.(null); } };
  });
}
