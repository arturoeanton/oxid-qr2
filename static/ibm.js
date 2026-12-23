// IBM Quantum: connect, pick a device, send the open program and compare
// what the real machine returns with the ideal simulation.
//
// The API key is typed here once and sent to this computer's own server,
// which stores it in a private file and talks to IBM. It is never kept in
// the browser and never comes back.
import { approximateNote, keepPlace, programTitle as ibmTitle, rewrites, TOO_SPREAD } from './js/remote.js';
import { jobKey, RemoteForm } from './js/remote_form.js';
import { noiseLine, Translation, usable } from './js/translation.js';
const { app, esc } = window.qr2ide;

const ibm = { pick: {}, status: null, devices: [], usage: null, device: null, prep: null, jobs: [], open: null, tab: 'run', timer: null, busy: false, loading: false, loadError: '', practice: false,
  // `sampler`: measured counts; `estimator`: expectation values of observables.
  kind: localStorage.getItem('qr2.ibm.kind') === 'estimator' ? 'estimator' : 'sampler',
  // Translate with `rzz(θ)` and `rx(θ)` where the device offers them (on unless turned off).
  fractional: localStorage.getItem('qr2.ibm.fractional') !== 'off' };
const estimating = () => ibm.kind === 'estimator';
/** One number of a sweep: `1.5`, `pi`, `π/2`, `2*pi`, `-pi/4`. */
function sweepNumber(text) {
  const m = /^([+-])?\s*((?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?)?\s*\*?\s*(pi|π)?\s*(?:\/\s*(\d+\.?\d*))?$/i.exec(text.trim());
  if (!m || (!m[2] && !m[3])) return NaN;
  return (m[1] === '-' ? -1 : 1) * (m[2] ? parseFloat(m[2]) : 1) * (m[3] ? Math.PI : 1) / (m[4] ? parseFloat(m[4]) : 1);
}
/** `0, 0.5, 1` or `start:stop:count`; an error in words if it cannot be read. */
function sweepValues(text) {
  const parts = text.split(':');
  if (parts.length === 3) {
    const [a, b] = [sweepNumber(parts[0]), sweepNumber(parts[1])], n = Number(parts[2]);
    if (!Number.isFinite(a) || !Number.isFinite(b) || !Number.isInteger(n) || n < 2) return { error: 'Write start:stop:count, for example 0:pi:8.' };
    return { values: Array.from({ length: n }, (_, k) => a + (b - a) * k / (n - 1)) };
  }
  const values = text.split(/[,;\s]+/).filter(Boolean).map(sweepNumber);
  if (values.some((v) => !Number.isFinite(v))) return { error: 'Values are numbers separated by commas, or start:stop:count (0:pi:8).' };
  return { values };
}
const sweepKey = () => 'qr2.ibm.sweep.' + ibmTitle();
const short = (v) => (Number.isInteger(v) ? String(v) : Math.abs(v) < 1e-12 ? '0' : Number(v.toPrecision(4)).toString());
/** The observables last written for this program. */
const obsKey = () => 'qr2.ibm.obs.' + ibmTitle();
/** Practice copies (`fake_kingston`…) are simulated here; they never reach IBM. */
const isPractice = (name) => /^fake_/.test(name || '');
const chosen = () => ibm.devices.find((d) => d.name === ibm.device);
const day = (iso) => (iso ? new Date(iso).toLocaleDateString('en-GB', { day: 'numeric', month: 'short', year: 'numeric' }) : 'a recent day');

async function ibmCall(path, body, method) {
  const opts = body === undefined ? { method: method || 'GET' } : { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) };
  const r = await fetch('/api/ibm/' + path, opts);
  if (!r.ok) throw new Error(`The local server answered ${r.status}.`);
  const out = await r.json();
  if (!out.ok) throw new Error(out.error);
  return out.value;
}
const ibmEl = (id) => document.getElementById(id);
// The program's form, filled in here; the device's results go back to it.
const form = new RemoteForm({
  box: ibmEl('ibm-form'), provider: 'ibm', device: () => ibm.device,
  // A form asks as soon as it is on screen: the list of devices may still be on its way.
  prepare: async () => { if (!ibm.device) await ibm.opening; await prepareIbm(); return ibm.prep; },
  setShots: (n) => { ibmEl('ibm-shots').value = Math.min(100000, Math.max(n, +ibmEl('ibm-shots').value || 0)); },
  outcomes: (id) => ibmCall(`jobs/${encodeURIComponent(id)}/outcomes`),
  changed: () => { if (ibm.tab === 'run' && !ibmEl('ibm').hidden) renderRun(); },
});
/** 754 → "12 min 34 s". */
const clock = (s) => { s = Math.round(s); return s < 60 ? `${s} s` : `${Math.floor(s / 60)} min${s % 60 ? ` ${s % 60} s` : ''}`; };
const pct = (x, digits = 2) => (x == null ? '–' : (100 * x).toFixed(digits) + '\u00a0%');
function ago(iso) {
  const s = Math.max(0, (Date.now() - new Date(iso).getTime()) / 1000);
  if (s < 90) return 'just now';
  if (s < 3600) return `${Math.round(s / 60)} min ago`;
  if (s < 86400) return `${Math.round(s / 3600)} h ago`;
  return new Date(iso).toLocaleDateString();
}
function ibmError(text) {
  const box = ibmEl('ibm-error');
  box.hidden = !text;
  box.textContent = text || '';
}

// ── Opening and closing ────────────────────────────────────────────────
function openIbm(tab, device) { return (ibm.opening = showIbm(tab, device)); }
async function showIbm(tab, device) {
  if (device) { ibm.device = device; ibm.practice ||= isPractice(device); }
  ibmEl('ibm').hidden = false;
  ibmError('');
  if (tab) ibm.tab = tab;
  translation.allowed.clear();
  // The translation and the observables belong to the program that is open now.
  ibm.prep = null;
  ibmEl('ibm-observables').value = localStorage.getItem(obsKey()) || '';
  // The list has not been requested yet: that is "loading", not "no devices".
  ibm.loading = !ibm.devices.length; ibm.loadError = '';
  renderIbm();
  try {
    ibm.status = await ibmCall('status');
    renderIbm();
    if (ibm.status.connected || ibm.practice) await loadIbm();
  } catch (e) { ibm.loading = false; ibm.loadError = e.message; renderIbm(); }
}
function closeIbm() {
  ibmEl('ibm').hidden = true;
  clearTimeout(ibm.timer);
}
async function loadIbm() {
  ibm.loading = !ibm.devices.length; ibm.loadError = '';
  renderIbm();
  let data;
  try {
    ibm.jobs = await ibmCall('jobs');
    renderIbm();
    data = await ibmCall('devices');
  } catch (e) {
    // Without a device list there is nothing to choose: explain it and offer to retry.
    ibm.loading = false; ibm.loadError = e.message;
    renderIbm();
    return;
  }
  ibm.loading = false;
  ibm.devices = data.devices;
  ibm.usage = data.usage;
  if (!ibm.devices.some((d) => d.name === ibm.device)) {
    // A real device first, the shortest queue; a practice copy only without one.
    const online = ibm.devices.filter((d) => d.online).sort((a, b) => !!a.practice - !!b.practice || a.queue - b.queue);
    ibm.device = (online[0] || ibm.devices[0] || {}).name || null;
  }
  renderIbm();
  prepareIbm();
  pollIbm();
}

// ── Rendering ──────────────────────────────────────────────────────────
const renderIbm = () => keepPlace(drawIbm), renderRun = () => keepPlace(drawRun), renderJobs = () => keepPlace(drawJobs);
function drawIbm() {
  const s = ibm.status || {};
  // Until the server answers we do not know whether there is an account: neither form nor devices.
  ibmEl('ibm-checking').hidden = !!ibm.status;
  ibmEl('ibm-dot').dataset.on = s.connected ? '1' : '';
  document.getElementById('btn-ibm').dataset.on = s.connected ? '1' : '';
  const practicing = !s.connected && ibm.practice;
  ibmEl('ibm-account').textContent = s.connected ? `Connected · key ••••${s.key_hint} · instance …${s.instance}` : practicing ? 'Not connected · practice devices' : ibm.status ? 'Not connected' : '';
  ibmEl('ibm-disconnect').hidden = !s.connected;
  ibmEl('ibm-signin').hidden = !ibm.status || !!s.connected || practicing;
  ibmEl('ibm-main').hidden = !s.connected && !practicing;
  ibmEl('ibm-practice-note').hidden = !practicing;
  if (!s.connected && !practicing) {
    ibmEl('ibm-where').textContent = s.stored_in || '';
    return;
  }
  ibmEl('ibm-tabs').querySelectorAll('button').forEach((b) => b.classList.toggle('active', b.dataset.ibmTab === ibm.tab));
  const pending = ibm.jobs.filter((j) => !j.final).length;
  ibmEl('ibm-tab-jobs').textContent = ibm.jobs.length ? `Jobs · ${ibm.jobs.length}${pending ? ` (${pending} running)` : ''}` : 'Jobs';
  ibmEl('ibm-run').hidden = ibm.tab !== 'run';
  ibmEl('ibm-jobs').hidden = ibm.tab !== 'jobs';
  if (ibm.tab === 'run') renderRun(); else renderJobs();
}

function drawRun() {
  ibmEl('ibm-devices').innerHTML = ibm.devices.length ? ibm.devices.map((d) => `
    <button class="ibm-device${d.name === ibm.device ? ' selected' : ''}${d.practice ? ' practice' : ''}" data-device="${esc(d.name)}" ${d.online ? '' : 'disabled'}>
      <span class="ibm-device-name">${esc(d.name)}</span>
      <span class="ibm-device-meta">${d.qubits} qubits · ${esc(d.processor)}${d.practice ? ` · copy of ${esc(d.based_on)}` : ''}</span>
      <span class="ibm-device-state">${d.practice ? `<i></i>practice · calibration of ${esc(day(d.taken))}` : `<i data-on="${d.online ? '1' : ''}"></i>${d.online ? (d.queue ? `${d.queue} jobs waiting` : 'no queue') : esc(d.reason || d.status || 'offline')}`}</span>
      <span class="ibm-device-meta">two-qubit error ${pct(d.two_qubit_error)} · readout ${pct(d.readout_error)}</span>
    </button>`).join('')
    : ibm.loadError ? `<div class="ibm-empty"><b>Could not load the devices</b><span>${esc(ibm.loadError)}</span><button id="ibm-retry">Try again</button></div>`
    : ibm.loading ? '<span class="sr-only">Looking for devices…</span>' + '<div class="ibm-device ibm-skeleton" aria-hidden="true"><i></i><i></i><i></i><i></i></div>'.repeat(2)
    : '<div class="ibm-empty"><b>No devices in this instance</b><span>The instance is connected but offers no quantum computers right now. Check its plan in IBM Quantum Platform, or connect a different instance.</span></div>';
  ibmEl('ibm-devices').setAttribute('aria-busy', String(ibm.loading));
  if (ibmEl('ibm-retry')) ibmEl('ibm-retry').onclick = () => loadIbm();
  ibmEl('ibm-devices').querySelectorAll('[data-device]').forEach((b) => (b.onclick = () => { ibm.device = b.dataset.device; renderRun(); prepareIbm(); }));

  ibmEl('ibm-program').textContent = ibmTitle();
  const p = ibm.prep, box = ibmEl('ibm-prep'), practice = isPractice(ibm.device);
  ibmEl('ibm-kind').querySelectorAll('button').forEach((b) => b.classList.toggle('active', b.dataset.kind === ibm.kind));
  ibmEl('ibm-observables-box').hidden = !estimating();
  const obs = ibmEl('ibm-observables');
  // A first guess for a program never sent this way: Z on every qubit.
  if (estimating() && !obs.value.trim() && usable(p)) obs.value = localStorage.getItem(obsKey()) || 'Z'.repeat(p.qubits);
  if (!ibm.device) box.innerHTML = ibm.loading ? '<span class="ibm-muted">Waiting for the list of devices…</span>' : '<span class="ibm-muted">Pick a device to see how the program translates to it.</span>';
  else if (!usable(p)) box.innerHTML = translation.notice(p);
  else {
    box.innerHTML = `<b>${p.qubits}</b> qubit${p.qubits === 1 ? '' : 's'} on physical qubit${p.physical.length === 1 ? '' : 's'} ${p.physical.join(', ')}` +
      ` · <b>${p.two_qubit_gates}</b> two-qubit gate${p.two_qubit_gates === 1 ? '' : 's'}${p.fractional_gates ? ` (${p.fractional_gates} of them <code>rzz</code>)` : ''} in <b>${p.two_qubit_depth}</b> layer${p.two_qubit_depth === 1 ? '' : 's'}` +
      (p.swaps ? ` · ${p.swaps} swap${p.swaps === 1 ? '' : 's'} added to bring distant qubits together` : '') +
      (p.conditionals ? ` · decides while it runs: ${p.conditionals} <code>if</code> block${p.conditionals === 1 ? '' : 's'} on measured bits (a dynamic circuit; twirling and dynamical decoupling do not apply)` : '') +
      qualityLine(p.quality, practice) +
      noiseLine(p) +
      rewrites(p) +
      (p.fractional_offered ? `<label class="ibm-fractional" title="The device can run rzz(θ) and rx(θ) directly. A controlled rotation then takes one rzz instead of two cz, and a one-qubit rotation one pulse instead of two. Not used in circuits that decide while they run, nor with zero-noise extrapolation."><input type="checkbox" id="ibm-fractional"${ibm.fractional ? ' checked' : ''}><span>Fractional gates <code>rzz(θ)</code> and <code>rx(θ)</code>${ibm.fractional && !p.fractional_gates ? ' <span class="ibm-muted">(this program gains nothing from them)</span>' : ''}</span></label>` : '') +
      `<details><summary>${practice ? 'Native circuit for this device' : 'Native circuit sent to the device'}</summary><pre>${esc(p.qasm)}</pre></details>` +
      (ibm.busy ? translation.working(false) : '');
  }
  renderSweepChoice(p);
  // Expectation values and sweeps give no counts for a form to read.
  form.sync(estimating() ? null : p);
  if (estimating()) ibmEl('ibm-form').hidden = true;
  if (ibmEl('ibm-fractional')) ibmEl('ibm-fractional').onchange = (ev) => {
    ibm.fractional = ev.target.checked;
    localStorage.setItem('qr2.ibm.fractional', ibm.fractional ? 'on' : 'off');
    prepareIbm();
  };
  // What the device would leave out for this circuit, said before sending.
  ibmEl('ibm-twirl').parentElement.title = p?.mid_measurements
    ? 'This program measures in the middle: only its gates are twirled, not those readouts.'
    : 'Runs many randomized versions of the circuit that are equivalent to it, so that the device\'s systematic errors average out into random noise.';
  const ready = usable(p) && ibm.device && !ibm.busy;
  // A practice copy is only simulated: no sending, no time limit, and of the
  // mitigation only what the local model can show (the corrections of expectation values).
  for (const id of ['ibm-send', 'ibm-limit-label']) ibmEl(id).hidden = practice;
  ibmEl('ibm-mitigation').hidden = practice && !estimating();
  for (const id of ['ibm-twirl', 'ibm-dd']) ibmEl(id).parentElement.hidden = practice;
  ibmEl('ibm-mitigation').querySelectorAll('.ibm-est-only').forEach((l) => (l.hidden = !estimating()));
  ibmEl('ibm-local').classList.toggle('primary', practice);
  ibmEl('ibm-send').disabled = !ready;
  ibmEl('ibm-send').textContent = ibm.busy === 'send' ? 'Sending…' : ibm.busy ? 'Simulating…' : ibm.device ? `Run on ${ibm.device}` : 'Run';
  // While something is computed here, this button stops it.
  const local = ibmEl('ibm-local');
  local.disabled = ibm.busy ? ibm.stopping : !ready;
  local.textContent = !ibm.busy ? (practice ? `Simulate on ${ibm.device}` : 'Simulate here first') : ibm.stopping ? 'Stopping…' : '■ Stop';
  local.title = !ibm.busy ? (practice ? `Run the native circuit on this computer with the calibration of ${chosen()?.based_on || 'the real device'}. Uses no IBM time.` : 'Run the same native circuit on this computer, with the error rates the device publishes. Uses no IBM time.')
    : ibm.busy === 'local' ? 'Stop the simulation' : 'Stop before the job is sent to IBM: first its local prediction is computed here';
  const u = ibm.usage;
  if (practice) {
    ibmEl('ibm-usage').textContent = `Practice copy of ${chosen()?.based_on || 'a real device'}, with its connections and its calibration of ${day(chosen()?.taken)}. It uses no IBM time.`;
    return;
  }
  const left = u && u.limit_seconds ? Math.max(0, u.limit_seconds - (u.used_seconds || 0)) : null;
  ibmEl('ibm-usage').textContent = !u ? '' : u.limit_reached || left === 0
    ? 'This instance has used all its compute time for this period.'
    : left == null ? `Runs use your instance's compute time: ${clock(u.used_seconds || 0)} used this period.`
    : `Runs use your instance's compute time: ${clock(left)} left of ${clock(u.limit_seconds)} this period. Each job stops at its time limit.`;
}

/** The sweep row: only for programs with a `param`. */
function renderSweepChoice(p) {
  const row = ibmEl('ibm-sweep'), params = usable(p) ? p.params || [] : [];
  row.hidden = !params.length;
  if (!params.length) return;
  const saved = JSON.parse(localStorage.getItem(sweepKey()) || 'null') || {};
  const select = ibmEl('ibm-sweep-param');
  const names = sweepKey() + params.map((q) => q.name).join();
  if (ibm.sweepOf !== names) {   // another program, or other parameters
    ibm.sweepOf = names;
    select.innerHTML = params.map((q) => `<option value="${esc(q.name)}">${esc(q.name)}</option>`).join('');
    if (params.some((q) => q.name === saved.name)) select.value = saved.name;
    ibmEl('ibm-sweep-on').checked = !!saved.on;
    ibmEl('ibm-sweep-values').value = saved.values || '';
  }
  const on = ibmEl('ibm-sweep-on').checked;
  select.disabled = ibmEl('ibm-sweep-values').disabled = !on;
  const parsed = sweepValues(ibmEl('ibm-sweep-values').value || '');
  const note = ibmEl('ibm-sweep-note');
  note.classList.toggle('ibm-warn', on && !!parsed.error);
  note.textContent = !on ? `now ${select.value} = ${short(params.find((q) => q.name === select.value)?.value ?? 0)}`
    : !ibmEl('ibm-sweep-values').value.trim() ? 'Write the values, for example 0:pi:8.'
    : parsed.error ? parsed.error
    : parsed.values.length > 25 ? 'At most 25 values.'
    : `${parsed.values.length} values in one job: ${parsed.values.slice(0, 6).map(short).join(', ')}${parsed.values.length > 6 ? ', …' : ''}`;
}
/** What to send for the sweep, or null; throws the reason it cannot be read. */
function sweepAsked() {
  if (ibmEl('ibm-sweep').hidden || !ibmEl('ibm-sweep-on').checked) return null;
  const parsed = sweepValues(ibmEl('ibm-sweep-values').value || '');
  if (parsed.error) throw new Error(`Sweep: ${parsed.error}`);
  return { name: ibmEl('ibm-sweep-param').value, values: parsed.values };
}

/** One sentence on how good the chosen qubits are, from the device's last calibration. */
function qualityLine(q, practice) {
  if (!q || q.readout_error == null) return '';
  const pair = q.cz_error != null ? `two-qubit error ${pct(q.cz_error)} (chip median ${pct(q.device_cz_error)}), ` : '';
  const source = practice ? `the calibration this copy keeps (${day(q.calibrated)})` : `the latest calibration${q.calibrated ? ` (${ago(q.calibrated)})` : ''}`;
  return `<div class="ibm-muted ibm-quality">Qubits picked from ${source}: ${pair}readout error ${pct(q.readout_error)} (chip median ${pct(q.device_readout_error)}).</div>`;
}

const translation = new Translation({ call: ibmCall, box: ibmEl('ibm-prep'), again: () => prepareIbm(), open: () => !ibmEl('ibm').hidden && ibmEl('ibm').dataset.provider === 'ibm' });
function prepareIbm() { return (ibm.preparing = translateIbm()); }
async function translateIbm() {
  if (!ibm.device || ibmEl('ibm').hidden) return;
  ibm.prep = null;
  if (ibm.tab === 'run') renderRun();
  const turn = ibm.turn = (ibm.turn || 0) + 1;
  const prep = await translation.prepare({ source: app.docs[0].text, params: app.params, backend: ibm.device, estimator: estimating(), fractional: ibm.fractional });
  if (turn !== ibm.turn) return ibm.preparing;   // something changed meanwhile: the later answer counts
  ibm.prep = prep;
  if (ibm.tab === 'run') renderRun();
}

function chip(job) {
  if (job.local) return '<span class="ibm-chip" data-kind="local">Simulated here</span>';
  const kind = job.status === 'Completed' ? 'ok' : job.status === 'Failed' ? 'err' : job.final ? 'off' : 'run';
  return `<span class="ibm-chip" data-kind="${kind}">${esc(job.status)}</span>`;
}

/** The instance's jobs at IBM, to bring in those made elsewhere (Qiskit, scripts, another computer). */
async function loadRemote(offset = 0) {
  const box = ibmEl('ibm-remote');
  box.hidden = false;
  box.innerHTML = '<p class="ibm-muted">Asking IBM for the jobs of this instance…</p>';
  try {
    ibm.remote = await ibmCall('remote/' + offset);
    renderRemote();
  } catch (e) {
    box.innerHTML = `<p class="ibm-warn">${esc(e.message)}</p>`;
  }
}

function renderRemote() {
  const r = ibm.remote, box = ibmEl('ibm-remote');
  if (!r) return;
  const rows = r.jobs.map((j) => `<tr>
      <td><code>${esc(j.id)}</code></td><td>${esc(j.backend)}</td><td>${esc(j.program)}</td>
      <td>${esc(j.status)}${j.used_seconds != null ? ` <span class="ibm-muted">· ${clock(j.used_seconds)}</span>` : ''}</td><td class="ibm-muted">${ago(j.created)}</td>
      <td>${j.known ? '<span class="ibm-muted">in the list</span>' : j.importable ? `<button class="ibm-link" data-import="${esc(j.id)}">Bring in</button>` : '<span class="ibm-muted" title="Only Sampler and Estimator jobs can be read here.">not readable</span>'}</td>
    </tr>`).join('');
  const last = r.offset + r.jobs.length;
  box.innerHTML = `<div class="ibm-remote-head"><b>Jobs at IBM</b><span class="ibm-muted">${r.count ? `${r.offset + 1}–${last} of ${r.count}, newest first.` : 'This instance has no jobs.'} Jobs made with Qiskit or on another computer can be brought into this list; it uses no device time.</span><button class="ibm-link" id="ibm-remote-close">Close</button></div>` +
    (r.jobs.length ? `<table class="ibm-values ibm-remote-table"><thead><tr><th>Job</th><th>Device</th><th>Primitive</th><th>Status</th><th>Made</th><th></th></tr></thead><tbody>${rows}</tbody></table>` : '') +
    `<div class="ibm-remote-pages">${r.offset > 0 ? '<button class="ibm-link" data-page="-1">Newer</button>' : ''}${last < r.count ? '<button class="ibm-link" data-page="1">Older</button>' : ''}</div>`;
  ibmEl('ibm-remote-close').onclick = () => { box.hidden = true; ibm.remote = null; };
  box.querySelectorAll('[data-page]').forEach((b) => (b.onclick = () => loadRemote(Math.max(0, r.offset + +b.dataset.page * r.limit))));
  box.querySelectorAll('[data-import]').forEach((b) => (b.onclick = async () => {
    b.disabled = true;
    b.textContent = 'Bringing in…';
    try {
      const job = await ibmCall(`jobs/${encodeURIComponent(b.dataset.import)}/import`, {});
      ibm.jobs = [job, ...ibm.jobs.filter((x) => x.id !== job.id)];
      ibm.open = job.id;
      r.jobs.find((x) => x.id === job.id).known = true;
      renderRemote();
      renderJobs();
    } catch (e) {
      b.disabled = false;
      b.textContent = 'Bring in';
      ibmError(e.message);
    }
  }));
}

function drawJobs() {
  const list = ibmEl('ibm-joblist');
  ibmEl('ibm-remote-open').hidden = !ibm.status?.connected;
  if (!ibm.jobs.length) {
    list.innerHTML = '<div class="ibm-empty"><b>No jobs yet</b><span>Runs on a device and local simulations are kept here with their results. Pick a device in <b>Run</b> and send the open program, or try <b>Simulate here first</b>: it uses no IBM time.</span></div>';
    return;
  }
  list.innerHTML = ibm.jobs.map((j) => `
    <div class="ibm-job${j.id === ibm.open ? ' open' : ''}">
      <button class="ibm-job-head" data-job="${esc(j.id)}">
        ${chip(j)}<span class="ibm-job-title">${esc(j.title)}</span>
        <span class="ibm-muted">${esc(j.backend)} · ${j.sweep ? (j.imported ? `${j.sweep.points.length} circuits · ` : `${esc(j.sweep.name)} at ${j.sweep.points.length} values · `) : ''}${j.estimator ? `expectation values · ${j.estimator.rows.length} observable${j.estimator.rows.length === 1 ? '' : 's'} · ` : ''}${j.shots.toLocaleString()} shots · ${ago(j.created)}</span>
      </button>
      ${j.id === ibm.open ? jobDetail(j) : ''}
    </div>`).join('');
  list.querySelectorAll('[data-job]').forEach((b) => (b.onclick = () => { ibm.open = ibm.open === b.dataset.job ? null : b.dataset.job; renderJobs(); }));
  list.querySelectorAll('[data-cancel]').forEach((b) => (b.onclick = () => jobAction(b.dataset.cancel, 'cancel')));
  list.querySelectorAll('[data-forget]').forEach((b) => (b.onclick = () => jobAction(b.dataset.forget, 'forget')));
  // Which outcome (counts) or observable (by its number) a sweep's chart follows.
  list.querySelectorAll('[data-pick]').forEach((s) => (s.onchange = () => {
    ibm.pick[s.dataset.pick] = ibm.jobs.find((x) => x.id === s.dataset.pick)?.estimator ? +s.value : s.value;
    renderJobs();
  }));
}

function jobDetail(j) {
  let body;
  if (j.status === 'Failed') body = `<p class="ibm-warn">${esc(j.error || 'The device reported a failure.')}</p>`;
  else if (!j.final) body = `<p class="ibm-muted">${{ Running: 'The device is running your circuit.', Cancelling: 'IBM was asked to cancel it. If it had finished already, its results will appear here.' }[j.status] || 'Waiting in the queue of the device.'}${j.estimated_seconds != null ? ` IBM estimates ${clock(j.estimated_seconds)} of device time.` : ''} This window checks every few seconds; you can close it and come back later.</p>`;
  else if (j.error) body = `<p class="ibm-warn">${esc(j.error)}</p>`;
  else if (j.sweep) body = sweepDetail(j);
  else if (j.estimator) body = valuesDetail(j);
  else if (!j.has_counts && !j.local) body = '<p class="ibm-muted">This job returned no results.</p>';
  else {
    const top = Math.max(1, ...j.rows.map((r) => Math.max(r.device, r.ideal, r.model)));
    const label = (r) => r.cregs.length > 1 ? r.cregs.map((c) => `${esc(c.name)}=${c.value}`).join(' ') : '';
    const rates = j.model_rates ? `${j.model_calibrated ? 'on the chosen qubits, ' : 'chip medians: '}two-qubit error ${pct(j.model_rates.two_qubit)}, readout ${pct(j.model_rates.readout)}` : '';
    const head = j.too_spread ? `<p class="ibm-fidelity">${TOO_SPREAD}</p>` : j.local
      ? `<p class="ibm-fidelity"><b>${pct(j.model_fidelity, 1)}</b> expected agreement with the ideal result on ${esc(j.backend)}. <span class="ibm-muted">Nothing was sent to IBM: the native circuit ran on this computer with ${isPractice(j.backend) ? 'the calibration this practice copy keeps' : 'the device\'s latest calibration'} (${rates}).</span></p>`
      : (j.fidelity != null ? `<p class="ibm-fidelity"><b>${pct(j.fidelity, 1)}</b> agreement with the ideal simulation.` +
          (j.has_model ? ` <span class="ibm-muted">The local noise model predicted ${pct(j.model_fidelity, 1)}; device and model agree with each other ${pct(j.model_vs_device, 1)}.</span>` : ' <span class="ibm-muted">The difference is the noise of the real machine.</span>') + '</p>' : '');
    const bar = (kind, value) => `<div class="ibm-bar-${kind}" style="width:${(100 * value / top).toFixed(2)}%"></div>`;
    const num = (kind, value) => `<span class="ibm-num-${kind}">${value}</span>`;
    body = head +
      `<div class="ibm-legend">${j.local ? '' : `<span><i class="ibm-bar-device"></i>${esc(j.backend)} (real device)</span>`}` +
      `${j.has_model ? '<span><i class="ibm-bar-model"></i>this computer, with the device\'s noise</span>' : ''}` +
      `${j.has_ideal ? '<span><i class="ibm-bar-ideal"></i>this computer, ideal</span>' : ''}</div>` +
      '<div class="ibm-hist">' + j.rows.map((r) => `
        <div class="ibm-row" title="${label(r)}">
          <code>${r.bits}</code>
          <div class="ibm-bars">${j.local ? '' : bar('device', r.device)}${j.has_model ? bar('model', r.model) : ''}${j.has_ideal ? bar('ideal', r.ideal) : ''}</div>
          <span class="ibm-count">${[j.local ? '' : num('device', r.device), j.has_model ? num('model', r.model) : '', j.has_ideal ? num('ideal', r.ideal) : ''].filter(Boolean).join(' ')}</span>
        </div>`).join('') + '</div>' +
      (j.hidden_rows ? `<p class="ibm-muted">${j.hidden_rows} less frequent results not shown.</p>` : '') +
      mitigationNote(j) + approximateNote(j) +
      (j.has_model ? `<p class="ibm-muted">${j.model_calibrated
        ? 'The local model uses each chosen qubit\'s calibrated gate error, readout error and coherence times (T1, T2). Waiting qubits lose energy and phase, also while others are read. It leaves out crosstalk between neighbours and systematic errors, so the real device usually does a little worse.'
        : 'The local model uses the chip\'s median error rates (per-qubit calibration was not available), so it tends to be optimistic.'}</p>` : '');
  }
  return `<div class="ibm-job-body">${body}
    <p class="ibm-muted ibm-job-foot">${j.qubits} qubits on physical ${j.physical.join(', ')} · ${j.two_qubit_gates} two-qubit gate${j.two_qubit_gates === 1 ? '' : 's'}${j.fractional_gates ? ` (${j.fractional_gates} rzz)` : ''}${j.imported ? '' : ` in ${j.two_qubit_depth} layer${j.two_qubit_depth === 1 ? '' : 's'}`} ${j.local ? '' : `· job ${esc(j.id)}`}${j.local || !j.max_seconds ? '' : ` · limit ${clock(j.max_seconds)}`}${j.used_seconds == null ? '' : ` · ${clock(j.used_seconds)} of device time`}
      ${j.final ? `<button class="ibm-link" data-forget="${esc(j.id)}">Remove from this list</button>` : j.status === 'Cancelling' ? '' : `<button class="ibm-link" data-cancel="${esc(j.id)}">Cancel job</button>`}</p></div>`;
}

/** An Estimator job: each observable's exact value, the local model, and the device's. */
function valuesDetail(j) {
  const e = j.estimator, rows = e.rows;
  const hasDevice = rows.some((r) => r.device != null), hasModel = rows.some((r) => r.model != null), hasCorrected = rows.some((r) => r.corrected != null);
  const v = (x) => (x == null ? '–' : (Math.abs(x) < 5e-4 ? 0 : x).toFixed(3));
  const where = isPractice(j.backend) ? 'the calibration this practice copy keeps' : 'the device\'s latest calibration';
  const head = j.local
    ? `<p class="ibm-muted">Nothing was sent to IBM: the native circuit ran on this computer with ${where}, once per group of observables that can be read together.</p>`
    : hasDevice ? '' : '<p class="ibm-muted">This job returned no values.</p>';
  const table = `<table class="ibm-values"><thead><tr><th>Observable</th><th>Exact</th>${hasModel ? '<th>Model, with noise</th>' : ''}${hasCorrected ? '<th>Model, corrected</th>' : ''}${j.local ? '' : `<th>${esc(j.backend)}</th>`}</tr></thead><tbody>` +
    rows.map((r) => `<tr><td><code>${esc(r.observable)}</code></td><td>${v(r.exact)}</td>${hasModel ? `<td class="model">${v(r.model)}</td>` : ''}${hasCorrected ? `<td class="model">${v(r.corrected)}</td>` : ''}${j.local ? '' : `<td class="device">${v(r.device)}${r.std != null ? ` <span class="ibm-muted">± ${v(r.std)}</span>` : ''}</td>`}</tr>`).join('') + '</tbody></table>';
  return head + table +
    (hasCorrected ? `<p class="ibm-muted">Corrected here with ${esc(e.corrections.join(' and '))}: what the same corrections should do on the device.</p>` : '') +
    mitigationNote(j) +
    (hasModel ? '<p class="ibm-muted">The local model uses each chosen qubit\'s calibrated gate error, readout error and coherence times (T1, T2). Waiting qubits lose energy and phase, also while others are read. It leaves out crosstalk between neighbours and systematic errors, so the real device usually does a little worse.</p>' : '');
}

/** What the device was asked for, or for a job made elsewhere, where it came from. */
function mitigationNote(j) {
  if (j.local) return '';
  if (j.imported) return `<p class="ibm-muted">Made outside oxid-qr2 and brought in from IBM${j.mitigation?.length ? `: ${esc(j.mitigation.join(', '))}` : ''}. ${j.has_ideal || j.sweep?.points.some((p) => p.has_ideal) || j.estimator?.rows.some((r) => r.exact != null) ? 'The ideal result was simulated here from its circuit.' : ''}</p>`;
  return `<p class="ibm-muted">Error mitigation on the device: ${j.mitigation?.length ? esc(j.mitigation.join(', ')) : 'none'}.</p>`;
}

/** A line chart over the swept values. `series`: {cls, ys, dots?, errs?}. */
function lineChart(xs, series) {
  const W = 560, H = 200, L = 40, R = 10, T = 10, B = 26;
  const all = series.flatMap((s) => s.ys.map((y, k) => [y - (s.errs?.[k] || 0), y + (s.errs?.[k] || 0)]).flat()).filter(Number.isFinite);
  let lo = Math.min(0, ...all), hi = Math.max(...all, 1e-9);
  if (lo < 0) { lo = Math.min(lo, -1); hi = Math.max(hi, 1); } else hi = Math.max(hi, 1);
  const x0 = Math.min(...xs), x1 = Math.max(...xs);
  const X = (x) => L + (W - L - R) * (x1 > x0 ? (x - x0) / (x1 - x0) : 0.5), Y = (y) => T + (H - T - B) * (hi - y) / (hi - lo);
  const ticks = [lo, (lo + hi) / 2, hi];
  let out = `<svg class="ibm-chart" viewBox="0 0 ${W} ${H}" role="img" aria-label="Results along the sweep">`;
  out += `<line class="axis" x1="${L}" y1="${Y(lo)}" x2="${W - R}" y2="${Y(lo)}"/><line class="axis" x1="${L}" y1="${T}" x2="${L}" y2="${H - B}"/>`;
  if (lo < 0) out += `<line class="axis" x1="${L}" y1="${Y(0)}" x2="${W - R}" y2="${Y(0)}" stroke-dasharray="2 3"/>`;
  out += ticks.map((t) => `<text x="${L - 4}" y="${Y(t) + 3}" text-anchor="end">${short(t)}</text>`).join('');
  out += [xs[0], xs[xs.length - 1]].map((x) => `<text x="${X(x)}" y="${H - 8}" text-anchor="middle">${short(x)}</text>`).join('');
  for (const s of series) {
    const pts = xs.map((x, k) => [x, s.ys[k]]).filter(([, y]) => Number.isFinite(y));
    if (!pts.length) continue;
    out += `<polyline class="${s.cls}" points="${pts.map(([x, y]) => `${X(x).toFixed(1)},${Y(y).toFixed(1)}`).join(' ')}"/>`;
    if (s.dots) out += pts.map(([x, y], k) => `<circle class="${s.cls}" cx="${X(x).toFixed(1)}" cy="${Y(y).toFixed(1)}" r="3"/>`).join('');
    if (s.errs) out += xs.map((x, k) => Number.isFinite(s.ys[k]) && s.errs[k] ? `<line class="err" x1="${X(x)}" x2="${X(x)}" y1="${Y(s.ys[k] - s.errs[k])}" y2="${Y(s.ys[k] + s.errs[k])}"/>` : '').join('');
  }
  return out + '</svg>';
}

/** A sweep: one curve per series along the values, for the outcome or observable chosen. */
function sweepDetail(j) {
  const sw = j.sweep, points = sw.points, xs = points.map((p) => p.value);
  const pct3 = (x) => (x == null || !Number.isFinite(x) ? '–' : (100 * x).toFixed(1) + '\u00a0%');
  const v = (x) => (x == null || !Number.isFinite(x) ? '–' : (Math.abs(x) < 5e-4 ? 0 : x).toFixed(3));
  let pickHtml, series, table;
  if (j.estimator) {
    const names = points[0].estimator.rows.map((r) => r.observable);
    const k = Math.min(ibm.pick[j.id] ?? 0, names.length - 1);
    const col = (key) => points.map((p) => p.estimator.rows[k][key] ?? NaN);
    pickHtml = `<select data-pick="${esc(j.id)}">${names.map((n, i) => `<option value="${i}"${i === k ? ' selected' : ''}>${esc(n)}</option>`).join('')}</select>`;
    series = [{ cls: 'ideal', ys: col('exact') }, { cls: 'model', ys: col('model') }, { cls: 'corrected', ys: col('corrected') }, { cls: 'device', ys: col('device'), dots: true, errs: col('std') }];
    const hasCorrected = series[2].ys.some(Number.isFinite), hasDevice = series[3].ys.some(Number.isFinite);
    if (!hasCorrected) series.splice(2, 1);
    table = `<table class="ibm-values"><thead><tr><th>${esc(sw.name)}</th><th>Exact</th><th>Model, with noise</th>${hasCorrected ? '<th>Model, corrected</th>' : ''}${j.local ? '' : `<th>${esc(j.backend)}</th>`}</tr></thead><tbody>` +
      points.map((p) => { const r = p.estimator.rows[k]; return `<tr><td>${short(p.value)}</td><td>${v(r.exact)}</td><td class="model">${v(r.model)}</td>${hasCorrected ? `<td class="model">${v(r.corrected)}</td>` : ''}${j.local ? '' : `<td class="device">${hasDevice ? v(r.device) + (r.std != null ? ` <span class="ibm-muted">± ${v(r.std)}</span>` : '') : '–'}</td>`}</tr>`; }).join('') + '</tbody></table>';
  } else {
    // The outcomes worth following: those the ideal result gives most often over the sweep.
    const totals = {};
    for (const p of points) for (const r of p.rows) totals[r.bits] = (totals[r.bits] || 0) + r.ideal + r.model / 4;
    const outcomes = Object.keys(totals).sort((a, b) => totals[b] - totals[a]).slice(0, 8);
    const pick = outcomes.includes(ibm.pick[j.id]) ? ibm.pick[j.id] : outcomes[0];
    const share = (p, key) => { const r = p.rows.find((x) => x.bits === pick); return r ? r[key] / j.shots : 0; };
    const has = (key) => points.some((p) => p[key]);
    pickHtml = `<select data-pick="${esc(j.id)}">${outcomes.map((b) => `<option value="${esc(b)}"${b === pick ? ' selected' : ''}>${esc(b)}</option>`).join('')}</select>`;
    series = [{ cls: 'ideal', ys: points.map((p) => share(p, 'ideal')) }];
    if (has('has_model')) series.push({ cls: 'model', ys: points.map((p) => share(p, 'model')) });
    if (has('has_counts')) series.push({ cls: 'device', ys: points.map((p) => (p.has_counts ? share(p, 'device') : NaN)), dots: true });
    table = `<table class="ibm-values"><thead><tr><th>${esc(sw.name)}</th><th>Ideal</th><th>Model, with noise</th>${j.local ? '' : `<th>${esc(j.backend)}</th><th>Agreement</th>`}</tr></thead><tbody>` +
      points.map((p) => `<tr><td>${short(p.value)}</td><td>${pct3(share(p, 'ideal'))}</td><td class="model">${pct3(share(p, 'model'))}</td>${j.local ? '' : `<td class="device">${p.has_counts ? pct3(share(p, 'device')) : '–'}</td><td>${p.fidelity != null ? pct3(p.fidelity) : '–'}</td>`}</tr>`).join('') + '</tbody></table>';
  }
  const legend = `<div class="ibm-legend"><span><i class="ibm-bar-ideal"></i>${j.estimator ? 'exact' : 'ideal'}</span><span><i class="ibm-line-model"></i>model, with the device's noise</span>${series.some((s) => s.cls === 'corrected') ? '<span><i class="ibm-line-corrected"></i>model, corrected</span>' : ''}${j.local ? '' : `<span><i class="ibm-bar-device"></i>${esc(j.backend)}</span>`}</div>`;
  return `<div class="ibm-sweep-head"><span>${j.estimator ? 'Observable' : 'Probability of'}</span> ${pickHtml} <span>${j.imported ? `in each of the ${points.length} circuits of the job` : `as ${esc(sw.name)} goes from ${short(Math.min(...xs))} to ${short(Math.max(...xs))}, ${points.length} values in one job${j.local ? ', simulated here' : ''}`}</span></div>` +
    legend + lineChart(xs, series) + table +
    mitigationNote(j);
}

async function jobAction(id, action) {
  try {
    const out = await ibmCall(`jobs/${encodeURIComponent(id)}/${action}`, undefined, 'POST');
    if (action === 'forget') ibm.jobs = out; else ibm.jobs = ibm.jobs.map((j) => (j.id === id ? out : j));
    renderIbm();
  } catch (e) { ibmError(e.message); }
}

/** Checks unfinished jobs every few seconds while the window is open. */
function pollIbm() {
  clearTimeout(ibm.timer);
  if (ibmEl('ibm').hidden || !ibm.jobs.some((j) => !j.final)) return;
  ibm.timer = setTimeout(async () => {
    let trouble = '';
    for (const job of ibm.jobs.filter((j) => !j.final)) {
      try {
        const fresh = await ibmCall('jobs/' + encodeURIComponent(job.id));
        ibm.jobs = ibm.jobs.map((j) => (j.id === fresh.id ? fresh : j));
      } catch (e) { trouble = e.message; }
    }
    if (trouble || ibm.trouble) ibmError(trouble);   // and it goes away when IBM answers again
    ibm.trouble = trouble;
    renderIbm();
    form.update(ibm.jobs);
    pollIbm();
  }, 4000);
}

// ── Actions ────────────────────────────────────────────────────────────
ibmEl('btn-ibm').onclick = () => openIbm();
ibmEl('btn-ibm-menu').onclick = () => openIbm('run');
ibmEl('ibm-close').onclick = closeIbm;
ibmEl('ibm').onclick = (ev) => { if (ev.target === ibmEl('ibm')) closeIbm(); };
ibmEl('ibm-tabs').querySelectorAll('button').forEach((b) => (b.onclick = () => { ibm.tab = b.dataset.ibmTab; ibmError(''); renderIbm(); if (ibm.tab === 'run') prepareIbm(); }));

ibmEl('ibm-signin').onsubmit = async (ev) => {
  ev.preventDefault();
  const button = ibmEl('ibm-connect');
  button.disabled = true; button.textContent = 'Checking with IBM…';
  ibmError('');
  try {
    ibm.status = await ibmCall('connect', { api_key: ibmEl('ibm-key').value, crn: ibmEl('ibm-crn').value, region: ibmEl('ibm-region').value });
    ibmEl('ibm-key').value = '';
    // With an account, a real device comes before the practice copy that was open.
    if (isPractice(ibm.device)) { ibm.device = null; ibm.prep = null; }
    renderIbm();
    await loadIbm();
  } catch (e) { ibmError(e.message); }
  button.disabled = false; button.textContent = 'Connect';
};
ibmEl('ibm-practice').onclick = () => { ibm.practice = true; ibm.tab = 'run'; ibmError(''); renderIbm(); loadIbm(); };
ibmEl('ibm-to-signin').onclick = () => { ibm.practice = false; ibmError(''); renderIbm(); };
ibmEl('ibm-disconnect').onclick = async () => {
  if (!confirm('Forget the IBM Quantum API key stored on this computer?\n\nYour job history stays. To make the key unusable everywhere, revoke it in IBM Cloud.')) return;
  try { ibm.status = await ibmCall('disconnect', {}); ibm.devices = []; ibm.device = null; ibm.prep = null; renderIbm(); } catch (e) { ibmError(e.message); }
};
const sendIbm = async (local) => {
  ibm.busy = local ? 'local' : 'send'; ibm.stopping = false; ibm.ticket = translation.follow();
  ibmError(''); renderRun();
  try {
    localStorage.setItem('qr2.ibm.limit', ibmEl('ibm-limit').value);
    const mitigation = { twirling: ibmEl('ibm-twirl').checked, dd: ibmEl('ibm-dd').checked, trex: ibmEl('ibm-trex').checked, zne: ibmEl('ibm-zne').checked };
    localStorage.setItem('qr2.ibm.mitigation', JSON.stringify(mitigation));
    mitigation.fractional = ibm.fractional;
    const observables = estimating() ? ibmEl('ibm-observables').value : '';
    if (estimating()) localStorage.setItem(obsKey(), observables);
    const sweep = sweepAsked(), key = jobKey();
    const job = await ibmCall('jobs', { source: app.docs[0].text, params: app.params, backend: ibm.device, shots: +ibmEl('ibm-shots').value, max_seconds: +ibmEl('ibm-limit').value, mitigation, rounds: translation.rounds, title: ibmTitle(), local, ticket: ibm.ticket, observables, sweep });
    ibm.jobs = [job, ...ibm.jobs];
    ibm.open = job.id;
    // A form waiting for this job keeps the Run tab in view: its answer appears there.
    if (!estimating() && !sweep) form.sent(job, local, key);
    ibm.tab = form.guest && !estimating() && !sweep ? 'run' : 'jobs';
  } catch (e) { ibmError(e.message); }
  ibm.busy = false;
  translation.done(ibm.ticket);
  renderIbm();
  form.update(ibm.jobs);
  pollIbm();
};
/** The answer to the job itself says how it ended; here only a refusal matters. */
async function stopIbm() {
  ibm.stopping = true; renderRun();
  try { await ibmCall('stop', { ticket: ibm.ticket }); } catch (e) { if (ibm.busy) ibmError(e.message); }
}
ibmEl('ibm-send').onclick = () => sendIbm(false);
const saveSweep = () => {
  localStorage.setItem(sweepKey(), JSON.stringify({ on: ibmEl('ibm-sweep-on').checked, name: ibmEl('ibm-sweep-param').value, values: ibmEl('ibm-sweep-values').value }));
  renderSweepChoice(ibm.prep);
};
for (const id of ['ibm-sweep-on', 'ibm-sweep-param']) ibmEl(id).onchange = saveSweep;
ibmEl('ibm-sweep-values').oninput = saveSweep;
ibmEl('ibm-remote-open').onclick = () => loadRemote(0);
ibmEl('ibm-kind').querySelectorAll('button').forEach((b) => (b.onclick = () => {
  if (ibm.kind === b.dataset.kind) return;
  ibm.kind = b.dataset.kind;
  localStorage.setItem('qr2.ibm.kind', ibm.kind);
  ibmError(''); renderRun(); prepareIbm();
}));
ibmEl('ibm-local').onclick = (ev) => {   // a double click is not start and stop
  if (ibm.busy) { if (ev.detail < 2) stopIbm(); } else sendIbm(true);
};
// The time limit is a habit: the last one used comes back.
if (localStorage.getItem('qr2.ibm.limit')) ibmEl('ibm-limit').value = localStorage.getItem('qr2.ibm.limit');
try {
  const m = JSON.parse(localStorage.getItem('qr2.ibm.mitigation') || 'null');
  if (m) {
    ibmEl('ibm-twirl').checked = !!m.twirling; ibmEl('ibm-dd').checked = !!m.dd;
    if ('trex' in m) { ibmEl('ibm-trex').checked = !!m.trex; ibmEl('ibm-zne').checked = !!m.zne; }
  }
} catch { /* a damaged setting: keep the defaults */ }
window.openIbm = openIbm;
window.closeIbm = closeIbm;
// The dot on the toolbar button reflects the stored connection from the start.
ibmCall('status').then((s) => { ibm.status = s; ibmEl('btn-ibm').dataset.on = s.connected ? '1' : ''; }).catch(() => {});
