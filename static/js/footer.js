// The bar at the bottom: which panels are open, and the way back to the closed ones.
import { $, app } from './state.js';
import { showOutput } from './log.js';

/** The panels that can be opened now, with what a click on each one does. The
 *  output does not show in the Learn view: opening it goes to Lab. */
export function panelEntries() {
  return Dock.list().filter((p) => !p.hidden || p.id === 'output').map((p) => ({
    ...p, toggle: () => (p.open ? Dock.close(p.id) : p.id === 'output' ? showOutput(app.out, true) : Dock.open(p.id)),
  }));
}

const button = (text, title, onclick) => {
  const b = document.createElement('button');
  b.type = 'button'; b.textContent = text; b.title = title; b.onclick = onclick;
  return b;
};

/** In a menu the arrows go from one entry to the next, and Home and End to the ends. */
export function arrowKeys(menu) {
  menu.addEventListener('keydown', (ev) => {
    const items = [...menu.querySelectorAll('button')].filter((b) => b.getClientRects().length), at = items.indexOf(document.activeElement);
    const to = { ArrowDown: at + 1, ArrowUp: at < 0 ? -1 : at - 1, Home: 0, End: -1 }[ev.key];
    if (to === undefined || !items.length) return;
    ev.preventDefault();
    items[(to + items.length) % items.length].focus();
  });
}

export function paintPanels() {
  const list = panelEntries(), menu = $('panels-list');
  const focused = menu.contains(document.activeElement) ? [...menu.children].indexOf(document.activeElement) : -1;
  menu.replaceChildren(...list.map((p) => {
    const b = button(p.title, p.open ? 'Close this panel' : 'Open this panel', p.toggle);
    b.setAttribute('role', 'menuitemcheckbox');
    b.setAttribute('aria-checked', String(p.open));
    return b;
  }), document.createElement('hr'), button('Open them all', '', () => Dock.openAll()), button('Original arrangement', 'Every panel back to its place and size', () => Dock.reset()));
  for (const b of menu.querySelectorAll(':scope > button:not([role])')) b.setAttribute('role', 'menuitem');
  menu.children[focused]?.focus();
  // The closed ones, one click away. The one just used goes away: the keyboard goes on from the menu.
  const used = $('panels-closed').contains(document.activeElement);
  $('panels-closed').replaceChildren(...list.filter((p) => !p.open && !p.hidden).map((p) => button(`+ ${p.title}`, `Open the ${p.title} panel again`, p.toggle)));
  if (used) $('btn-panels').focus();
}

export function initFooter() {
  const menu = $('panels-list'), btn = $('btn-panels');
  const show = (on) => { menu.hidden = !on; btn.setAttribute('aria-expanded', String(on)); };
  btn.onclick = () => { show(menu.hidden); if (!menu.hidden) menu.firstElementChild?.focus(); };
  // Repainting takes the clicked entry out of the page: look at the path, not at where it is.
  document.addEventListener('click', (ev) => { if (!ev.composedPath().includes(menu) && !ev.composedPath().includes(btn)) show(false); }, true);
  document.addEventListener('keydown', (ev) => { if (ev.key === 'Escape' && !menu.hidden) { show(false); btn.focus(); } });
  arrowKeys(menu);
  // Closing a panel takes its button away: the keyboard goes on from the menu.
  $('dock').addEventListener('click', (ev) => { if (ev.target.closest('.btn-close')) btn.focus(); }, true);
  paintPanels();
}
