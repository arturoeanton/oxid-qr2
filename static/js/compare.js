// "Compare devices": the open program translated for every device there is, one
// after another, side by side. It only translates: nothing is sent.
//
// The server translates one device per call and knows each by a ticket, so the
// comparison can be cancelled at any moment, and it stops on its own.
import { call as api, pct, programTitle, wait } from './remote.js';
import { about, newTicket, usable } from './translation.js';
const { app, esc } = window.qr2ide;

/** Seconds for the whole comparison, and for each device. */
const ALL = 60, EACH = 20;
/** Two devices closer than this in runs without an error are taken as equal. */
const EQUAL = 0.02;
/** Below this, a device's answer is noise (as in the server's `size.rs`). */
const NOISE = 0.01;

const box = document.getElementById('remote-compare'), dialog = document.getElementById('ibm');
const state = { rows: [], errors: [], running: false, turn: 0, ticket: null, row: null, stopped: '' };
const showing = () => !dialog.hidden && dialog.dataset.provider === 'compare';
const post = (row, what, body) => api(`/api/${row.provider}/${what}`, body);

/** IBM's own estimate for a job without advanced error mitigation: 2 s and 0.35 ms per run. */
const ibmSeconds = (shots) => 2 + 0.00035 * shots;

/** What each provider offers now; only what can be used. */
async function devices() {
  const [ibm, ionq] = await Promise.allSettled([api('/api/ibm/devices'), api('/api/ionq/devices')]);
  state.errors = [['IBM', ibm], ['IonQ', ionq]].filter(([, r]) => r.status === 'rejected').map(([who, r]) => `${who}: ${r.reason.message}`);
  const row = (provider, d, kind, queue) => ({ provider, name: d.name, kind, qubits: d.qubits, queue, sends: d.sends !== false });
  return [
    ...(ibm.value?.devices || []).filter((d) => d.online).map((d) => row('ibm', d, d.practice ? 'practice copy' : 'quantum computer', d.practice ? 'none' : d.queue ? `${d.queue} jobs` : 'none')),
    // `ideal` makes no errors: there is nothing to compare it in.
    ...(ionq.value?.devices || []).filter((d) => d.online && d.name !== 'ideal' && (d.kind !== 'qpu' || d.available)).map((d) => (d.kind === 'qpu' ? row('ionq', d, 'quantum computer', d.queue_seconds ? wait(d.queue_seconds) : 'none') : row('ionq', d, d.kind === 'practice' ? 'practice copy' : 'simulator', 'none'))),
  ];
}

export async function compare() {
  stop();
  const turn = ++state.turn, until = performance.now() + ALL * 1000;
  Object.assign(state, { rows: [], errors: [], running: true, stopped: '' });
  draw();
  const rows = await devices();
  if (turn !== state.turn) return;
  state.rows = rows;
  for (const row of rows) {
    if (!showing()) stop();
    const left = (until - performance.now()) / 1000;
    if (turn !== state.turn) return;
    if (left <= 0) { state.stopped = `There was no time for every device in ${ALL} seconds.`; break; }
    row.busy = true;
    draw();
    const ticket = state.ticket = newTicket();
    state.row = row;
    const limit = setTimeout(() => { row.late = true; halt(row, ticket); }, Math.min(EACH, left) * 1000);
    // Closing the dialog also ends it.
    const look = setInterval(() => { if (!showing()) stop(); }, 300);
    try {
      row.prep = await post(row, 'prepare', { source: app.docs[0].text, params: app.params, backend: row.name, ticket, fractional: localStorage.getItem('qr2.ibm.fractional') !== 'off' });
      const p = row.prep;
      // IonQ's own price: it only answers, no job is made.
      if (row.kind === 'quantum computer' && row.provider === 'ionq' && usable(p)) row.price = await post(row, 'estimate', { backend: row.name, qubits: p.qubits, shots: shots(), one_qubit_gates: p.one_qubit_gates, two_qubit_gates: p.two_qubit_gates, debias: false }).catch((e) => ({ error: e.message }));
    } catch (e) {
      row.prep = { error: row.late ? `Not translated in ${Math.round(Math.min(EACH, left))} seconds.` : e.message };
    }
    clearTimeout(limit);
    clearInterval(look);
    row.busy = false;
    if (turn !== state.turn) return;
    draw();
  }
  state.running = false;
  state.ticket = null;
  draw();
}
const halt = (row, ticket) => post(row, 'stop', { ticket }).catch(() => { /* it had just finished */ });
/** Ends the comparison under way; what is already known stays. */
function stop(why = '') {
  if (!state.running) return;
  state.turn++;
  if (state.ticket) halt(state.row, state.ticket);
  for (const r of state.rows) r.busy = false;
  Object.assign(state, { running: false, ticket: null, stopped: why });
}

/** For ordering: jobs at IBM, and at IonQ hours. */
const waiting = (r) => parseInt(r.queue.replace(/^about /, '')) || 0;
/** The chance of a run without an error; `null` when it is not known. */
const survival = (r) => (r.prep && !r.prep.error ? r.prep.estimate?.survival ?? null : null);
/**
 * The device to use: a quantum computer if there is one whose answer is not
 * noise, and if not, whatever is best. Among equals, the one with fewer
 * two-qubit gates and then the first of the list.
 */
export function best(rows) {
  const known = rows.filter((r) => r.sends && usable(r.prep) && survival(r) >= NOISE);
  const real = known.filter((r) => r.kind === 'quantum computer'), from = real.length ? real : known;
  const top = Math.max(...from.map(survival));
  return from.filter((r) => survival(r) >= top - EQUAL).sort((a, b) => waiting(a) - waiting(b) || a.prep.two_qubit_gates - b.prep.two_qubit_gates)[0] || null;
}

function cells(r) {
  const p = r.prep;
  if (r.busy) return '<td colspan="3"><span class="ibm-muted ibm-working">Translating…</span></td>';
  if (!p) return `<td colspan="3" class="ibm-muted">${state.running ? 'Waiting' : 'Not translated'}</td>`;
  if (p.error) return `<td colspan="3" class="ibm-warn">${esc(p.error)}</td>`;
  const held = !!p.held, chance = survival(r);
  return `<td>${p.qubits} <span class="ibm-muted">of ${r.qubits}</span></td><td>${held ? `about ${about(p.estimate.two_qubit_gates)}` : p.two_qubit_gates.toLocaleString('en-US')}</td>` +
    `<td>${chance == null ? '–' : chance < NOISE ? '<span class="ibm-warn">under 1&nbsp;%: noise</span>' : pct(chance, 0)}${p.estimate?.typical ? ' <span class="ibm-muted">typical rates</span>' : ''}</td>`;
}
const shots = () => +document.getElementById('ibm-shots').value || 1024;
const cost = (r, shots) => (r.provider === 'ionq' && r.kind === 'quantum computer' ? `${r.price?.value != null ? `about ${r.price.value.toFixed(2)} ${r.price.unit === 'usd' ? 'USD' : r.price.unit}` : 'no price for this account'}${r.sends ? '' : '<small>not sent by this version</small>'}`
  : r.kind === 'quantum computer' ? `about ${Math.ceil(ibmSeconds(shots))} s of your time at IBM` : r.kind === 'simulator' ? 'free' : 'free, on this computer');

function draw() {
  const runs = shots(), pick = state.running ? null : best(state.rows);
  const done = state.rows.filter((r) => r.prep).length;
  const why = !pick ? '' : `About ${pct(survival(pick), 0)} of its runs would end without an error, with ${pick.prep.two_qubit_gates.toLocaleString('en-US')} two-qubit gate${pick.prep.two_qubit_gates === 1 ? '' : 's'}.` +
    (pick.kind === 'quantum computer' ? '' : pick.kind === 'simulator' ? ' It is a simulator with the noise of that machine.' : ' It is a copy of a real device, simulated on this computer.');
  box.innerHTML = `
    <h4>Compare devices</h4>
    <p class="ibm-program"><b>${esc(programTitle())}</b></p>
    <p class="ibm-muted">The program is translated for each device, one after another. Nothing is sent.</p>
    ${state.running ? `<div class="tr-working"><span class="ibm-muted ibm-working">${state.rows.length ? `Device ${Math.min(done + 1, state.rows.length)} of ${state.rows.length}…` : 'Asking for the devices…'}</span><button class="ibm-link" data-cmp="cancel">Cancel</button></div>` : ''}
    ${pick ? `<div class="cmp-best"><b>Recommended: ${esc(pick.name)}</b><span>${why}</span></div>`
      : !state.running && done === state.rows.length && done ? '<div class="cmp-best"><b>No device to recommend</b><span>On every one of them the program does not fit or its answer would be noise. Use smaller data, or simulate it here.</span></div>' : ''}
    ${state.rows.length ? `<div class="cmp-scroll"><table class="cmp-table"><thead><tr><th>Device</th><th>Qubits</th><th>Two-qubit gates</th><th>Runs without an error</th><th>Queue</th><th>Cost for ${runs.toLocaleString('en-US')} runs</th><th></th></tr></thead><tbody>
      ${state.rows.map((r, i) => `<tr class="${r === pick ? 'best' : ''}"><th scope="row">${esc(r.name)}<small>${r.provider === 'ibm' ? 'IBM' : 'IonQ'} · ${r.kind}</small></th>${cells(r)}<td>${esc(r.queue)}</td><td>${cost(r, runs)}</td><td>${r.prep?.error ? '' : `<button data-cmp="use" data-row="${i}">Use</button>`}</td></tr>`).join('')}
    </tbody></table></div>
    <p class="ibm-muted">"Runs without an error" counts the two-qubit gates and the readouts with the error rates of each device. A run with an error can still give the right answer, so take it as a way to order the devices, not as the result you will get. IBM's time is IBM's own estimate for a job without advanced error mitigation: 2 s and 0.35 ms per run. The price at IonQ is the one IonQ gives this account.</p>` : ''}
    ${state.errors.map((e) => `<p class="ibm-warn">${esc(e)}</p>`).join('')}
    ${state.stopped ? `<p class="ibm-muted">${esc(state.stopped)}</p>` : ''}
    ${state.running ? '' : '<button data-cmp="again">Compare again</button>'}`;
}
box.addEventListener('click', (ev) => {
  const b = ev.target.closest('[data-cmp]');
  if (!b) return;
  if (b.dataset.cmp === 'cancel') { stop('The comparison was cancelled.'); draw(); }
  else if (b.dataset.cmp === 'again') compare();
  else { const r = state.rows[+b.dataset.row]; stop(); window.openRemote(r.provider, 'run', r.name); }
});
