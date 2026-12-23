// The translation of the open program for a device, as the dialog sees it:
// under way (with its stage, the time it takes and a Cancel button), finished,
// stopped, or held back because the answer would be noise.
//
// Both providers use it. The server does the work (`crates/oxid-qr2d/src/work.rs`)
// and knows it by a ticket: with it, it says how far it is and stops.
const { esc } = window.qr2ide;

export const newTicket = () => crypto.randomUUID?.() || `${Date.now()}-${Math.random()}`;
const many = (n) => Math.round(n).toLocaleString('en-US');
/** 6374 → "6,400": an estimate is not exact. */
export const about = (n) => { const step = 10 ** Math.max(0, Math.floor(Math.log10(Math.max(1, n))) - 1); return many(Math.round(n / step) * step); };
const time = (s) => (s < 60 ? `${Math.floor(s)} s` : `${Math.floor(s / 60)} min ${Math.floor(s % 60)} s`);

/** Can this answer of `prepare` be sent or simulated? */
export const usable = (p) => !!p && !p.error && !p.held && !p.stopped;

/** In a sentence, why a program was not translated; also for its form. */
export function heldBecause(p) {
  if (p.too_long) return p.too_long;
  const e = p.estimate;
  return `About ${about(e.two_qubit_gates)} two-qubit gates: on this device the answer would be noise. The useful limit is around ${about(e.useful_limit)}.`;
}

/** The warning of a program that was translated although its answer will be noise. */
export function noiseLine(p) {
  const e = p.estimate;
  if (!e?.noise) return '';
  return `<div class="ibm-warn tr-noise">The answer will be noise: with ${many(e.two_qubit_gates)} two-qubit gates, fewer than 1 run in 100 ends without an error. ${e.useful_limit ? `The useful limit on this device is around ${about(e.useful_limit)}.` : ''}</div>`;
}

export class Translation {
  /** `call(path, body)`: the provider's part of the server. `box`: where it is shown. `again()` translates once more. `open()`: is it on screen? `counts()`: asks for measured counts instead of expectation values. */
  constructor({ call, box, again, open, counts }) {
    Object.assign(this, { call, box, open, counts });
    this.ticket = null; this.since = 0; this.now = null; this.allowed = new Set(); this.timer = 0; this.key = '';
    /** How many times a loop without a limit is written out; `undefined`, the usual ones. It goes with the job too. */
    this.rounds = undefined;
    box.addEventListener('change', (ev) => {
      if (!ev.target.matches('[data-rounds]')) return;
      this.rounds = Math.min(+ev.target.max, Math.max(1, Math.round(+ev.target.value) || 1));
      again();
    });
    box.addEventListener('click', (ev) => {
      const what = ev.target.closest('[data-tr]')?.dataset.tr;
      if (what === 'cancel') this.cancel();
      else if (what === 'again') again();
      else if (what === 'fewer') { this.rounds = +ev.target.dataset.times; again(); }
      else if (what === 'counts') this.counts();
      else if (what === 'anyway') { this.allowed.add(this.key); again(); }
    });
  }

  /** Asks the server to translate `body`; whatever was under way is stopped. */
  async prepare(body) {
    this.quit();
    this.key = JSON.stringify([body.source, body.params, body.backend]);
    const ticket = this.follow();
    try {
      return await this.call('prepare', { ...body, ticket, rounds: this.rounds, anyway: this.allowed.has(this.key) });
    } catch (e) {
      return this.cancelled === ticket ? { stopped: true } : { error: e.message };
    } finally { this.done(ticket); }
  }

  /** A new ticket, whose progress is shown until `done`. */
  follow(ticket = newTicket()) {
    Object.assign(this, { ticket, since: performance.now(), now: null });
    clearTimeout(this.timer);
    this.timer = setTimeout(() => this.look(ticket), 300);
    return ticket;
  }
  done(ticket) {
    if (this.ticket !== ticket) return;
    this.ticket = null;
    clearTimeout(this.timer);
  }
  async look(ticket) {
    if (this.ticket !== ticket) return;
    if (!this.open()) { this.quit(); return; }   // the dialog was closed: nobody waits for it
    let now = null;
    try { now = await this.call('progress', { ticket }); } catch { /* the work itself will say */ }
    if (this.ticket !== ticket) return;
    this.now = now;
    const line = this.box.querySelector('.tr-stage');
    if (line) line.textContent = this.stage();
    const bar = this.box.querySelector('.tr-bar i');
    if (bar) bar.style.width = `${100 * (now?.fraction ?? 0)}%`;
    this.timer = setTimeout(() => this.look(ticket), 400);
  }

  /** Stops it because nobody needs it any more. */
  quit() {
    const ticket = this.ticket;
    if (!ticket) return;
    this.cancelled = ticket;
    this.done(ticket);
    this.call('stop', { ticket }).catch(() => { /* it had just finished */ });
  }
  /** Stops it because the user asked; the answer of `prepare` says so. */
  async cancel() {
    const ticket = this.ticket;
    if (!ticket) return;
    this.cancelled = ticket;
    const b = this.box.querySelector('[data-tr=cancel]');
    if (b) { b.disabled = true; b.textContent = 'Stopping…'; }
    try { await this.call('stop', { ticket }); } catch { /* it had just finished */ }
  }

  stage() {
    const n = this.now, waited = (performance.now() - this.since) / 1000;
    const what = !n ? 'Translating the program for this device'
      : n.stage === 'lowering' ? 'Writing the program in small gates'
      : n.stage === 'placing' ? `Choosing qubits and routes${n.total > 1 ? `: ${Math.min(n.done + 1, n.total)} of ${n.total}` : ''}`
      : n.stage === 'writing' ? `Writing the native circuit${n.total > 1 ? `: variant ${Math.min(n.done + 1, n.total)} of ${n.total}` : ''}`
      : 'Simulating the circuit with noise';
    return `${what}…${waited >= 1 ? ` ${time(waited)}` : ''}`;
  }
  /** What to show while it is under way. `cancel`: with its own button. */
  working(cancel = true) {
    return `<div class="tr-working"><span class="ibm-muted ibm-working"><span class="tr-stage">${esc(this.stage())}</span></span>${cancel ? '<button class="ibm-link" data-tr="cancel">Cancel</button>' : ''}<span class="tr-bar" aria-hidden="true"><i style="width:${100 * (this.now?.fraction ?? 0)}%"></i></span></div>`;
  }
  /** What to show for an answer that is not a translation, or `null` if it is one. */
  notice(p) {
    if (!p) return this.working();
    if (p.stopped) return '<span class="ibm-muted">The translation was stopped.</span> <button class="ibm-link" data-tr="again">Translate again</button>';
    if (p.error) {
      const fewer = /With the loop written out (\d+) times, it fits/.exec(p.error)?.[1];
      return `<span class="ibm-warn">${esc(p.error).replace(/`([^`]+)`/g, '<code>$1</code>')}</span>` +
        (fewer ? `<p><button data-tr="fewer" data-times="${fewer}">Write the loop out ${fewer} times</button></p>` : '') +
        (this.counts && p.error.includes('Choose Measured counts') ? '<p><button data-tr="counts">Measured counts</button></p>' : '');
    }
    if (!p.held) return null;
    return `<div class="tr-held"><b class="ibm-warn">${p.too_long ? 'Too large to translate' : 'Not translated: the answer would be noise'}</b><p>${esc(heldBecause(p))}</p>` +
      `<p class="ibm-muted">${p.estimate.noise ? 'Fewer than 1 run in 100 would end without an error. ' : ''}Counted without translating${p.estimate.typical ? ', with typical error rates' : ''}: ${p.qubits} qubits, ${about(p.two_qubit_depth)} layers. On a device, the swaps come on top.</p>` +
      (p.too_long ? '' : '<button data-tr="anyway">Translate anyway</button>') + '</div>';
  }
}
