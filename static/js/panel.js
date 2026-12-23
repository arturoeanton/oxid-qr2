// The program's `ui` panel: isolated iframe and postMessage bridge.
import { $, app } from './state.js';
import { compileCmd, exec, send, stopAll } from './session.js';
import { log } from './log.js';
import { scheduleSave } from './projects.js';
import { colorScheme, onTheme } from './theme.js';

// ─────────────────────────────────────────────────────────────────────────
// Program panel: isolated iframe + postMessage bridge
// ─────────────────────────────────────────────────────────────────────────
//
// Security model: the HTML of a `ui` is code that comes with the program,
// so it is treated as untrusted.
//   · <iframe sandbox="allow-scripts"> WITHOUT allow-same-origin: opaque
//     origin. It cannot read the IDE's DOM, cookies or localStorage, navigate
//     the page or open windows.
//   · Content-Security-Policy `default-src 'none'`: no network (fetch,
//     WebSocket, external images or scripts). Only its own inline HTML/CSS/JS.
//   · All it can do is postMessage with this protocol, and the IDE validates
//     every message. The server also rejects WebSockets from another origin.
//
// Protocol (every message carries `qr2: 1`):
//   panel → IDE   set_params {params}, compile, run, step, reset, stop,
//                 call {id, fn, args}, log {text}, failed {text}, stopped,
//                 fields {fields}: what a person typed in the form's controls
//   IDE → panel   compiled {ok, ram, …stats | error}, measurement {cregs, pc, total},
//                 finished {cregs, elapsed_ms}, error {msg}, log {text},
//                 result {id, ok, value | error}, stop, theme {scheme},
//                 fields {fields}: what was typed the last time, to fill it in
//   In the remote devices dialog (js/remote_form.js) the same form also gets
//   `source` in `finished` and in a `shots` result, and remote_result {source,
//   shots, results} when a job ends.
//
// The iframe also gets the `qr2` object, a wrapper of ~30 lines over this
// protocol (promises for compile / run / call).
const PANEL_CSP = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; form-action 'none'; base-uri 'none'";
// The same two themes as the IDE. Forms written for the dark one may use its
// colours in SVG attributes (fill="#7b8794"): those follow the theme too.
const PANEL_STYLE = `
  :root { --bg:light-dark(#ffffff,#0e131b); --panel-2:light-dark(#eef1f5,#131a24); --line:light-dark(#d3dae3,#1f2937);
          --text:light-dark(#18212c,#d7dee8); --soft:light-dark(#364252,#b6c0cc); --dim:light-dark(#5b6776,#7b8794);
          --muted:light-dark(#a7b1bd,#3a4656); --accent:light-dark(#087f70,#37e0c8); --accent-2:light-dark(#6a48c9,#b48cff);
          --warn:light-dark(#9a5b00,#ffb454); --err:light-dark(#c42b3c,#ff5d6c); --ok:light-dark(#1d7f34,#7ee787); }
  [fill="#7b8794"] { fill: var(--dim); } [fill="#5b6777"] { fill: var(--dim); }
  [fill="#37e0c8"] { fill: var(--accent); } [stroke="#37e0c8"] { stroke: var(--accent); }
  [fill="#b48cff"] { fill: var(--accent-2); } [stroke="#b48cff"] { stroke: var(--accent-2); }
  [fill="#ffb454"] { fill: var(--warn); } [stroke="#ffb454"] { stroke: var(--warn); }
  [fill="#ff5d6c"] { fill: var(--err); } [stroke="#ff5d6c"] { stroke: var(--err); }
  [fill="#7ee787"] { fill: var(--ok); } [stroke="#7ee787"] { stroke: var(--ok); }
  [stroke="#3a4656"], [stroke="#2a3442"] { stroke: var(--muted); } [stroke="#1f2937"], [stroke="#1a2230"] { stroke: var(--line); }
  [fill="#131a24"] { fill: var(--panel-2); } [fill="#0e131b"] { fill: var(--bg); }
  [fill="rgba(126,231,135,.13)"] { fill: color-mix(in srgb, var(--ok) 13%, transparent); }
  [fill="rgba(180,140,255,.13)"] { fill: color-mix(in srgb, var(--accent-2) 13%, transparent); }
  * { box-sizing: border-box; }
  body { margin: 0; padding: 10px; background: var(--bg); color: var(--text); font: 12.5px/1.45 ui-monospace, "SF Mono", Menlo, Consolas, monospace; }
  label { display: flex; flex-direction: column; gap: 3px; font-size: 11px; color: var(--dim); flex: 1; min-width: 0; }
  label b { color: var(--text); }
  .row { display: flex; gap: 8px; align-items: end; flex-wrap: wrap; margin: 6px 0; }
  select, input[type=text], input[type=number] { background: var(--panel-2); color: var(--text); border: 1px solid var(--line); border-radius: 5px; padding: 4px 7px; font: inherit; width: 100%; min-width: 0; }
  input[type=range] { accent-color: var(--accent); width: 100%; }
  button { background: var(--panel-2); color: var(--text); border: 1px solid var(--line); border-radius: 5px; padding: 4px 10px; font: inherit; cursor: pointer; white-space: nowrap; }
  button:hover:not(:disabled) { border-color: var(--accent); color: var(--accent); }
  button:disabled { opacity: .45; cursor: not-allowed; }
  button.primary { background: rgba(55,224,200,.12); border-color: var(--accent); color: var(--accent); }
  :focus-visible { outline: 1px solid var(--accent); }
  table { width: 100%; border-collapse: collapse; font-size: 11.5px; margin: 4px 0; }
  th, td { text-align: left; padding: 3px 6px; border-bottom: 1px solid var(--line); vertical-align: top; }
  th { color: var(--dim); font-weight: 600; }
  code { color: var(--accent); }
`;
// Wrapper that runs INSIDE the iframe (it is serialized with toString()).
function panelBridge() {
  const handlers = {}, calls = new Map();
  let waiters = [], seq = 0, haltedUntil = 0;
  // After Stop, a form that was in a loop must not start the next run. It can
  // again as soon as somebody touches it.
  const guard = () => { if (Date.now() < haltedUntil) throw new Error('stopped'); };
  for (const what of ['pointerdown', 'keydown', 'input', 'change']) addEventListener(what, (ev) => { if (ev.isTrusted) haltedUntil = 0; }, true);
  const post = (type, data) => parent.postMessage({ qr2: 1, type, ...(data || {}) }, '*');
  // Mistakes in the form's own script would otherwise be invisible.
  addEventListener('error', (ev) => post('failed', { text: `${ev.message}${ev.lineno ? ` (line ${ev.lineno})` : ''}` }));
  addEventListener('unhandledrejection', (ev) => post('failed', { text: String(ev.reason?.message || ev.reason) }));
  addEventListener('message', (ev) => {
    const m = ev.data;
    if (ev.source !== parent || !m || m.qr2 !== 1) return;
    if (m.type === 'fields') { kept = { ...m.fields }; builds.observe(document, { childList: true, subtree: true }); giveBack(); return; }
    if (m.type === 'theme') { document.documentElement.style.colorScheme = m.scheme; return; }
    if (m.type === 'result') {
      const c = calls.get(m.id);
      calls.delete(m.id);
      if (c) m.ok ? c.resolve(m.value) : c.reject(new Error(m.error));
      return;
    }
    if (m.type === 'lost' || m.type === 'stop') {
      if (m.type === 'stop') { haltedUntil = Date.now() + 2000; post('stopped'); }
      const lost = new Error(m.type === 'stop' ? 'stopped' : 'the connection to the simulator was lost');
      calls.forEach((c) => c.reject(lost)); calls.clear();
      waiters.splice(0).forEach((w) => w.resolve({ type: 'error', msg: lost.message }));
      return;
    }
    (handlers[m.type] || []).forEach((h) => h(m));
    const hit = waiters.filter((w) => w.types.includes(m.type));
    waiters = waiters.filter((w) => !hit.includes(w));
    hit.forEach((w) => w.resolve(m));
  });
  // What a person types in the form: told to the IDE, which gives it back when the
  // lesson is opened again. Passwords and files are nobody else's business.
  const typed = {};
  let kept = {};
  const FIELDS = 'input, select, textarea';
  const nameOf = (e) => (e.type === 'radio' ? `radio:${e.name}` : e.id || e.name || `${e.tagName}#${[...document.querySelectorAll(e.tagName)].indexOf(e)}`);
  const typing = (ev) => {
    const e = ev.target;
    if (!ev.isTrusted || !e.matches?.(FIELDS) || e.type === 'password' || e.type === 'file') return;
    typed[nameOf(e)] = e.type === 'checkbox' ? e.checked : e.value;
    post('fields', { fields: typed });
  };
  for (const what of ['input', 'change']) addEventListener(what, typing);
  /** Fills in the fields that are there; the form may build others later. */
  const giveBack = () => {
    for (const e of document.querySelectorAll(FIELDS)) {
      const name = nameOf(e), value = kept[name];
      if (value === undefined || (e.type === 'radio' && e.value !== value) || (e.tagName === 'SELECT' && ![...e.options].some((o) => o.value === value))) continue;
      delete kept[name];
      typed[name] = value;
      if (e.type === 'radio' || e.type === 'checkbox') e.checked = value !== false; else e.value = value;
      for (const what of ['input', 'change']) e.dispatchEvent(new Event(what, { bubbles: true }));
    }
    if (!Object.keys(kept).length) builds.disconnect();
  };
  const builds = new MutationObserver(giveBack);
  const next = (...types) => new Promise((resolve) => waiters.push({ types, resolve }));
  const expect = async (type) => {
    for (;;) {
      const m = await next(type, 'error', 'compiled');
      if (m.type === 'error') throw new Error(m.msg);
      if (m.ok === false) throw new Error(`${m.error.line ? `line ${m.error.line}: ` : ''}${m.error.msg}`);
      if (m.type === type) return m;   // a run may have to compile first
    }
  };
  window.qr2 = {
    post, next,
    on(type, handler) { (handlers[type] = handlers[type] || []).push(handler); },
    setParams(params) { post('set_params', { params }); },
    async compile() { guard(); post('compile'); return expect('compiled'); },
    async run() { guard(); post('run'); return expect('finished'); },
    step() { post('step'); },
    reset() { post('reset'); },
    /** Many runs in one go: resolves to { shots, strategy, results: [{ cregs, count }] }. */
    async shots(count) { guard(); const id = ++seq; post('shots', { id, count }); return new Promise((resolve, reject) => calls.set(id, { resolve, reject })); },
    async call(fn, ...args) { guard(); const id = ++seq; post('call', { id, fn, args }); return new Promise((resolve, reject) => calls.set(id, { resolve, reject })); },
    log(text) { post('log', { text: String(text) }); },
  };
}
const panelDoc = (html) =>
  `<!DOCTYPE html><html lang="en" style="color-scheme: ${colorScheme()}"><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${PANEL_CSP}">` +
  `<style>${PANEL_STYLE}</style><script>(${panelBridge.toString()})();<\/script></head><body>${html}</body></html>`;

let panelSeq = 0, unmounted = false;
/** Stops the forms at once; the panel stays until `mountPanels` says what comes next. */
export function unmountPanels() {
  for (const p of app.panels) p.iframe.remove();
  app.panels = [];
  unmounted = true;
}
// Open forms change theme with the IDE.
onTheme(() => { for (const p of [...app.panels, ...guests]) post(p, 'theme', { scheme: colorScheme() }); });

// ── Guests: a copy of a form shown elsewhere ─────────────────────────────
// The remote devices dialog shows the program's form so that it can be filled
// in before sending, and gives it the device's results (js/remote_form.js).
// A guest is the same isolated iframe, with the same bridge; only who answers
// its messages changes: `onMessage(m)` gets each one, already checked.
const guests = [];
/** A change of theme while the form was loading would be lost: it is told again. */
const keepsTheme = (iframe) => iframe.addEventListener('load', () => post({ iframe }, 'theme', { scheme: colorScheme() }));
export function mountGuest(host, panel, onMessage) {
  const iframe = document.createElement('iframe');
  iframe.setAttribute('sandbox', 'allow-scripts');
  iframe.setAttribute('referrerpolicy', 'no-referrer');
  iframe.title = `Program form: ${panel.name}`;
  iframe.srcdoc = panelDoc(panel.html);
  keepsTheme(iframe);
  host.append(iframe);
  const guest = { name: panel.name, html: panel.html, iframe, key: `g${++panelSeq}`, onMessage };
  guests.push(guest);
  return guest;
}
export function dropGuest(guest) {
  guest.iframe.remove();
  guests.splice(guests.indexOf(guest), 1);
}
/** A form by the key its `call`s carry: in the program panel or a guest. */
export const findPanel = (key) => app.panels.find((p) => p.key === key) || guests.find((g) => g.key === key);

export function mountPanels(list) {
  // If the program declares the same panels, they are kept (with their state).
  const same = !unmounted && list.length === app.panels.length && list.every((u, i) => u.name === app.panels[i].name && u.html === app.panels[i].html);
  if (same) return;
  unmountPanels();
  unmounted = false;
  app.panels = list.map((u) => {
    const iframe = document.createElement('iframe');
    iframe.setAttribute('sandbox', 'allow-scripts');
    iframe.setAttribute('referrerpolicy', 'no-referrer');
    iframe.title = `Program panel: ${u.name}`;
    iframe.srcdoc = panelDoc(u.html);
    keepsTheme(iframe);
    const panel = { name: u.name, html: u.html, iframe, key: `p${++panelSeq}` };
    // A Stop from before the form could listen gets no answer, and there was nothing to stop.
    iframe.addEventListener('load', () => {
      panel.stopping = false;
      if (app.fields[u.name]) post(panel, 'fields', { fields: app.fields[u.name] });
    });
    $('ui-host').append(iframe);
    return panel;
  });
  const tabs = $('ui-tabs');
  tabs.innerHTML = '';
  if (list.length > 1) {
    app.panels.forEach((p, i) => {
      const b = document.createElement('button');
      b.textContent = p.name;
      b.onclick = () => showPanel(i);
      tabs.append(b);
    });
  }
  showPanel(0);
  Dock.setTitle('ui', list.length === 1 ? `Program panel · ${list[0].name}` : 'Program panel');
  // Without a form the panel does not exist: there is nothing to show.
  Dock.setHidden('ui', list.length === 0);
  if (list.length) Dock.open('ui');
}
function showPanel(index) {
  app.panels.forEach((p, i) => { p.iframe.hidden = i !== index; });
  [...$('ui-tabs').children].forEach((b, i) => b.classList.toggle('active', i === index));
}
export function post(panel, type, data) {
  // The iframe has an opaque origin: no targetOrigin other than '*' is possible.
  panel.iframe.contentWindow?.postMessage({ qr2: 1, type, ...data }, '*');
}
/** Tells the forms to stop. What they had already asked for may still be on its
 *  way: nothing they say counts until they answer that they have stopped. */
export function stopPanels() {
  for (const p of app.panels) { p.stopping = true; post(p, 'stop', {}); }
}
export function toPanels(type, data) { for (const p of app.panels) post(p, type, data); }

export function onPanelMessage(ev) {
  const m = ev.data;
  const guest = guests.find((g) => g.iframe.contentWindow === ev.source);
  if (guest) {
    if (m && m.qr2 === 1 && typeof m.type === 'string') guest.onMessage(m);
    return;
  }
  const panel = app.panels.find((p) => p.iframe.contentWindow === ev.source);
  if (!panel || !m || m.qr2 !== 1 || typeof m.type !== 'string') return;
  if (m.type === 'stopped') { panel.stopping = false; return; }
  if (m.type === 'fields') {
    if (!app.lesson || !m.fields || typeof m.fields !== 'object' || JSON.stringify(m.fields).length > 100000) return;
    app.fields[panel.name] = { ...app.fields[panel.name], ...m.fields };
    return scheduleSave();
  }
  if (panel.stopping && m.type !== 'log' && m.type !== 'failed') return;
  switch (m.type) {
    case 'set_params': {
      if (!m.params || typeof m.params !== 'object') return;
      for (const [name, value] of Object.entries(m.params)) {
        if (/^[A-Za-z_]\w{0,63}$/.test(name) && typeof value === 'number' && Number.isFinite(value)) app.params[name] = value;
      }
      app.dirty = true;
      return;
    }
    case 'stop': return stopAll();
    case 'compile': return send(compileCmd());
    case 'run': return exec({ cmd: 'run', delay_ms: 0 });
    case 'shots':
      if (!Number.isInteger(m.count) || m.count < 1) return post(panel, 'result', { id: m.id, ok: false, error: '`shots` needs a whole number of runs, 1 or more' });
      return exec({ cmd: 'shots', id: [panel.key, m.id], count: m.count });
    case 'step': return exec({ cmd: 'step' });
    case 'reset': return exec({ cmd: 'reset' });
    case 'call':
      if (typeof m.fn !== 'string' || m.fn.length > 64) return post(panel, 'result', { id: m.id, ok: false, error: '`call` needs the name of a function' });
      return send({ cmd: 'call', id: [panel.key, m.id], fn: m.fn, args: Array.isArray(m.args) ? m.args.slice(0, 16) : [] });
    case 'failed': {
      const text = String(m.text).slice(0, 500);
      app.formErrors.push(text);
      return log('err', `form · ${panel.name}`, text);
    }
    case 'log': return log('info', `panel · ${panel.name}`, String(m.text).slice(0, 4000));
  }
}
