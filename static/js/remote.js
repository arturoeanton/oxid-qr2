// The "Remote devices" dialog: one tab per provider, and what they share.
//
// The dialog is the element `#ibm`, which came first. Whatever belongs to one
// provider has the class `of-ibm` or `of-ionq`, and the style sheet shows the
// one named in `data-provider`.
const $ = (id) => document.getElementById(id);
const { esc } = window.qr2ide;
const REMEMBERED = 'qr2.remote.provider';

export const pct = (x, digits = 2) => (x == null ? '–' : (100 * x).toFixed(digits) + '\u00a0%');
export const plural = (n, word) => `${n} ${word}${n === 1 ? '' : 's'}`;

/** What was rewritten so that the program runs on the device, and what it costs, or nothing. */
export function rewrites(p) {
  if (!p?.rewrites?.length) return '';
  const cost = [p.extra_qubits ? `+${plural(p.extra_qubits, 'qubit')}` : '', p.extra_two_qubit_gates ? `about +${plural(p.extra_two_qubit_gates, 'two-qubit gate')}` : ''].filter(Boolean).join(', ');
  const note = (n) => esc(n).replace(/`([^`]+)`/g, '<code>$1</code>');
  return `<div class="remote-rewrites"><b>Rewritten to run on this device</b>${cost ? ` <span class="remote-cost">${cost}</span>` : ''}` +
    `<ul>${p.rewrites.map((n) => `<li>${note(n)}</li>`).join('')}</ul>` +
    (p.cut_rounds ? `<label>Write the loop out <input type="number" data-rounds min="1" max="${p.most_rounds}" value="${p.cut_rounds}"> times <span class="ibm-muted">(up to ${p.most_rounds}; more rounds, more gates)</span></label>` : '') +
    '<span class="ibm-muted">The results are read back into the program\'s own registers, as here.</span></div>';
}
/** How a large circuit was simulated here with noise, when it was not the usual way. */
export function approximateNote(j) {
  const a = j.approximate;
  const lines = [];
  if (a) {
    lines.push((a.whole ? 'The simulation with noise of this circuit is a long one.' : 'The simulation with noise used matrix product states: keeping the whole state would not fit, or would take longer.') +
      (a.runs < j.shots ? ` There was time for ${a.runs.toLocaleString('en-US')} of the ${j.shots.toLocaleString('en-US')} runs: its bars are scaled.` : '') +
      (a.kept < 0.9999 ? ` It is approximate: it kept ${pct(a.kept, 1)} of the state.` : ''));
  }
  return lines.map((l) => `<p class="ibm-muted">${l}</p>`).join('');
}
/** The first line of a result whose outcomes are too many for an agreement figure. */
export const TOO_SPREAD = 'Almost every run gives a different outcome, so counting how many coincide says nothing about the agreement. Look at expectation values instead, or measure fewer qubits.';
/** Draws part of the dialog again without losing the keyboard's place or what was unfolded. */
export function keepPlace(draw) {
  const box = $('ibm'), name = (e) => e.id || e.tagName + JSON.stringify(e.dataset) + (e.tagName === 'SUMMARY' ? e.textContent : '');
  const at = box.contains(document.activeElement) ? document.activeElement : null;
  const key = at && name(at), open = [...box.querySelectorAll('details[open] > summary')].map(name);
  draw();
  for (const s of box.querySelectorAll('details:not([open]) > summary')) if (open.includes(name(s))) s.parentElement.open = true;
  if (at && !at.isConnected) [...box.querySelectorAll('button, input, select, summary, textarea')].find((e) => name(e) === key)?.focus({ preventScroll: true });
}
/** The open program, without the marks of the list. */
export const programTitle = () => window.qr2ide.app.entryName || 'Untitled program';

export function ago(iso) {
  const s = Math.max(0, (Date.now() - new Date(iso).getTime()) / 1000);
  if (s < 90) return 'just now';
  if (s < 3600) return `${Math.round(s / 60)} min ago`;
  if (s < 86400) return `${Math.round(s / 3600)} h ago`;
  return new Date(iso).toLocaleDateString();
}
/** 22033 → "about 6 h". */
export const wait = (s) => (s < 90 ? 'less than 2 min' : s < 5400 ? `about ${Math.round(s / 60)} min` : s < 172800 ? `about ${Math.round(s / 3600)} h` : `about ${Math.round(s / 86400)} days`);

/** One call to this computer's own server: `{ok, value | error}`. */
export async function call(path, body, method) {
  const opts = body === undefined ? { method: method || 'GET' } : { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) };
  const r = await fetch(path, opts);
  if (!r.ok) throw new Error(`The local server answered ${r.status}.`);
  const out = await r.json();
  if (!out.ok) throw new Error(out.error);
  return out.value;
}

/** The outcomes of a job, one row each. `series`: `[kind, legend]`, among device, model and ideal. */
export function histogram(job, series) {
  const top = Math.max(1, ...job.rows.flatMap((r) => series.map(([kind]) => r[kind])));
  const label = (r) => (r.cregs.length > 1 ? r.cregs.map((c) => `${c.name}=${c.value}`).join(' ') : '');
  return `<div class="ibm-legend">${series.map(([kind, legend]) => `<span><i class="ibm-bar-${kind}"></i>${esc(legend)}</span>`).join('')}</div>` +
    '<div class="ibm-hist">' + job.rows.map((r) => `
      <div class="ibm-row" title="${esc(label(r))}">
        <code>${esc(r.bits)}</code>
        <div class="ibm-bars">${series.map(([kind]) => `<div class="ibm-bar-${kind}" style="width:${(100 * r[kind] / top).toFixed(2)}%"></div>`).join('')}</div>
        <span class="ibm-count">${series.map(([kind]) => `<span class="ibm-num-${kind}">${r[kind]}</span>`).join(' ')}</span>
      </div>`).join('') + '</div>' +
    (job.hidden_rows ? `<p class="ibm-muted">${job.hidden_rows} less frequent results not shown.</p>` : '');
}

/** Wires the tabs. `open[provider](tab, device)` shows that provider's side of the dialog, with that device chosen. */
export function setupDialog(open) {
  const dialog = $('ibm'), tabs = [...$('remote-tabs').querySelectorAll('button')];
  const show = (provider, tab, device) => {
    dialog.hidden = false;
    dialog.dataset.provider = provider;
    if (provider !== 'compare') localStorage.setItem(REMEMBERED, provider);
    for (const b of tabs) {
      b.classList.toggle('active', b.dataset.provider === provider);
      b.setAttribute('aria-pressed', String(b.dataset.provider === provider));
    }
    open[provider](tab, device);
  };
  const last = () => (localStorage.getItem(REMEMBERED) === 'ionq' ? 'ionq' : 'ibm');
  for (const b of tabs) b.onclick = () => show(b.dataset.provider);
  window.openRemote = show;   // for the command palette
  $('btn-ibm').onclick = () => show(last());
  $('btn-ibm-menu').onclick = () => show(last(), 'run');
}
