// Engine panel: RAM Guard, physical telemetry and settings.
import { $, app, fmtBytes, fmtRate } from './state.js';
import { compileCmd, send } from './session.js';

// ─────────────────────────────────────────────────────────────────────────
// Engine panel: RAM Guard and physical telemetry
// ─────────────────────────────────────────────────────────────────────────
export function renderRam(ram) {
  if (!ram) { // the program did not reach the allocation stage (compile error)
    $('eng-meter').dataset.level = 'idle';
    $('eng-meter').firstElementChild.style.width = '0';
    $('eng-ram-info').dataset.level = 'idle';
    $('eng-ram-info').textContent = '—';
    return;
  }
  const ratio = ram.estimate_bytes / ram.guard_bytes;
  const level = ratio > 1 ? 'red' : ratio > 0.5 ? 'yellow' : 'green';
  $('eng-meter').dataset.level = level;
  $('eng-meter').firstElementChild.style.width = `${Math.min(100, Math.max(1.5, ratio * 100))}%`;
  const el = $('eng-ram-info');
  el.dataset.level = level;
  const what = { green: 'fits comfortably', yellow: 'fits, but uses more than half the limit', red: 'does NOT fit: no memory was allocated' }[level];
  el.textContent = `needs ${fmtBytes(ram.estimate_bytes)} of ${fmtBytes(ram.guard_bytes)} (${(ratio * 100).toFixed(ratio < 0.1 ? 2 : 0)}%) · ${what}`;
}
export function renderTelemetry() {
  const f = app.frame, p = app.perf;
  if (!f) return;
  const drift = Math.abs(1 - f.norm);
  $('eng-telemetry').innerHTML =
    `RAM used <b>${p ? fmtBytes(p.memory_bytes) : '–'}</b>\n` +
    `throughput <b>${p?.gates_per_s ? fmtRate(p.gates_per_s) : '–'}</b> gates/s · <b>${p?.gb_per_s ? p.gb_per_s.toFixed(2) : '–'}</b> GB/s\n` +
    `norm drift |1 − ‖ψ‖²| <b>${drift < 5e-8 ? '< 6e-8' : drift.toExponential(2)}</b>\n` +
    `fidelity F <b>${f.fidelity.toFixed(6)}</b>`;
}
export function syncBackendUi() {
  const b = $('sel-backend').value;
  $('eng-mps').hidden = b !== 'mps';
  // Fusion and tiles only apply to the amplitude backends.
  const noFusion = b === 'clifford' || (b === 'mps' && $('eng-camps').checked);
  $('eng-fusion').disabled = $('eng-global').disabled = noFusion;
  $('eng-tile').disabled = b === 'mps' || b === 'clifford' || b === 'metal';
}
const NOISE = ['eng-n1', 'eng-n2', 'eng-nr', 'eng-nd'];   // in percent
/** The part of the engine settings that belongs to a program, not to the machine. */
export const engineChoice = () => ({ backend: $('sel-backend').value, camps: $('eng-camps').checked, noise: NOISE.map((id) => +$(id).value || 0) });
/** Sets it; what is missing goes back to the exact, ideal simulation. */
export const IDEAL = { backend: 'exact', camps: false, noise: [0, 0, 0, 0] };
export function chooseEngine({ backend = 'exact', camps = false, noise = [] } = IDEAL) {
  const usable = [...$('sel-backend').options].some((o) => o.value === backend && !o.disabled);
  $('sel-backend').value = usable ? backend : 'exact';
  $('eng-camps').checked = !!camps;
  NOISE.forEach((id, i) => { $(id).value = +noise[i] || 0; });
  syncBackendUi();
}
export function recompile() { app.dirty = true; syncBackendUi(); send(compileCmd()); }
