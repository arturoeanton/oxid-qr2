// What the user can attach to a message with @: each entry reads one part of
// the IDE as text at the moment the message is sent.
import { $, app } from './state.js';
import { curDoc } from './editor.js';
import { exerciseDone } from './exercises.js';

const clip = (text, max) => (text.length <= max ? text : `${text.slice(0, max)}\n… (${text.length - max} more characters)`);
const main = () => app.docs[0];
const forms = () => app.docs.filter((d) => d.kind === 'html');
const lesson = () => (app.project ? null : app.examples.find((e) => e.id === app.lesson));
const exercise = () => app.exercises.find((e) => e.id === app.exercise);
const failed = () => $('compile-info').classList.contains('err');
function selection() {
  const s = $('src');
  return s.selectionStart === s.selectionEnd ? '' : s.value.slice(s.selectionStart, s.selectionEnd);
}

/** The qubits in numbers, as the engine reports them. */
export function describeState() {
  const f = app.frame, names = app.compiled?.qubits || [];
  if (!f || !app.compiled) return 'The program has not compiled yet, so there are no qubits.';
  const n = (x) => +x.toFixed(4);
  const lines = [`Execution: ${f.state}, operation ${f.pc} of ${f.total}${f.line ? `, line ${f.line}` : ''}. The state is the one at this point.`];
  lines.push('qubit: P(1), Bloch vector (x, y, z), purity (below 1 = entangled with others)');
  for (let k = 0; k < Math.min(f.n, 24); k++) {
    const [p1, x, y, , purity] = f.qubits.subarray(k * 5, k * 5 + 5);
    lines.push(`${names[k] ?? `q${k}`}: ${n(p1)}, (${n(x)}, ${n(y)}, ${n(1 - 2 * p1)}), ${n(purity)}`);
  }
  if (f.n > 24) lines.push(`… and ${f.n - 24} qubits more`);
  if (f.top.length) {
    lines.push(`Most likely basis states (${names[f.n - 1] ?? 'last qubit'} is the leftmost digit, ${names[0] ?? 'q0'} the rightmost):`);
    for (const t of f.top.slice(0, 16)) if (t.prob > 1e-6) lines.push(`|${t.index.toString(2).padStart(f.n, '0')}⟩ probability ${n(t.prob)}, phase ${n(t.phase / Math.PI)}π`);
  }
  if (f.n > 64) lines.push('The basis states are not listed above 64 qubits.');
  if (app.vars.length) lines.push(`Run-time variables: ${JSON.stringify(app.vars)}`);
  const bits = $('creg-line').textContent.trim();
  if (bits) lines.push(`Classical registers: ${bits}`);
  return lines.join('\n');
}

function describeCircuit() {
  if (!app.circ) return 'The program has not compiled yet.';
  const names = app.compiled.qubits, items = app.circ.items;
  const rows = items.slice(0, 250).map((it) => {
    const wires = it.k === 'breakpoint' || it.k === 'flow' || it.k === 'assign' ? '' : ` on ${[...it.c.map((q) => `control ${names[q]}`), ...it.t.map((q) => names[q])].join(', ')}`;
    return `line ${it.ln}, column ${it.col + 1}: ${it.k === 'breakpoint' ? 'breakpoint' : it.l}${wires}${it.if ? ` if (${it.if})` : ''}`;
  });
  const s = app.compiled.stats;
  return `${names.length} qubits, ${s.lowered_ops} elementary gates, depth ${s.depth}. Statements as drawn:\n${rows.join('\n')}${app.circ.total > rows.length ? `\n… and ${app.circ.total - rows.length} more` : ''}`;
}

/** `[{cregs, count}]` as text, the most frequent first. */
export function describeCounts(results, total) {
  const rows = [...results].sort((a, b) => b.count - a.count);
  return rows.slice(0, 32).map((r) => `${Object.entries(r.cregs).map(([k, v]) => `${k} = ${v}`).join(', ') || '(nothing measured)'}: ${r.count} (${(100 * r.count / total).toFixed(1)} %)`).join('\n')
    + (rows.length > 32 ? `\n… and ${rows.length - 32} other results` : '');
}
function describeResults() {
  if (!app.runs.total) return 'The program has not run to the end since it was compiled.';
  return `${app.runs.total} complete run(s) since the last compilation. Registers as numbers:\n${describeCounts([...app.runs.seen.values()], app.runs.total)}`;
}

function describeSettings() {
  const val = (id) => $(id).value;
  return [`Backend: ${$('sel-backend').selectedOptions[0]?.textContent}${app.compiled?.auto ? ` (chose ${app.compiled.auto.backend}: ${app.compiled.auto.why})` : ''}`, `Gate fusion: ${val('eng-fusion')}`,
    `Noise: 1-qubit ${val('eng-n1')} %, 2-qubit ${val('eng-n2')} %, readout ${val('eng-nr')} %, decay ${val('eng-nd')} %`,
    `Memory limit: ${val('eng-ram')} GB`, `View: ${app.mode === 'lab' ? 'Lab' : 'Learn'}`].join('\n');
}

const EXERCISE_NOTE = 'For your eyes: do not reveal the reference solution unless the user clearly asks for the answer.';

/** name → what it is, whether it exists right now, and its text.
 *  `auto`: attached by itself while the user does not take it out. */
export const CONTEXTS = [
  { name: 'code', title: 'Code', about: 'The program in the editor', auto: true, there: () => !!main()?.text.trim(),
    text: () => `File ${main().name}. ${failed() ? 'It does NOT compile.' : 'It compiles.'}${app.project ? ` Project “${app.project}” of the user.` : ''}\n${clip(main().text, 60000)}` },
  { name: 'error', title: 'Error', about: 'What the compiler complains about', auto: true, there: failed, text: () => $('compile-info').textContent },
  { name: 'exercise', title: 'Exercise', about: 'The task, its hints and the last verdict', auto: true, there: () => !!exercise(),
    text: () => {
      const e = exercise(), verdict = $('ex-verdict');
      return [`Exercise “${e.title}” (${e.topic}). ${exerciseDone(e.id) ? 'Already solved.' : 'Not solved yet.'}`, `Task: ${e.task}`, `Hints: ${e.hints.join(' | ')}`,
        verdict.hidden ? '' : `Last verdict of the grader: ${[...verdict.children].map((c) => c.textContent).join('\n')}`, EXERCISE_NOTE, `Reference solution:\n${e.solution}`].filter(Boolean).join('\n');
    } },
  { name: 'lesson', title: 'Lesson', about: 'What this lesson is about, and the list of lessons', auto: true, there: () => !!lesson(),
    text: () => `Open lesson: ${lesson().title} (#${lesson().id})\n${lesson().card}\n\nAll the lessons:\n${app.examples.map((e) => `#${e.id} ${e.title}`).join('\n')}` },
  { name: 'selection', title: 'Selection', about: 'The text selected in the editor', there: () => !!selection(), text: () => `Selected in ${curDoc().name}:\n${clip(selection(), 20000)}` },
  { name: 'form', title: 'Form', about: 'The HTML of the program panel', there: () => forms().length > 0, text: () => forms().map((d) => `File ${d.name}:\n${clip(d.text, 40000)}`).join('\n\n') },
  { name: 'qubits', title: 'Qubits', about: 'The state of every qubit right now', there: () => !!app.compiled && !!app.frame, text: describeState },
  { name: 'circuit', title: 'Circuit', about: 'The gates, in order', there: () => !!app.circ, text: describeCircuit },
  { name: 'results', title: 'Results', about: 'What the runs measured', there: () => app.runs.total > 0, text: describeResults },
  { name: 'log', title: 'Log', about: 'The last messages of the log', there: () => $('log').children.length > 0,
    text: () => clip([...$('log').children].slice(-40).map((e) => `[${e.firstElementChild.textContent}] ${e.lastChild.textContent}`).join('\n'), 12000) },
  { name: 'settings', title: 'Settings', about: 'Backend, noise and engine options', there: () => true, text: describeSettings },
];
export const contextNamed = (name) => CONTEXTS.find((c) => c.name === name);
