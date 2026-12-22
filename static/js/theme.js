// Light and dark themes.
//
// The colours live in style.css as `light-dark(light, dark)`: the page follows
// the system unless the user picked a theme, which goes on <html> as
// `data-theme` (the server writes it into the page, so there is no flash).
// Canvases cannot read CSS variables, so `ink()` resolves the `--draw-*`
// colours once per theme. The forms of the lessons get the theme by message.
import { $, wake } from './state.js';
import { saveSetting, setting } from './store.js';

const CHOICES = ['system', 'light', 'dark'];
const LABEL = { system: 'follows the system', light: 'light', dark: 'dark' };
const DRAW = ['wire', 'rail', 'now', 'done', 'todo', 'now-fill', 'done-fill', 'todo-fill', 'bp-done', 'bp-todo',
  'flow-now', 'flow-done', 'flow-todo', 'set-now', 'set-done', 'set-todo', 'margin', 'rail-label', 'label',
  'halo', 'sphere-hi', 'sphere-lo', 'sphere-edge', 'equator', 'center', 'ring', 'name', 'ancilla', 'note',
  'grid', 'axis', 'hint'];
const dark = window.matchMedia('(prefers-color-scheme: dark)');
const listeners = new Set();
let palette = null;

/** What the user chose: 'system', 'light' or 'dark'. */
export const themeChoice = () => (CHOICES.includes(document.documentElement.dataset.theme) ? document.documentElement.dataset.theme : 'system');
/** The theme on screen now. */
export const isLight = () => (themeChoice() === 'system' ? !dark.matches : themeChoice() === 'light');
/** For the forms: what their `color-scheme` must be. */
export const colorScheme = () => (themeChoice() === 'system' ? 'light dark' : themeChoice());
/** Somebody that must repaint or pass the theme on (the forms). */
export const onTheme = (react) => listeners.add(react);

/** The canvas colours of the theme on screen, by name (`now-fill` → `nowFill`). */
export function ink() {
  if (palette) return palette;
  const probe = document.createElement('i');
  probe.hidden = true;
  document.body.append(probe);
  palette = { light: isLight() };
  for (const name of DRAW) {
    probe.style.color = `var(--draw-${name})`;
    palette[name.replace(/-(\w)/g, (_, c) => c.toUpperCase())] = getComputedStyle(probe).color;
  }
  probe.remove();
  return palette;
}

/** `rgb(r, g, b)` with transparency, for gradients and glows. */
export const alpha = (color, a) => color.replace(/^rgba?\(([^,]+),([^,]+),([^,)]+).*$/, `rgba($1,$2,$3, ${a})`);

function changed() {
  palette = null;
  const choice = themeChoice(), button = $('btn-theme');
  if (button) {
    const next = CHOICES[(CHOICES.indexOf(choice) + 1) % CHOICES.length];
    button.dataset.theme = choice;
    button.setAttribute('aria-label', `Theme: ${LABEL[choice]}`);
    button.title = `Theme: ${LABEL[choice]}. ${next === 'system' ? 'Click to follow the system' : `Click for the ${next} theme`}.`;
  }
  wake();
  for (const react of listeners) react();
}

export function setTheme(choice) {
  if (!CHOICES.includes(choice)) choice = 'system';
  if (choice === 'system') delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = choice;
  saveSetting('theme', choice);
  changed();
}

export function initTheme() {
  // The server already wrote the stored choice; another tab may have changed it since.
  const stored = setting('theme', 'system');
  if (stored !== themeChoice()) setTheme(stored);
  $('btn-theme').onclick = () => setTheme(CHOICES[(CHOICES.indexOf(themeChoice()) + 1) % CHOICES.length]);
  dark.addEventListener('change', () => { if (themeChoice() === 'system') changed(); });
  changed();
}
