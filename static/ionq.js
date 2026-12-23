// IonQ: connect, pick one of its simulators (or a practice copy), send the open
// program and compare what comes back with the ideal simulation and with the
// noise model of this computer.
//
// The API key is typed here once and sent to this computer's own server, which
// stores it in a private file and talks to IonQ. It is never kept in the
// browser and never comes back.
import { ask as confirmed } from './js/ask.js';
import { ago, approximateNote, call, histogram, keepPlace, pct, plural, programTitle, rewrites, setupDialog, TOO_SPREAD, wait } from './js/remote.js';
import { compare } from './js/compare.js';
import { jobKey, RemoteForm } from './js/remote_form.js';
import { SweepRow, sweepDetail } from './js/sweep.js';
import { noiseLine, Translation, usable } from './js/translation.js';
const { app, esc } = window.qr2ide;

const ionq = { status: null, devices: [], device: null, prep: null, jobs: [], open: null, tab: 'run', timer: null, busy: false, stopping: false, loading: false, loadError: '', practice: false, pick: {} };
const sweepRow = new SweepRow('ionq');
const el = (id) => document.getElementById('ionq-' + id);
const ask = (path, body, method) => call('/api/ionq/' + path, body, method);
const chosen = () => ionq.devices.find((d) => d.name === ionq.device);
// The program's form, filled in here; the results go back to it.
const form = new RemoteForm({
  box: el('form'), provider: 'ionq', device: () => ionq.device,
  // A form asks as soon as it is on screen: the list of devices may still be on its way.
  prepare: async () => { if (!ionq.device) await ionq.opening; await prepare(); return ionq.prep; },
  setShots: (n) => { el('shots').value = Math.min(100000, Math.max(n, +el('shots').value || 0)); },
  outcomes: (id) => ask(`jobs/${encodeURIComponent(id)}/outcomes`),
  changed: () => { if (ionq.tab === 'run' && visible()) renderRun(); },
});
const translation = new Translation({ call: ask, box: el('prep'), again: () => prepare(), open: () => visible() });
const visible = () => !document.getElementById('ibm').hidden && document.getElementById('ibm').dataset.provider === 'ionq';
function fail(text) {
  el('error').hidden = !text;
  el('error').textContent = text || '';
}
/** The error of each gate, as IonQ states it. */
const ratesText = (r) => `one-qubit gates ${pct(r.one, 3)} · two-qubit gates ${pct(r.two)}${r.readout ? ` · readout ${pct(r.readout)}` : ''}`;

// ── Opening ────────────────────────────────────────────────────────────
function openIonq(tab, device) { return (ionq.opening = showIonq(tab, device)); }
async function showIonq(tab, device) {
  if (device) { ionq.device = device; ionq.practice ||= /^fake_/.test(device); }
  fail('');
  if (tab) ionq.tab = tab;
  ionq.prep = null;   // it may be of another program
  translation.allowed.clear();
  ionq.loading = !ionq.devices.length; ionq.loadError = '';
  render();
  try {
    ionq.status = await ask('status');
    render();
    if (ionq.status.connected || ionq.practice) await load();
  } catch (e) { ionq.loading = false; ionq.loadError = e.message; render(); }
}
async function load() {
  ionq.loading = !ionq.devices.length; ionq.loadError = '';
  render();
  try {
    ionq.jobs = await ask('jobs');
    render();
    ionq.devices = (await ask('devices')).devices;
  } catch (e) {
    ionq.loading = false; ionq.loadError = e.message;
    render();
    return;
  }
  ionq.loading = false;
  if (!chosen()?.online) {
    // A simulator with noise first: it is what this dialog is for.
    // Never a quantum computer by itself: it costs money.
    const online = ionq.devices.filter((d) => d.online && d.kind !== 'qpu');
    ionq.device = (online.find((d) => d.kind === 'simulator' && d.name !== 'ideal') || online[0])?.name || null;
  }
  render();
  prepare();
  poll();
}

// ── Rendering ──────────────────────────────────────────────────────────
const render = () => keepPlace(draw), renderRun = () => keepPlace(drawRun), renderJobs = () => keepPlace(drawJobs);
function draw() {
  const s = ionq.status || {}, practicing = !s.connected && ionq.practice;
  el('checking').hidden = !!ionq.status;
  el('dot').dataset.on = s.connected ? '1' : '';
  document.getElementById('btn-ibm').dataset.ionq = s.connected ? '1' : '';
  el('account').textContent = s.connected ? `Connected · key ••••${s.key_hint}${s.key_name ? ` (${s.key_name})` : ''}` : practicing ? 'Not connected · practice copies' : ionq.status ? 'Not connected' : '';
  el('disconnect').hidden = !s.connected;
  el('signin').hidden = !ionq.status || !!s.connected || practicing;
  el('main').hidden = !s.connected && !practicing;
  el('practice-note').hidden = !practicing;
  el('where').textContent = s.stored_in || '';
  if (el('main').hidden) return;
  for (const b of el('tabs').querySelectorAll('button')) b.classList.toggle('active', b.dataset.ionqTab === ionq.tab);
  const pending = ionq.jobs.filter((j) => !j.final).length;
  el('tab-jobs').textContent = ionq.jobs.length ? `Jobs · ${ionq.jobs.length}${pending ? ` (${pending} running)` : ''}` : 'Jobs';
  el('run').hidden = ionq.tab !== 'run';
  el('jobs').hidden = ionq.tab !== 'jobs';
  if (ionq.tab === 'run') renderRun(); else renderJobs();
}

function card(d) {
  const state = d.kind === 'practice' ? '<i></i>practice · simulated here'
    : d.kind === 'qpu' ? `<i></i>${esc(d.status)}${d.degraded ? ', degraded' : ''}${d.queue_seconds ? ` · queue ${wait(d.queue_seconds)}` : ''}`
    : `<i data-on="${d.online ? '1' : ''}"></i>${d.online ? 'available · free' : esc(d.status)}`;
  const noise = d.rates ? `gate errors ${pct(d.rates.one, 3)}, ${pct(d.rates.two)}` : d.name === 'ideal' ? 'no errors' : 'rates not published';
  return `<button class="ibm-device${d.name === ionq.device ? ' selected' : ''}${d.kind === 'practice' ? ' practice' : ''}" data-device="${esc(d.name)}" ${d.online ? '' : 'disabled'}>
      <span class="ibm-device-name">${esc(d.name)}</span>
      <span class="ibm-device-meta">${d.qubits} qubits${d.about ? ` · ${esc(d.about)}` : ''}</span>
      <span class="ibm-device-state">${state}</span>
      <span class="ibm-device-meta">${noise}</span>
    </button>`;
}

function renderDevices() {
  const box = el('devices');
  const group = (title, kind, note = '') => {
    const cards = ionq.devices.filter((d) => d.kind === kind);
    return cards.length ? `<h4>${title}</h4>${note && `<p class="ibm-muted">${note}</p>`}<div class="ibm-devices">${cards.map(card).join('')}</div>` : '';
  };
  box.innerHTML = ionq.devices.length
    ? group('IonQ\'s simulators', 'simulator', 'Each one imitates the noise of a machine. The two errors are those of one-qubit and two-qubit gates.') + group('Quantum computers', 'qpu', 'They cost money. The price is asked to IonQ for this program, and nothing leaves without your confirmation.') + group('Practice copies', 'practice', ionq.devices.some((d) => d.kind === 'simulator') ? '' : 'The two errors are those of one-qubit and two-qubit gates.')
    : ionq.loadError ? `<div class="ibm-empty"><b>Could not load the devices</b><span>${esc(ionq.loadError)}</span><button id="ionq-retry">Try again</button></div>`
    : '<span class="sr-only">Looking for devices…</span><div class="ibm-devices">' + '<div class="ibm-device ibm-skeleton" aria-hidden="true"><i></i><i></i><i></i><i></i></div>'.repeat(2) + '</div>';
  box.setAttribute('aria-busy', String(ionq.loading));
  if (el('retry')) el('retry').onclick = load;
  for (const b of box.querySelectorAll('[data-device]')) b.onclick = () => { ionq.device = b.dataset.device; renderRun(); prepare(); };
}

/** 168.2 usd → "168.20 USD". */
const money = (p) => `${p.value.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 })} ${p.unit === 'usd' ? 'USD' : plural(p.value, p.unit).replace(/^\S+ /, '')}`;
const DEBIAS_SHOTS = 500;
const debias = () => el('debias').checked && +el('shots').value >= DEBIAS_SHOTS;

/** Asks IonQ for the price of the program on the chosen quantum computer. It only asks. */
async function askPrice() {
  const p = ionq.prep, body = { backend: ionq.device, qubits: p?.qubits, shots: +el('shots').value, one_qubit_gates: p?.one_qubit_gates, two_qubit_gates: p?.two_qubit_gates, debias: debias() };
  const key = JSON.stringify(body);
  if (ionq.priceOf === key) return;
  Object.assign(ionq, { priceOf: key, price: null, asking: false });
  clearTimeout(ionq.priceTimer);
  ionq.priceTimer = setTimeout(async () => {   // the shots may still be being typed
    let price;
    try { price = await ask('estimate', body); } catch (e) { price = { error: e.message }; }
    if (ionq.priceOf !== key) return;
    ionq.price = price;
    renderRun();
  }, 350);
}
/** The price, and before sending, the question. */
function drawPrice(d, p) {
  const box = el('price'), machine = d?.kind === 'qpu';
  el('debias-label').hidden = box.hidden = !machine;
  if (!machine) { ionq.priceOf = null; ionq.asking = false; return; }
  const few = +el('shots').value < DEBIAS_SHOTS;
  el('debias').disabled = few;
  el('debias-label').title = `IonQ runs several versions of the circuit, each on other ions, and averages them, so that part of its errors cancel out. It needs ${DEBIAS_SHOTS} shots or more, and small jobs have a higher minimum price with it.`;
  if (!usable(p)) { box.innerHTML = ''; ionq.priceOf = null; return; }
  askPrice();
  const price = ionq.price;
  if (!price) { box.innerHTML = '<span class="ibm-muted ibm-working">Asking IonQ for the price…</span>'; return; }
  if (price.error) { box.innerHTML = `<span class="ibm-warn">${esc(price.error)}</span>`; return; }
  const times = [price.queue_seconds != null ? `queue ${wait(price.queue_seconds)}` : '', price.seconds != null ? `runs in ${Math.max(1, Math.ceil(price.seconds))} s` : ''].filter(Boolean).join(' · ');
  box.innerHTML = ionq.asking
    ? `<div class="ionq-ask" role="alertdialog" aria-label="Confirm the price"><b>Run on ${esc(d.name)} for about ${money(price)}?</b><p>IonQ charges it to your account. ${(+el('shots').value).toLocaleString('en-US')} shots${debias() ? ', with debiasing' : ''}${times ? `, ${times}` : ''}. You can cancel the job while it waits.</p><button id="ionq-pay" class="primary">Run it for about ${money(price)}</button> <button id="ionq-no">Not now</button></div>`
    : `<b>About ${money(price)}</b> <span class="ibm-muted">IonQ's own estimate for this program and account${times ? ` · ${times}` : ''}</span>${d.sends ? '' : '<p class="ibm-muted">This version prepares the program and shows its price, but does not send it to quantum computers yet. Send it to the simulator of this machine, or simulate it here.</p>'}`;
  if (ionq.asking) {
    el('pay').onclick = () => { ionq.asking = false; send(false, { value: price.value, unit: price.unit }); };
    el('no').onclick = () => { ionq.asking = false; renderRun(); };
  }
}

function drawRun() {
  renderDevices();
  el('program').textContent = programTitle();
  const p = ionq.prep, d = chosen(), practice = d?.kind === 'practice';
  el('prep').innerHTML = !d ? '<span class="ibm-muted">Pick a simulator to see how the program translates to it.</span>'
    : !usable(p) ? translation.notice(p)
    : `<b>${p.qubits}</b> qubit${p.qubits === 1 ? '' : 's'} · <b>${p.two_qubit_gates}</b> <code>${p.two_qubit_name}</code> gate${p.two_qubit_gates === 1 ? '' : 's'} in <b>${p.two_qubit_depth}</b> layer${p.two_qubit_depth === 1 ? '' : 's'} · ${plural(p.one_qubit_gates, 'one-qubit pulse')} · every qubit reaches every other: no swaps` +
      `<div class="ibm-muted ibm-quality">${p.mid_measurements
        ? 'This program measures and goes on, and there are not enough qubits left to measure at the end instead. IonQ\'s native format cannot say that: it goes as OpenQASM 3 in standard gates, and IonQ\'s compiler chooses the native ones. The local model uses this translator\'s own.' + (d.kind === 'simulator' && d.name !== 'ideal' ? '</div><div class="ibm-warn">IonQ\'s noisy simulators fail with programs that measure in the middle (seen in December 2026, also with IonQ\'s own example). Use <code>ideal</code>, or simulate it here with noise.' : '')
        : 'Sent in native gates, which IonQ runs as they are: what is simulated here and there is the same circuit.'}</div>` +
      noiseLine(p) +
      rewrites(p) +
      `<details><summary>${practice ? 'Circuit for this copy' : 'Circuit sent to IonQ'}</summary><pre>${esc(p.circuit)}</pre></details>` +
      (ionq.busy ? translation.working(false) : '');
  const ready = d && usable(p) && !ionq.busy;
  const send = el('send'), local = el('local');
  send.hidden = practice;
  const machine = d?.kind === 'qpu';
  drawPrice(d, p);
  send.disabled = !ready || (machine && (!d.sends || !d.available || !ionq.price || !!ionq.price.error || ionq.asking));
  send.textContent = ionq.busy === 'send' ? 'Sending…' : ionq.busy ? 'Simulating…' : machine ? `Run on ${d.name}…` : 'Send to IonQ';
  local.hidden = !ionq.busy && usable(p) && !p.has_model;
  local.classList.toggle('primary', practice);
  local.disabled = ionq.busy ? ionq.stopping : !ready;
  local.textContent = !ionq.busy ? (practice ? `Simulate on ${ionq.device}` : 'Simulate here first') : ionq.stopping ? 'Stopping…' : '■ Stop';
  local.title = !ionq.busy ? 'Run the same native circuit on this computer, with these error rates. Nothing is sent.' : 'Stop what is being computed here. A job that has not left yet is not sent.';
  el('note').textContent = !d ? ''
    : machine ? 'A real machine has more errors than the local model, which only knows the error rates of its gates.'
    : practice ? 'Uses the rates of the noise model that IonQ documents for this machine. Nothing is sent.'
    : d.name === 'ideal' ? 'Exact probabilities, scaled to the shots you ask for. IonQ\'s simulators are free.'
    : d.name === 'forte-1' ? 'IonQ\'s simulators are free. Its Forte model changed in September 2025 and the new one is not documented: the local model uses the rates published before, so the two can differ.'
    : usable(p) && !p.has_model ? 'IonQ\'s simulators are free. IonQ publishes no rates for this model and this key cannot read the machine\'s characterization, so there is no local model to compare with.'
    : d.name === 'forte-enterprise-1' ? 'IonQ\'s simulators are free. The local model uses the machine\'s current characterization: IonQ publishes no rates for this one.'
    : 'IonQ\'s simulators are free. The local model uses the same rates that IonQ documents.';
  // One job with a circuit per value; the machines take one program at a time here.
  sweepRow.draw(p, !machine && !p?.mid_measurements);
  form.sync(p);
}

function prepare() { return (ionq.preparing = translate()); }
async function translate() {
  const device = ionq.device;
  if (!device || !visible()) return;
  const turn = ionq.turn = (ionq.turn || 0) + 1;
  ionq.prep = null;
  if (ionq.tab === 'run') renderRun();
  const prep = await translation.prepare({ source: app.docs[0].text, params: app.params, backend: device });
  if (turn !== ionq.turn) return ionq.preparing;   // something changed meanwhile: the later answer counts
  ionq.prep = prep;
  if (ionq.tab === 'run') renderRun();
}

function drawJobs() {
  const list = el('joblist');
  if (!ionq.jobs.length) {
    list.innerHTML = '<div class="ibm-empty"><b>No jobs yet</b><span>What you send to IonQ and what you simulate here is kept in this list with its results.</span></div>';
    return;
  }
  const chip = (j) => (j.local ? '<span class="ibm-chip" data-kind="local">Simulated here</span>'
    : `<span class="ibm-chip" data-kind="${j.status === 'Completed' ? 'ok' : j.status === 'Failed' ? 'err' : j.final ? 'off' : 'run'}">${esc(j.status)}</span>`);
  list.innerHTML = ionq.jobs.map((j) => `
    <div class="ibm-job${j.id === ionq.open ? ' open' : ''}">
      <button class="ibm-job-head" data-job="${esc(j.id)}" aria-expanded="${j.id === ionq.open}">
        ${chip(j)}<span class="ibm-job-title">${esc(j.title)}</span>
        <span class="ibm-muted">${esc(j.backend)} · ${j.sweep ? `${esc(j.sweep.name)} at ${j.sweep.points.length} values · ` : ''}${j.shots.toLocaleString()} shots · ${ago(j.created)}</span>
      </button>
      ${j.id === ionq.open ? detail(j) : ''}
    </div>`).join('');
  for (const b of list.querySelectorAll('[data-job]')) b.onclick = () => { ionq.open = ionq.open === b.dataset.job ? null : b.dataset.job; renderJobs(); };
  for (const s of list.querySelectorAll('[data-pick]')) s.onchange = () => { ionq.pick[s.dataset.pick] = s.value; renderJobs(); };
  for (const b of list.querySelectorAll('[data-act]')) b.onclick = () => act(b.dataset.id, b.dataset.act);
}

function detail(j) {
  let body;
  if (j.error) body = `<p class="ibm-warn">${esc(j.error)}</p>`;
  else if (!j.final) body = `<p class="ibm-muted">${{ Running: j.qpu ? 'The quantum computer is running your circuit.' : 'IonQ is simulating your circuit.', Cancelling: 'IonQ was asked to cancel it. If it had finished already, its results will appear here.' }[j.status] || 'Waiting at IonQ.'} This window checks every few seconds; you can close it and come back later.</p>`;
  else if (j.sweep) body = sweepDetail(j, ionq.pick[j.id]) + approximateNote(j);
  else if (!j.has_counts && !j.local) body = '<p class="ibm-muted">This job returned no results.</p>';
  else {
    const noisy = j.backend !== 'ideal';
    const head = j.too_spread ? TOO_SPREAD : j.local
      ? `<b>${pct(j.model_fidelity, 1)}</b> expected agreement with the ideal result on ${esc(j.backend)}. <span class="ibm-muted">Nothing was sent to IonQ: the native circuit ran on this computer (${ratesText(j.rates)}).</span>`
      : j.fidelity == null ? '' : `<b>${pct(j.fidelity, 1)}</b> agreement with the ideal simulation.` +
        (j.has_model ? ` <span class="ibm-muted">The local noise model predicted ${pct(j.model_fidelity, 1)}; IonQ and this computer agree with each other ${pct(j.model_vs_device, 1)}.</span>`
          : j.qpu ? ' <span class="ibm-muted">The difference is the noise of the machine, and chance.</span>'
          : noisy ? ' <span class="ibm-muted">The difference is the noise that IonQ simulated, and chance.</span>' : ' <span class="ibm-muted">Neither has noise: the difference is chance.</span>');
    const series = [];
    if (!j.local) series.push(['device', j.qpu ? j.backend : noisy ? `IonQ, with the noise of ${j.backend}` : 'IonQ, ideal']);
    if (j.has_model) series.push(['model', 'this computer, with noise']);
    if (j.has_ideal) series.push(['ideal', 'this computer, ideal']);
    body = `<p class="ibm-fidelity">${head}</p>` + histogram(j, series) + approximateNote(j) +
      (j.has_model ? '<p class="ibm-muted">The local model puts a random error after each gate, with one rate for one-qubit gates and one for two-qubit gates. It is the model IonQ documents, a simplification: a real machine has other errors too.</p>' : '');
  }
  const foot = [plural(j.qubits, 'qubit'), `${plural(j.two_qubit_gates, 'two-qubit gate')} in ${plural(j.two_qubit_depth, 'layer')}`, j.native ? 'native gates' : 'OpenQASM 3', j.local ? '' : `job ${esc(j.id)}`, j.seed == null ? '' : `noise seed ${j.seed}`, j.debiased ? 'debiased' : '', j.cost ? `cost ${money(j.cost)}` : j.estimated ? `about ${money(j.estimated)}` : ''].filter(Boolean).join(' · ');
  return `<div class="ibm-job-body">${body}<p class="ibm-muted ibm-job-foot">${foot}
    ${j.status === 'Cancelling' ? '' : `<button class="ibm-link" data-id="${esc(j.id)}" data-act="${j.final ? 'forget' : 'cancel'}">${j.final ? 'Remove from this list' : 'Cancel job'}</button>`}</p></div>`;
}

async function act(id, action) {
  try {
    const out = await ask(`jobs/${encodeURIComponent(id)}/${action}`, undefined, 'POST');
    ionq.jobs = action === 'forget' ? out : ionq.jobs.map((j) => (j.id === id ? out : j));
    render();
  } catch (e) { fail(e.message); }
}

/** Checks unfinished jobs every few seconds while this side of the dialog is open. */
function poll() {
  clearTimeout(ionq.timer);
  if (!visible() || !ionq.jobs.some((j) => !j.final)) return;
  ionq.timer = setTimeout(async () => {
    let trouble = '';
    for (const job of ionq.jobs.filter((j) => !j.final)) {
      try {
        const fresh = await ask('jobs/' + encodeURIComponent(job.id));
        ionq.jobs = ionq.jobs.map((j) => (j.id === fresh.id ? fresh : j));
      } catch (e) { trouble = e.message; }
    }
    if (trouble || ionq.trouble) fail(trouble);   // and it goes away when IonQ answers again
    ionq.trouble = trouble;
    render();
    form.update(ionq.jobs);
    poll();
  }, 3000);
}

// ── Actions ────────────────────────────────────────────────────────────
for (const b of el('tabs').querySelectorAll('button')) b.onclick = () => { ionq.tab = b.dataset.ionqTab; fail(''); render(); if (ionq.tab === 'run') prepare(); };
el('signin').onsubmit = async (ev) => {
  ev.preventDefault();
  const button = el('connect');
  button.disabled = true; button.textContent = 'Checking with IonQ…';
  fail('');
  try {
    ionq.status = await ask('connect', { api_key: el('key').value });
    el('key').value = '';
    ionq.device = null; ionq.prep = null; ionq.devices = [];
    await load();
  } catch (e) { fail(e.message); }
  button.disabled = false; button.textContent = 'Connect';
};
el('practice').onclick = () => { ionq.practice = true; ionq.tab = 'run'; fail(''); load(); };
el('to-signin').onclick = () => { ionq.practice = false; fail(''); render(); };
el('disconnect').onclick = async () => {
  if (!await confirmed({ title: 'Disconnect from IonQ?', text: 'The API key is removed from this computer. Your job history stays. To make the key unusable everywhere, revoke it in IonQ Quantum Cloud.', yes: 'Disconnect', danger: true })) return;
  try { ionq.status = await ask('disconnect', {}); ionq.devices = []; ionq.device = null; ionq.prep = null; ionq.practice = false; render(); } catch (e) { fail(e.message); }
};
async function send(local, accepted) {
  ionq.busy = local ? 'local' : 'send'; ionq.stopping = false; ionq.ticket = translation.follow();
  fail(''); renderRun();
  try {
    const key = jobKey(), sweep = local || !accepted ? sweepRow.asked() : null;
    const job = await ask('jobs', { source: app.docs[0].text, params: app.params, backend: ionq.device, shots: +el('shots').value, accepted, debias: debias(), sweep, rounds: translation.rounds, title: programTitle(), local, ticket: ionq.ticket });
    ionq.jobs = [job, ...ionq.jobs];
    ionq.open = job.id;
    // A form waiting for this job keeps the Run tab in view: its answer appears there.
    if (!sweep) form.sent(job, local, key);
    ionq.tab = form.guest && !sweep ? 'run' : 'jobs';
  } catch (e) { fail(e.message); }
  ionq.busy = false;
  translation.done(ionq.ticket);
  render();
  form.update(ionq.jobs);
  poll();
}
/** The answer to the job itself says how it ended; here only a refusal matters. */
async function stop() {
  ionq.stopping = true; renderRun();
  try { await ask('stop', { ticket: ionq.ticket }); } catch (e) { if (ionq.busy) fail(e.message); }
}
el('send').onclick = () => {
  if (chosen()?.kind !== 'qpu') { send(false); return; }
  ionq.asking = true;   // a quantum computer costs money: first, the question
  renderRun();
  el('no')?.focus();
};
el('shots').addEventListener('input', () => { if (chosen()?.kind === 'qpu') renderRun(); });
el('debias').onchange = () => renderRun();
el('local').onclick = (ev) => {   // a double click is not start and stop
  if (ionq.busy) { if (ev.detail < 2) stop(); } else send(true);
};

setupDialog({ ibm: (tab, device) => window.openIbm(tab, device), ionq: openIonq, compare });
// The dot on the toolbar button also lights up for IonQ, from the start.
ask('status').then((s) => { ionq.status = s; document.getElementById('btn-ibm').dataset.ionq = s.connected ? '1' : ''; }).catch(() => {});
