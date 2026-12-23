// Shared application state and minimal utilities.

export const $ = (id) => document.getElementById(id);
export const TAU = Math.PI * 2;

// ─────────────────────────────────────────────────────────────────────────
// Application state
// ─────────────────────────────────────────────────────────────────────────
export const app = {
  ws: null,
  examples: [],
  exercises: [],         // /api/exercises: task, hints and starting code
  exercise: null,        // id of the open exercise
  system: null,          // /api/system: RAM, cores, GPU
  compiled: null,        // metadata of the last successful `compiled`
  names: [],             // names of the qubits that are drawn: they outlive an error while typing
  project: null,         // name of the open user project (null = lesson or loose file)
  docs: [],              // editor tabs: the .qr2 and the HTML of every `ui` panel that comes from a file
  doc: 0,                // visible tab
  opened: 0,             // how many programs have been opened: tells whether the one on screen is still the same
  fresh: false,          // a program was just opened and has not been compiled yet
  dirty: true,           // the source, the parameters or the engine changed since the last compilation
  pending: [],           // commands to send as soon as it compiles
  params: {},            // values injected by the panel (`set_params`)
  fields: {},            // what was typed in the forms of the open lesson: panel → { field: value }
  news: null,            // files of the open lesson or exercise that changed since they were edited: name → new text
  frame: null,           // last decoded frame
  disp: [],              // interpolated values that are actually drawn
  activeLine: 0,
  vars: [],              // run-time `int` variables (last known value)
  circ: null,            // circuit diagram already arranged in columns
  errorLine: 0,
  compileError: null,    // {line, col, msg} of the last compilation, if it failed
  lineEls: [],
  specMode: 'state',
  out: 'log',            // visible tab of the Output panel
  mode: 'learn',         // view: learn (the essentials) or lab (everything)
  runs: { total: 0, seen: new Map() },   // what the runs since the last compilation measured: JSON of the cregs → { cregs, count }
  hover: -1,
  panels: [],            // mounted `ui` panels: {name, html, iframe}
  formErrors: [],        // JavaScript errors of the mounted panels since the last compilation by the assistant
  lastClbits: null,
  perf: null,
};

// ── When to draw ──
let awakeUntil = 0, lastDrawing = 0;
/** Something may have changed on the canvases: draw at full rate for a second. */
export function wake() { awakeUntil = performance.now() + 1000; }
/** Whether this animation frame should draw. At rest only the slow glow of the
 *  entangled qubits moves, and drawing at full rate would take the processor and
 *  the GPU away from the simulation, and drain the battery. */
export function timeToDraw(time) {
  if (time - lastDrawing < (time < awakeUntil ? 14 : 66)) return false;
  lastDrawing = time;
  return true;
}
for (const what of ['pointermove', 'pointerdown', 'pointerup', 'keydown', 'wheel', 'scroll', 'resize', 'change', 'visibilitychange']) {
  window.addEventListener(what, wake, { capture: true, passive: true });
}

// ── Shortcuts ──
const MAC = /^(Mac|iP)/.test(navigator.platform);
/** The keys as this computer names them: `Ctrl K` is `⌘ K` on a Mac. */
export const keyNames = (text) => (MAC ? text.replace(/\bCtrl[ +]/g, '⌘ ') : text);
export function nameKeys(root = document) {
  for (const e of root.querySelectorAll('kbd:not(:has(svg))')) e.textContent = keyNames(e.textContent);
  for (const e of root.querySelectorAll('[title*="Ctrl"]')) e.title = keyNames(e.title);
}

// ── Number formatting ──
/** `1 column`, `8 columns`. */
export const count = (n, what) => `${n.toLocaleString('en')} ${what}${n === 1 ? '' : 's'}`;
export function fmtBytes(b) {
  if (b < 1024) return `${b} B`;
  if (b < 1 << 20) return `${(b / 1024).toFixed(1)} KB`;
  if (b < 2 ** 30) return `${(b / 2 ** 20).toFixed(1)} MB`;
  return `${(b / 2 ** 30).toFixed(2)} GB`;
}
export function fmtMs(ms) { return ms < 1 ? `${(ms * 1000).toFixed(0)} µs` : ms < 1000 ? `${ms.toFixed(1)} ms` : `${(ms / 1000).toFixed(2)} s`; }
export function fmtRate(v) { return v >= 1e6 ? `${(v / 1e6).toFixed(2)} M` : v >= 1e3 ? `${(v / 1e3).toFixed(1)} k` : v.toFixed(0); }

/** Hands `text` to the browser as a file to keep. */
export function saveFile(name, text, type = 'text/plain') {
  const link = document.createElement('a');
  link.href = URL.createObjectURL(new Blob([text], { type }));
  link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 1000);
}
