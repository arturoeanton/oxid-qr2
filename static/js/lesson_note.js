// The line above the editor about the changes to a lesson or an exercise: where
// they are kept, that they could not be, or that the original has changed since.
import { $, app } from './state.js';
import { recompile } from './engine.js';
import { showDoc } from './editor.js';
import { isModified, isUnsaved } from './drafts.js';
import { exerciseChanged } from './exercises.js';
import { restoreOriginal, saveCopy, saveProject } from './projects.js';
import { saveSetting, setting } from './store.js';

const what = () => (app.exercise ? 'exercise' : 'lesson');

/** The new version of each changed file, in tabs that can be read next to one's own. */
function seeNews() {
  app.docs = app.docs.filter((d) => !d.news);
  const first = app.docs.length;
  for (const [name, text] of Object.entries(app.news)) app.docs.push({ kind: 'export', news: true, name: `new · ${name}`, text });
  showDoc(first);
  paintNote();
}
function keepMine() {
  for (const [name, text] of Object.entries(app.news)) {
    const doc = app.docs.find((d) => d.name === name);
    if (doc) doc.original = text;
  }
  app.news = null;
  app.docs = app.docs.filter((d) => !d.news);
  showDoc(Math.min(app.doc, app.docs.length - 1));
  saveProject();
  recompile();
  paintNote();
}

// Said once per lesson, until it is closed; and once for all the exercises, which are there to be written.
const place = () => (app.exercise ? 'exercises' : app.lesson);
const closed = () => setting('lessonNotes', []);
function close(where = place()) {
  if (!closed().includes(where)) saveSetting('lessonNotes', [...closed(), where]);
  paintNote();
}
async function copy() {
  const where = place();
  if (await saveCopy()) close(where);
}
const isEdited = () => (app.exercise ? exerciseChanged(app.exercises.find((e) => e.id === app.exercise)) : !!app.lesson && isModified(app.lesson));

/** What there is to say now: `[text, [button, action, main, title]…]`, or nothing. */
function note() {
  if (app.lesson && isUnsaved(app.lesson)) {
    return ['This browser has no room for your changes: they will be lost when you close this page. Save a copy, or restore lessons you changed and no longer need.', ['Save a copy', saveCopy, true]];
  }
  if (app.news) {
    return app.docs.some((d) => d.news)
      ? [`This is the new version of the ${what()}. Yours is still kept.`, ['Keep mine', keepMine, true], ['Use the new one', restoreOriginal]]
      : [`This ${what()} changed since you edited it.`, ['Keep mine', keepMine, true], ['See the new one', seeNews]];
  }
  if (isEdited() && !closed().includes(place())) {
    return [`You are editing ${app.exercise ? 'an exercise. Your answer is kept as you write it.' : 'a lesson. Your changes stay in this browser.'} Save a copy to keep it as your own project.`,
      ['Save a copy', copy], ['✕', () => close(), false, `Close: it is not shown again in ${app.exercise ? 'the exercises' : 'this lesson'}`]];
  }
  return null;
}
let shown = '';
export function paintNote() {
  const box = $('lesson-note'), say = note(), before = box.offsetHeight, key = JSON.stringify([place(), say]);
  if (key === shown) return;
  shown = key;
  box.hidden = !say;
  box.classList.toggle('info', !!say && isEdited() && !app.news && !isUnsaved(app.lesson));
  $('lesson-note-text').textContent = say?.[0] || '';
  const buttons = $('lesson-note-buttons');
  buttons.textContent = '';
  for (const [text, action, main, title] of say?.slice(1) || []) {
    const b = document.createElement('button');
    b.className = main ? 'mini primary' : 'mini';
    b.textContent = text;
    if (title) { b.title = title; b.setAttribute('aria-label', title); }
    b.onclick = () => action();
    buttons.append(b);
  }
  // The line being written stays where it was.
  if (app.doc === 0 && document.activeElement === $('src')) $('editor').scrollTop += box.offsetHeight - before;
}
