// "Program data": the program's form inside the remote devices dialog.
//
// The form is filled in here before sending, and the device's results go back
// to it. It runs in the same isolated iframe as in the program panel, with the
// same bridge (js/panel.js); only who answers it changes:
//
//   set_params   → the program's data, shown as "name = value" and sent with the job
//   compile      → compiled here as always (the same answer, plus `remote`), and
//                  translated for the chosen device: if it cannot go there, that is the error
//   run, shots   → served from the samples of ONE job, sent with the dialog's
//                  Run button: a `run` takes one sample, `shots(n)` takes n.
//                  While the data stay the same, many runs come from the same job.
//   call         → this computer, as always: the functions are classical
//   step, reset  → impossible: a device runs the whole program and gives only
//                  its final measurements. The dialog says so.
//
// A `shots` answer has the shape of a local one ({shots, results: [{cregs,
// count}]}), plus `source`: {kind: 'device' | 'model' | 'ideal', provider,
// backend, job, local}. A `run` answers `finished` with `source` too. Forms
// that do not look at `source` read the results as they always have. When a
// job ends, every form also gets `remote_result` with the whole result.
//
// What a form cannot do on a device is said before sending, from what its
// code asks for (see `hardwareVerdict`) or from its own declaration:
//   <meta name="qr2-hardware" content="yes">            one job is enough
//   <meta name="qr2-hardware" content="jobs: …why">     one job per set of data
//   <meta name="qr2-hardware" content="no: …why">       it needs the simulator
import { app } from './state.js';
import { dropGuest, mountGuest, post } from './panel.js';
import { compileNow, send } from './session.js';
import { log } from './log.js';
import { heldBecause } from './translation.js';

const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const short = (v) => (typeof v === 'number' ? (Number.isInteger(v) ? String(v) : Math.abs(v) < 1e-12 ? '0' : Number(v.toPrecision(6)).toString()) : String(v));

// ── What a form asks for ─────────────────────────────────────────────────

/** The text of the form's scripts, without strings and comments (they would fool the braces). */
function codeOf(html) {
  const scripts = [...html.matchAll(/<script[^>]*>([\s\S]*?)<\/script>/gi)].map((m) => m[1]).join('\n;\n');
  let out = '';
  for (let i = 0; i < scripts.length; i++) {
    const c = scripts[i], next = scripts[i + 1];
    if (c === '/' && next === '/') { while (i < scripts.length && scripts[i] !== '\n') i++; out += '\n'; continue; }
    if (c === '/' && next === '*') { i = scripts.indexOf('*/', i + 2); if (i < 0) break; i++; continue; }
    if (c === '"' || c === "'" || c === '`') {
      // Kept as an empty string, so that `on('measurement')` still reads as a call.
      let j = i + 1, inner = '';
      while (j < scripts.length && scripts[j] !== c) { if (scripts[j] === '\\') j++; inner += scripts[j]; j++; }
      out += c === '`' ? '``' : `'${/^\w{1,24}$/.test(inner) ? inner : ''}'`;
      i = j;
      continue;
    }
    out += c;
  }
  return out;
}
/** Where the block that starts at or after `from` ends: `{…}` or one statement. */
function blockAt(code, from) {
  let i = from;
  while (/\s/.test(code[i] || '')) i++;
  if (code[i] !== '{') { const end = code.indexOf(';', i); return [i, end < 0 ? code.length : end]; }
  let depth = 0;
  for (let j = i; j < code.length; j++) {
    if (code[j] === '{') depth++;
    else if (code[j] === '}' && --depth === 0) return [i, j];
  }
  return [i, code.length];
}
/** After the `(` at `from`, the index just past its `)`. */
function closeParen(code, from) {
  let depth = 0;
  for (let j = from; j < code.length; j++) {
    if (code[j] === '(') depth++;
    else if (code[j] === ')' && --depth === 0) return j + 1;
  }
  return code.length;
}

/**
 * Can this form work with a device? `{level, reasons}`, where level is
 * `ok` (one job serves it), `notes` (it works, with something missing),
 * `jobs` (each set of data it tries is one more job), `none` (it never runs
 * the program: nothing to send) or `no` (it needs the simulator itself).
 */
export function hardwareVerdict(html) {
  const declared = /<meta\s+name=["']qr2-hardware["']\s+content=["']([^"']*)["']/i.exec(html);
  if (declared) {
    const [, word, why] = /^\s*(yes|jobs|no)\s*(?::\s*([\s\S]*))?$/i.exec(declared[1]) || [];
    if (word) return { level: { yes: 'ok', jobs: 'jobs', no: 'no' }[word.toLowerCase()], reasons: why ? [why.trim()] : [], declared: true };
  }
  const code = codeOf(html), reasons = [];
  if (/qr2\.(step|reset)\s*\(|post\(\s*'(step|reset)'/.test(code)) {
    return { level: 'no', reasons: ['It runs the program one statement at a time (step or reset): a device runs the whole program at once.'] };
  }
  if (/(on|next)\(\s*'measurement'[\s\S]{0,600}?\.state\b/.test(code)) {
    return { level: 'no', reasons: ['It reads the state of the qubits while the program runs: a device only gives the final measurements.'] };
  }
  const runs = /qr2\.(run|shots)\s*\(/;
  if (!runs.test(code)) return { level: 'none', reasons: ['It never runs the program: what it computes is done on this computer.'] };
  // Functions of the form that run the program, or change its data.
  const fns = [];
  for (const m of code.matchAll(/(?:function\s+(\w+)\s*\(|(?:const|let|var)\s+(\w+)\s*=\s*(?:async\s*)?(?:\([^)]*\)|\w+)\s*=>)/g)) {
    const open = code.indexOf('{', m.index + m[0].length - (m[1] ? 1 : 0));
    if (open < 0) continue;
    const [a, b] = blockAt(code, open);
    fns.push({ name: m[1] || m[2], body: code.slice(a, b) });
  }
  const callsOf = (text, test) => test(text) || fns.some((f) => test(f.body) && new RegExp(`\\b${f.name}\\s*\\(`).test(text));
  const sets = (t) => /qr2\.setParams\s*\(/.test(t);
  for (const m of code.matchAll(/\b(for|while)\s*\(/g)) {
    const after = closeParen(code, m.index + m[0].length - 1);
    const [a, b] = blockAt(code, after);
    const body = code.slice(a, b);
    if (callsOf(body, (t) => runs.test(t)) && callsOf(body, sets)) {
      return { level: 'jobs', reasons: ['It runs the program again and again with different data: each set of data is one more job.'] };
    }
  }
  if (/(on|next)\(\s*'measurement'/.test(code)) reasons.push('It shows the program as it runs; a device gives only the end, so that part stays still.');
  return { level: reasons.length ? 'notes' : 'ok', reasons };
}

// ── The step in the dialog ───────────────────────────────────────────────

/** Same values in the same order, whatever the order they were set in. */
const dataOf = (params) => Object.keys(params).sort().map((k) => [k, params[k]]);
/** What a job's samples depend on: the program and its data, as they are now. */
export const jobKey = () => JSON.stringify([app.docs[0].text, dataOf(app.params)]);

export class RemoteForm {
  /**
   * `box`: an element holding `.rf-frame`, `.rf-data` and `.rf-state`.
   * `provider`: 'ibm' or 'ionq'. `device()` is the one chosen now. `prepare()` translates again and resolves to
   * the preparation; `setShots(n)` makes the dialog's shots at least n; `outcomes(id)`
   * fetches every outcome of a job; `changed()` re-renders the dialog.
   */
  constructor({ box, provider, device, prepare, setShots, outcomes, changed }) {
    Object.assign(this, { box, provider, device, prepare, setShots, outcomes, changed });
    this.guest = null; this.requests = []; this.job = null; this.notice = ''; this.timer = null;
  }

  /** Mounts the open program's form (or keeps it, if it is the same) and redraws the step. */
  sync(prep) {
    const panel = app.panels[0];
    if (this.guest && (!panel || panel.html !== this.guest.html)) {
      dropGuest(this.guest);
      Object.assign(this, { guest: null, requests: [], job: null, notice: '' });
    }
    if (panel && !this.guest) {
      this.guest = mountGuest(this.box.querySelector('.rf-frame'), panel, (m) => this.onMessage(m));
      this.verdict = hardwareVerdict(panel.html);
    }
    this.render(prep);
  }

  render(prep) {
    const params = prep && !prep.error && prep.params ? prep.params : Object.entries(app.params).map(([name, value]) => ({ name, value }));
    const form = !!this.guest;
    this.box.hidden = !form && !params.length;
    if (this.box.hidden) return;
    this.box.querySelector('.rf-frame').hidden = !form;
    this.box.querySelector('.rf-title').textContent = form ? `Program data · form “${this.guest.name}”` : 'Program data';
    const data = this.box.querySelector('.rf-data');
    // Without a form, the parameters themselves can be changed here (not redrawn while typed in).
    if (!data.contains(document.activeElement)) data.innerHTML = !params.length ? '<span class="ibm-muted">This form sets no parameters of the program.</span>'
      : `<span class="ibm-muted">Sent with</span> ` + params.map((p) => form
        ? `<code>${esc(p.name)} = ${esc(short(p.value))}</code>`
        : `<label class="rf-param"><code>${esc(p.name)} =</code> <input type="number" step="any" data-param="${esc(p.name)}" value="${esc(short(p.value))}"></label>`).join(' ');
    for (const input of data.querySelectorAll('[data-param]')) input.onchange = () => {
      const value = Number(input.value);
      if (!Number.isFinite(value)) return;
      app.params[input.dataset.param] = value;
      app.dirty = true;
      this.prepare();
    };
    const v = this.verdict, state = this.box.querySelector('.rf-state');
    const verdict = !form ? '' : {
      ok: '<span class="rf-ok">Works on a device.</span> The form\'s runs are served from one job while its data stay the same.',
      notes: '<span class="rf-ok">Works on a device,</span> with a difference:',
      jobs: '<span class="ibm-warn">Several jobs.</span>',
      none: '<span class="ibm-muted">Nothing to send from the form.</span>',
      no: '<span class="ibm-warn">This form cannot work with a device.</span>',
    }[v.level] + (v.reasons.length ? ' ' + v.reasons.map(esc).join(' ') : '') + (v.level === 'no' ? ' The program itself can still be sent; the form will not get what it needs.' : '');
    state.innerHTML = [verdict, this.waiting(), this.notice && `<span class="ibm-warn">${esc(this.notice)}</span>`].filter(Boolean).map((t) => `<p>${t}</p>`).join('');
  }

  /** What the form is waiting for, in words. */
  waiting() {
    const j = this.job;
    if (!this.requests.length) {
      if (j && !j.pool) return `Waiting for job <code>${esc(j.id)}</code> on ${esc(j.backend)}; its results go to the form when it ends.`;
      if (j?.used) return `The form got ${j.used} run${j.used === 1 ? '' : 's'} from job <code>${esc(j.id)}</code>: ${{ device: `measured on ${esc(j.backend)}`, model: `simulated here with the noise of ${esc(j.backend)}`, ideal: 'the ideal simulation' }[j.source.kind]}. ${j.pool.length - j.used} more are left for the same data.`;
      return '';
    }
    const want = this.needed();
    const data = JSON.parse(this.requests[0].data)[1].map(([k, v]) => `${k} = ${short(v)}`).join(', ');
    return `The form asks for <b>${want}</b> run${want === 1 ? '' : 's'}${data ? ` with ${esc(data)}` : ''}. ${this.job && !this.job.pool ? 'They come from the job on its way.' : 'Choose a device and press Run (or simulate it here).'}`;
  }
  /** Samples the waiting requests need, as long as they share the first one's data. */
  needed() {
    const first = this.requests[0]?.data;
    return this.requests.filter((r) => r.data === first).reduce((n, r) => n + r.count, 0);
  }

  onMessage(m) {
    const g = this.guest;
    if (!g) return;
    switch (m.type) {
      case 'set_params': {
        if (!m.params || typeof m.params !== 'object') return;
        for (const [name, value] of Object.entries(m.params)) {
          if (/^[A-Za-z_]\w{0,63}$/.test(name) && typeof value === 'number' && Number.isFinite(value)) app.params[name] = value;
        }
        app.dirty = true;
        clearTimeout(this.timer);
        this.timer = setTimeout(() => this.prepare(), 250);
        return;
      }
      case 'compile':
        return Promise.all([compileNow().catch((e) => ({ ok: false, error: { line: 0, msg: e.message } })), this.prepare()]).then(([ev, p]) => {
          if (!ev.ok) return post(g, 'compiled', { ok: false, error: ev.error });
          const line = /^Line (\d+): ([\s\S]*)$/.exec(p?.error || '');
          // Too large, or only noise: said to the form as an error, before anything is translated.
          if (p?.held) return post(g, 'compiled', { ok: false, error: { line: 0, msg: heldBecause(p) } });
          if (p?.stopped) return post(g, 'compiled', { ok: false, error: { line: 0, msg: 'The translation was stopped.' } });
          if (!p || p.error) return post(g, 'compiled', { ok: false, error: { line: line ? +line[1] : 0, msg: !p ? 'Choose a device first.' : line ? line[2] : p.error } });
          const s = ev.stats;
          post(g, 'compiled', { ok: true, ram: ev.ram, n_qubits: ev.qubits.length, ops: s.final_ops, qregs: ev.qregs, cregs: ev.cregs, params: ev.params, stats: s, backend: ev.backend,
            remote: { provider: this.provider, backend: p.backend, qubits: p.qubits, two_qubit_gates: p.two_qubit_gates } });
        });
      case 'run': return this.ask({ kind: 'run', count: 1 });
      case 'shots':
        if (!Number.isInteger(m.count) || m.count < 1) return post(g, 'result', { id: m.id, ok: false, error: '`shots` needs a whole number of runs, 1 or more' });
        return this.ask({ kind: 'shots', id: m.id, count: m.count });
      case 'call':
        if (typeof m.fn !== 'string' || m.fn.length > 64) return post(g, 'result', { id: m.id, ok: false, error: '`call` needs the name of a function' });
        return send({ cmd: 'call', id: [g.key, m.id], fn: m.fn, args: Array.isArray(m.args) ? m.args.slice(0, 16) : [] });
      case 'step': case 'reset':
        this.notice = 'The form tried to run the program one statement at a time: a device cannot do that.';
        return this.changed();
      case 'stop':
        this.drop('stopped');
        post(g, 'stop', {});
        return this.changed();
      case 'failed': return log('err', `form · ${g.name} (remote)`, String(m.text).slice(0, 500));
      case 'log': return log('info', `form · ${g.name} (remote)`, String(m.text).slice(0, 4000));
    }
  }

  ask(request) {
    request.data = jobKey();
    // What is left of a job on another device is of no use now.
    if (this.job?.pool && this.job.backend !== this.device()) this.job = null;
    this.requests.push(request);
    this.notice = '';
    // The dialog asks for as many shots as the form wants, when no job is on its way.
    if (!this.job || this.job.pool) this.setShots(Math.max(1, this.needed()));
    this.serve();
    this.changed();
  }

  /** Answers every waiting request with an error (a failed job, or Stop). */
  drop(error) {
    for (const r of this.requests.splice(0)) {
      if (r.kind === 'shots') post(this.guest, 'result', { id: r.id, ok: false, error });
      else post(this.guest, 'error', { msg: error });
    }
  }

  /** A job was sent from the dialog: the form's runs will come from it. `key`: `jobKey()` when it was sent. */
  sent(job, local, key) {
    if (!this.guest) return;
    this.job = { id: job.id, backend: job.backend, local, data: key, pool: null, used: 0 };
    this.notice = '';
    this.changed();
  }

  /** Called with the dialog's jobs after each check: when the form's job ends, its samples are read. */
  async update(jobs) {
    const j = this.job, fresh = j && !j.pool && !j.reading && jobs.find((x) => x.id === j.id);
    if (!fresh || !fresh.final) return;
    if (fresh.status !== 'Completed' && fresh.status !== 'Simulated') {
      this.job = null;
      this.drop(`the job ended as ${fresh.status}${fresh.error ? ': ' + fresh.error : ''}`);
      this.notice = `The job ended as ${fresh.status}: the form got an error.`;
      return this.changed();
    }
    j.reading = true;
    let all;
    try { all = await this.outcomes(j.id); } catch (e) { j.reading = false; this.notice = e.message; return this.changed(); }
    // The device's counts if there are any; here, the model with the device's noise; else the ideal.
    const kind = all.has_counts ? 'device' : all.outcomes.some((o) => o.model) ? 'model' : 'ideal';
    j.source = { kind, provider: this.provider, backend: all.backend, job: j.id, local: all.local };
    const pool = [];
    for (const o of all.outcomes) for (let k = 0; k < o[kind]; k++) pool.push(o.cregs);
    for (let i = pool.length - 1; i > 0; i--) { const k = Math.floor(Math.random() * (i + 1)); [pool[i], pool[k]] = [pool[k], pool[i]]; }
    j.pool = pool;
    if (this.guest) post(this.guest, 'remote_result', { source: j.source, shots: pool.length, results: group(pool) });
    this.serve();
    this.changed();
  }

  /** Serves waiting requests from the job's samples, in order, while they last and the data match. */
  serve() {
    const j = this.job;
    if (!j?.pool || !this.guest) return;
    while (this.requests.length) {
      const r = this.requests[0];
      if (r.data !== j.data) {
        this.notice = 'The program or its data changed since the last job: it needs one more job.';
        this.job = null;
        return;
      }
      if (j.pool.length - j.used < r.count) {
        this.notice = `The form asked for ${r.count} run${r.count === 1 ? '' : 's'} and the job had ${j.pool.length - j.used} left: send one more job.`;
        this.job = null;
        this.setShots(this.needed());
        return;
      }
      this.requests.shift();
      const taken = j.pool.slice(j.used, j.used + r.count);
      j.used += r.count;
      if (r.kind === 'run') post(this.guest, 'finished', { cregs: taken[0], elapsed_ms: 0, ops: 0, source: j.source });
      else post(this.guest, 'result', { id: r.id, ok: true, value: { shots: r.count, strategy: j.source.kind, results: group(taken), elapsed_ms: 0, source: j.source } });
    }
  }
}

/** Samples counted by outcome, as a local `shots` gives them. */
function group(samples) {
  const by = new Map();
  for (const cregs of samples) {
    const key = JSON.stringify(cregs);
    by.set(key, (by.get(key) || 0) + 1);
  }
  return [...by].map(([key, count]) => ({ cregs: JSON.parse(key), count })).sort((a, b) => b.count - a.count);
}
