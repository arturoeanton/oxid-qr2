// A sweep: the program at several values of one of its parameters, in one job.
// The row where it is asked for, and the chart of its results. Both providers
// use it.
import { programTitle } from './remote.js';
import { usable } from './translation.js';
const { esc } = window.qr2ide;

/** The most values of one sweep, as in the server. */
const MOST = 25;
const short = (v) => (Number.isInteger(v) ? String(v) : Math.abs(v) < 1e-12 ? '0' : Number(v.toPrecision(4)).toString());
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

/** The row of the elements `<provider>-sweep…`; it is there only for programs with a `param`. */
export class SweepRow {
  constructor(provider) {
    this.el = (id = '') => document.getElementById(`${provider}-sweep${id && '-' + id}`);
    this.key = () => `qr2.${provider}.sweep.${programTitle()}`;
    this.program = null; this.last = null;
    const save = () => {
      localStorage.setItem(this.key(), JSON.stringify({ on: this.el('on').checked, name: this.el('param').value, values: this.el('values').value }));
      this.draw(this.last);
    };
    for (const id of ['on', 'param']) this.el(id).onchange = save;
    this.el('values').oninput = save;
  }
  /** For the translation `p` of the open program. `can`: this device takes sweeps. */
  draw(p, can = true) {
    this.last = p;
    const params = can && usable(p) ? p.params || [] : [];
    this.el().hidden = !params.length;
    if (!params.length) return;
    const saved = JSON.parse(localStorage.getItem(this.key()) || 'null') || {};
    const select = this.el('param'), names = this.key() + params.map((q) => q.name).join();
    if (this.program !== names) {   // another program, or other parameters
      this.program = names;
      select.innerHTML = params.map((q) => `<option value="${esc(q.name)}">${esc(q.name)}</option>`).join('');
      if (params.some((q) => q.name === saved.name)) select.value = saved.name;
      this.el('on').checked = !!saved.on;
      this.el('values').value = saved.values || '';
    }
    const on = this.el('on').checked, text = this.el('values').value.trim(), parsed = sweepValues(text), note = this.el('note');
    select.disabled = this.el('values').disabled = !on;
    note.classList.toggle('ibm-warn', on && !!parsed.error);
    note.textContent = !on ? `now ${select.value} = ${short(params.find((q) => q.name === select.value)?.value ?? 0)}`
      : !text ? 'Write the values, for example 0:pi:8.'
      : parsed.error ? parsed.error
      : parsed.values.length > MOST ? `At most ${MOST} values.`
      : `${parsed.values.length} values in one job: ${parsed.values.slice(0, 6).map(short).join(', ')}${parsed.values.length > 6 ? ', …' : ''}`;
  }
  /** What to send, or null; throws the reason it cannot be read. */
  asked() {
    if (this.el().hidden || !this.el('on').checked) return null;
    const parsed = sweepValues(this.el('values').value || '');
    if (parsed.error) throw new Error(`Sweep: ${parsed.error}`);
    return { name: this.el('param').value, values: parsed.values };
  }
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

/** A sweep: one curve per series along the values. `picked`: the outcome, or the number of the observable, that the chart follows. */
export function sweepDetail(j, picked) {
  const sw = j.sweep, points = sw.points, xs = points.map((p) => p.value);
  const pct3 = (x) => (x == null || !Number.isFinite(x) ? '–' : (100 * x).toFixed(1) + '\u00a0%');
  const v = (x) => (x == null || !Number.isFinite(x) ? '–' : (Math.abs(x) < 5e-4 ? 0 : x).toFixed(3));
  let pickHtml, series, table;
  if (j.estimator) {
    const names = points[0].estimator.rows.map((r) => r.observable);
    const k = Math.min(picked ?? 0, names.length - 1);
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
    const pick = outcomes.includes(picked) ? picked : outcomes[0];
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
    legend + lineChart(xs, series) + table;
}
