// Panel de motor: RAM Guard, telemetría física y ajustes.
import { $, app, fmtBytes, fmtRate } from './state.js';
import { compileCmd, send } from './session.js';

// ─────────────────────────────────────────────────────────────────────────
// Panel de motor: RAM Guard y telemetría física
// ─────────────────────────────────────────────────────────────────────────
export function renderRam(ram) {
  if (!ram) { // el programa no llegó a la etapa de reserva (error de compilación)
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
  // Fusión y tiles sólo aplican a los backends de amplitudes.
  const noFusion = b === 'clifford' || (b === 'mps' && $('eng-camps').checked);
  $('eng-fusion').disabled = $('eng-global').disabled = noFusion;
  $('eng-tile').disabled = b === 'mps' || b === 'clifford' || b === 'metal';
}
export function recompile() { app.dirty = true; syncBackendUi(); send(compileCmd()); }
