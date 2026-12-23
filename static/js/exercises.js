// Exercises: the task, the hints and the grader's verdict. The grading itself
// happens on the server (exercises.rs).
import { ask } from './ask.js';
import { $, app } from './state.js';
import { chooseEngine, recompile } from './engine.js';
import { paintNote } from './lesson_note.js';
import { isQasm, markLines, setSource, showDoc } from './editor.js';
import { say } from './log.js';
import { openEntry, refreshSelector, showNextLesson } from './projects.js';
import { allExercises, saveExerciseData } from './store.js';
import { setSpecMode } from './chrome.js';

const current = () => app.exercises.find((e) => e.id === app.exercise);
export const exerciseDone = (id) => !!allExercises()[id]?.done;
/** The answer in progress of an exercise, if it is not the starting code. */
const answerOf = (e) => { const kept = allExercises()[e.id]; return kept && kept.source !== (kept.from ?? e.source) && kept.source !== e.source ? kept : null; };
export const exerciseChanged = (e) => !!answerOf(e);
/** `from` is the starting code it was written on, which a later version may change. */
const keep = (e, done, source) => saveExerciseData(e.id, { done, source, from: app.docs[0].original });

/** Stores the answer being written, unless it is still the starting code. */
export function saveDraft() {
  const e = current();
  if (!e) return;
  const old = allExercises()[e.id], source = app.docs[0].text;
  if (old || source !== e.source) keep(e, !!old?.done, source);
  paintNote();
}
export function closeExercise() {
  app.exercise = null;
  $('exercise').hidden = true;
}

export function openExercise(id) {
  const e = app.exercises.find((x) => x.id === id);
  if (!e) return openEntry(app.examples[0].id);
  app.project = app.lesson = null;
  app.exercise = id;
  Dock.open('qubits');   // the task is written there
  showNextLesson(false);
  const answer = answerOf(e);
  setSource(`${id}.${isQasm(e.source) ? 'qasm' : 'qr2'}`, answer?.source ?? e.source);
  app.docs[0].original = answer?.from ?? e.source;
  app.news = app.docs[0].original === e.source ? null : { [app.docs[0].name]: e.source };
  paintNote();
  // Exercises are about the ideal case.
  chooseEngine();
  app.params = {};
  $('lesson-card').textContent = `${e.title}. ${e.task}`;
  $('log').innerHTML = '';
  say('', '');
  setSpecMode('state');
  refreshSelector(`e:${id}`);
  show(e);
  recompile();
}

function show(e) {
  const i = app.exercises.indexOf(e);
  const done = app.exercises.filter((x) => exerciseDone(x.id)).length;
  $('exercise').hidden = false;
  $('ex-topic').textContent = `${e.topic} · exercise ${i + 1} of ${app.exercises.length} · ${done} solved`;
  $('ex-title').textContent = e.title + (exerciseDone(e.id) ? '  ✓' : '');
  $('ex-task').textContent = e.task;
  $('ex-hints').innerHTML = '';
  $('ex-verdict').hidden = $('ex-solution').hidden = true;
  $('ex-solution').textContent = e.solution;
  $('btn-ex-solution').textContent = 'Show a solution';
  const next = app.exercises[i + 1];
  $('btn-ex-next').hidden = true;
  $('btn-ex-check').className = 'primary';
  $('btn-ex-next').textContent = next ? `Next: ${next.title} →` : 'Back to the first one';
  $('btn-ex-next').onclick = () => openEntry(`e:${(next || app.exercises[0]).id}`);
  hintButton(e);
}
function hintButton(e) {
  const seen = $('ex-hints').children.length;
  $('btn-ex-hint').disabled = seen === e.hints.length;
  $('btn-ex-hint').textContent = seen === e.hints.length ? 'No more hints' : `Hint ${seen + 1} of ${e.hints.length}`;
}

function verdict(kind, title, lines) {
  const box = $('ex-verdict');
  box.hidden = false;
  box.className = `ex-verdict ${kind}`;
  box.innerHTML = '';
  const b = document.createElement('b'); b.textContent = title;
  box.append(b);
  for (const text of lines) {
    const p = document.createElement(/^(expected|yours) /.test(text) ? 'code' : 'span');
    p.textContent = text;
    box.append(p);
  }
  box.scrollIntoView({ block: 'nearest' });
}

export async function checkExercise() {
  const e = current();
  if (!e) return;
  const button = $('btn-ex-check'), source = app.docs[0].text;
  button.disabled = true;
  try {
    const r = await fetch(`/api/exercises/${e.id}/check`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ source }) });
    const reply = await r.json().catch(() => ({ error: `the server answered ${r.status}` }));
    if (app.exercise !== e.id) return;            // another one was opened meanwhile
    if (!reply.ok) throw new Error(reply.error);
    const v = reply.value;
    if (v.passed) {
      keep(e, true, source);
      saveDraft();                                 // what was typed while it was being graded
      refreshSelector(`e:${e.id}`);
      const hints = [...$('ex-hints').children], solution = $('ex-solution').hidden;
      show(e);
      $('ex-hints').append(...hints);
      hintButton(e);
      showSolution(!solution);
      verdict('ok', '✓ Correct', [e.why]);
      // What comes next is the main thing now, in the same place as Check.
      $('btn-ex-next').hidden = false;
      $('btn-ex-check').className = '';
      if (document.activeElement === document.body || document.activeElement === button) $('btn-ex-next').focus();
      return;
    }
    verdict('no', v.message, v.details);
    if (v.line) {
      if (app.doc !== 0) showDoc(0);
      app.errorLine = v.line;
      markLines(true);
    }
  } catch (err) {
    verdict('no', 'The answer could not be checked.', [err.message]);
  } finally {
    button.disabled = false;
  }
}
function showSolution(on) {
  $('ex-solution').hidden = !on;
  $('btn-ex-solution').textContent = on ? 'Hide the solution' : 'Show a solution';
}

export function initExercises() {
  $('btn-ex-check').onclick = checkExercise;
  $('btn-ex-hint').onclick = () => {
    const e = current(), li = document.createElement('li');
    li.textContent = e.hints[$('ex-hints').children.length];
    $('ex-hints').append(li);
    hintButton(e);
  };
  $('btn-ex-solution').onclick = () => showSolution($('ex-solution').hidden);
  $('btn-ex-restart').onclick = startOver;
}
export async function startOver() {
  const e = current();
  if (app.docs[0].text !== e.source && !await ask({ title: 'Go back to the starting code?', text: 'What you wrote in this exercise is lost.', yes: 'Start over', danger: true })) return;
  if (app.exercise !== e.id) return;
  app.docs[0].text = app.docs[0].original = e.source;
  saveDraft();
  openExercise(e.id);
}
