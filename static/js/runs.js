// Many runs of the program: the count of what they measured, the button that
// asks for them and the table to take elsewhere.
import { $, app, fmtMs, saveFile } from './state.js';
import { ask, compileNow, send } from './session.js';
import { log, showOutput } from './log.js';
import { setSpecMode } from './chrome.js';
import { setting, saveSetting } from './store.js';
import { describeCounts } from './assistant_context.js';

const label = (n) => (n >= 1e6 ? `${n / 1e6}M` : n >= 1e4 ? `${n / 1e3}k` : String(n));
const HOW = {
  sampled: 'one simulation, drawn from its final state',
  frames: 'one reference run and the differences of the others',
  trajectories: 'runs simulated together until chance tells them apart',
};

let busy = false;
function setBusy(on) {
  busy = on;
  $('btn-many').textContent = `×${label(+$('many-count').value)}${on ? '…' : ''}`;
  $('btn-many').setAttribute('aria-label', on ? 'Stop the runs' : `Run ${(+$('many-count').value).toLocaleString('en')} times and count the measurements`);
  $('btn-many').classList.toggle('active', on);
  $('many-count').disabled = on;
}

/** Runs the program as many times as the selector says; asked again, stops. */
export async function runMany() {
  if (busy) return send({ cmd: 'pause' });
  const count = +$('many-count').value;
  setBusy(true);
  try {
    if (app.dirty || !app.compiled) if (!(await compileNow()).ok) return;   // the error is under the editor
    if (!app.compiled.cregs.some((r) => r.name !== '_reset')) {
      return log('err', 'many runs', 'The program does not measure anything into a classical register. Add, for example: creg c[2]; measure q -> c;');
    }
    const program = app.compiled;
    const value = await ask({ cmd: 'shots', count }, 24 * 3600);   // it can be stopped
    if (app.compiled !== program) return;                          // it was changed meanwhile
    for (const r of value.results) addRuns(r.cregs, r.count);
    setSpecMode('shots');
    showOutput('spectrum', true);
    log('ok', `${count.toLocaleString('en')} runs in ${fmtMs(value.elapsed_ms)}`,
      `${HOW[value.strategy] || value.strategy}${value.noise_events ? ` · ${value.noise_events.toLocaleString('en')} noise errors` : ''}${value.fidelity < 0.9999 ? ` · approximate, fidelity ${value.fidelity.toFixed(4)}: raise max χ in the engine settings` : ''}\n${describeCounts(value.results, value.shots)}`);
  } catch (e) {
    if (e.message === 'stopped') log('info', 'many runs', 'Stopped: nothing was counted.');
    else log('err', 'many runs', e.message);
  } finally {
    setBusy(false);
  }
}

/** What a run measured, with the registers in the order the program declares them. */
export const inOrder = (cregs) => (app.compiled?.cregs || []).filter((r) => r.name !== '_reset' && r.name in cregs).map((r) => [r.name, cregs[r.name]]);

/** Adds `count` runs that measured `cregs` to the ones since the last compilation. */
export function addRuns(cregs, count = 1) {
  const key = JSON.stringify(cregs), row = app.runs.seen.get(key);
  if (row) row.count += count; else app.runs.seen.set(key, { cregs, count });
  app.runs.total += count;
}
export function clearRuns() {
  app.runs = { total: 0, seen: new Map() };
}

/** One row per outcome: a column per register, how many runs and what fraction. */
export function runsAsCsv() {
  const rows = [...app.runs.seen.values()].sort((a, b) => b.count - a.count);
  const names = inOrder(rows[0]?.cregs || {}).map(([name]) => name);
  return [[...names, 'count', 'fraction'].join(','), ...rows.map((r) => [...names.map((n) => r.cregs[n]), r.count, r.count / app.runs.total].join(','))].join('\n') + '\n';
}
/** The amplitudes on the screen: a column per register, the bits, the probability and the phase. */
export function amplitudesAsCsv() {
  const regs = app.compiled.qregs.filter((r) => !r.ancilla), { top, n } = app.frame;
  const value = (r, index) => (index >> BigInt(r.start)) & ((1n << BigInt(r.size)) - 1n);
  return [[...regs.map((r) => r.name), 'bits', 'probability', 'phase_rad'].join(','),
    ...top.map((t) => [...regs.map((r) => value(r, t.index)), t.index.toString(2).padStart(n, '0'), t.prob, t.phase].join(','))].join('\n') + '\n';
}
function downloadCsv() {
  const shots = app.specMode === 'shots';
  if (shots ? !app.runs.total : !app.compiled || !app.frame) return log('info', 'csv', shots ? 'There are no runs to save yet.' : 'There is no state to save: the program does not compile.');
  if (!shots && app.frame.n > 64) return log('info', 'csv', 'Amplitudes are listed up to 64 qubits. Measure into a creg and save the runs instead.');
  saveFile(`${app.docs[0].name.replace(/\.[^.]*$/, '')}.${shots ? 'runs' : 'amplitudes'}.csv`, shots ? runsAsCsv() : amplitudesAsCsv(), 'text/csv');
}

export function initRuns() {
  $('many-count').value = String(setting('many', 1000));
  if (!$('many-count').value) $('many-count').value = '1000';
  $('many-count').onchange = () => { saveSetting('many', +$('many-count').value); setBusy(false); };
  $('btn-many').onclick = (ev) => { if (ev.detail < 2) runMany(); };   // a double click is not run and stop
  $('btn-csv').onclick = downloadCsv;
  clearRuns();
  setBusy(false);
}
