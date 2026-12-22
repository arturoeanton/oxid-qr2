// Estado compartido de la aplicación y utilidades mínimas.

export const $ = (id) => document.getElementById(id);
export const TAU = Math.PI * 2;

// ─────────────────────────────────────────────────────────────────────────
// Estado de la aplicación
// ─────────────────────────────────────────────────────────────────────────
export const app = {
  ws: null,
  examples: [],
  system: null,          // /api/system: RAM, núcleos, GPU
  compiled: null,        // metadatos del último `compiled` ok
  project: null,         // nombre del proyecto propio abierto (null = lección o archivo suelto)
  docs: [],              // pestañas del editor: el .qr2 y el HTML de cada panel `ui` que viene de un archivo
  doc: 0,                // pestaña visible
  dirty: true,           // el fuente, los parámetros o el motor cambiaron desde la última compilación
  pending: null,         // comando a enviar apenas compile
  params: {},            // valores inyectados por el panel (`set_params`)
  frame: null,           // último frame decodificado
  disp: [],              // valores interpolados que realmente se dibujan
  activeLine: 0,
  vars: [],              // variables `int` de ejecución (último valor conocido)
  circ: null,            // diagrama de circuito ya acomodado en columnas
  errorLine: 0,
  lineEls: [],
  specMode: 'state',
  out: 'log',            // pestaña visible del panel Output
  mode: 'learn',         // vista: learn (lo esencial) o lab (todo)
  shots: [],             // valores de los creg al terminar cada corrida
  hover: -1,
  panels: [],            // paneles `ui` montados: {name, html, iframe}
  lastClbits: null,
  perf: null,
};

// ── Formato de números ──
export function fmtBytes(b) {
  if (b < 1024) return `${b} B`;
  if (b < 1 << 20) return `${(b / 1024).toFixed(1)} KB`;
  if (b < 2 ** 30) return `${(b / 2 ** 20).toFixed(1)} MB`;
  return `${(b / 2 ** 30).toFixed(2)} GB`;
}
export function fmtMs(ms) { return ms < 1 ? `${(ms * 1000).toFixed(0)} µs` : ms < 1000 ? `${ms.toFixed(1)} ms` : `${(ms / 1000).toFixed(2)} s`; }
export function fmtRate(v) { return v >= 1e6 ? `${(v / 1e6).toFixed(2)} M` : v >= 1e3 ? `${(v / 1e3).toFixed(1)} k` : v.toFixed(0); }
