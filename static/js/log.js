// Bitácora, cartel de mensajes y pestañas de salida.
import { $, app } from './state.js';

// ─────────────────────────────────────────────────────────────────────────
// Bitácora
// ─────────────────────────────────────────────────────────────────────────
export function log(cls, tag, text) {
  const box = $('log');
  const e = document.createElement('div');
  e.className = `entry ${cls}`;
  const t = document.createElement('span'); t.className = 'tag'; t.textContent = tag;
  e.append(t, document.createTextNode(text));
  box.append(e);
  // En la vista Learn la bitácora no está a la vista: los errores van también al cartel.
  if (cls.startsWith('err')) say(`Error · ${tag}`, text);
  while (box.children.length > 400) box.firstElementChild.remove();
  e.scrollIntoView({ block: 'nearest' });
  return e;
}
/** Las corridas consecutivas (un panel puede lanzar cientos) se resumen en una sola entrada. */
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
/** El mensaje que acompaña al programa: la tarjeta de la lección o el último breakpoint. */
export function say(title, text) {
  const el = $('say');
  el.hidden = !title && !text;
  el.innerHTML = '';
  const b = document.createElement('b'); b.textContent = title;
  el.append(b, document.createTextNode(text ? ` ${text}` : ''));
}
/** Elige la pestaña del panel Output; con `reveal` lo trae a la vista (pasa a Lab si hace falta). */
export function showOutput(tab, reveal = false) {
  app.out = tab;
  document.querySelectorAll('[data-out]').forEach((b) => b.classList.toggle('active', b.dataset.out === tab));
  $('out-log').hidden = tab !== 'log';
  $('out-spectrum').hidden = tab !== 'spectrum';
  $('spec-modes').hidden = tab !== 'spectrum';
  $('btn-log-clear').hidden = tab !== 'log';
  if (reveal) { if (app.mode !== 'lab') setMode('lab'); Dock.collapse('output', false); }
}
export function setMode(mode) {
  app.mode = mode === 'lab' ? 'lab' : 'learn';
  document.body.dataset.mode = app.mode;
  document.querySelectorAll('[data-mode]').forEach((b) => b.classList.toggle('active', b.dataset.mode === app.mode));
  Dock.setHidden('output', app.mode === 'learn');
  try { localStorage.setItem('oxid-qr2.mode', app.mode); } catch { /* sin almacenamiento */ }
}
export function toggleDrawer(open = $('drawer').hidden, focus = null) {
  $('drawer').hidden = !open;
  $('btn-engine').setAttribute('aria-expanded', String(open));
  $('btn-engine').classList.toggle('active', open);
  if (open && focus) $(focus).focus();
}
