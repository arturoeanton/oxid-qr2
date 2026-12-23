// The line above the editor about the changes to a lesson or an exercise: they
// could not be stored, or the original has changed since.
import { $, app } from './state.js';
import { recompile } from './engine.js';
import { showDoc } from './editor.js';
import { isUnsaved } from './drafts.js';
import { restoreOriginal, saveCopy, saveProject } from './projects.js';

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

/** What there is to say now: `[text, [button, action, main]…]`, or nothing. */
function note() {
  if (app.lesson && isUnsaved(app.lesson)) {
    return ['This browser has no room for your changes: they will be lost when you close this page. Save a copy, or restore lessons you changed and no longer need.', ['Save a copy', saveCopy, true]];
  }
  if (app.news) {
    return app.docs.some((d) => d.news)
      ? [`This is the new version of the ${what()}. Yours is still kept.`, ['Keep mine', keepMine, true], ['Use the new one', restoreOriginal]]
      : [`This ${what()} changed since you edited it.`, ['Keep mine', keepMine, true], ['See the new one', seeNews]];
  }
  return null;
}
export function paintNote() {
  const box = $('lesson-note'), say = note(), before = box.offsetHeight;
  box.hidden = !say;
  $('lesson-note-text').textContent = say?.[0] || '';
  const buttons = $('lesson-note-buttons');
  buttons.textContent = '';
  for (const [text, action, main] of say?.slice(1) || []) {
    const b = document.createElement('button');
    b.className = main ? 'mini primary' : 'mini';
    b.textContent = text;
    b.onclick = () => action();
    buttons.append(b);
  }
  // The line being written stays where it was.
  if (app.doc === 0 && document.activeElement === $('src')) $('editor').scrollTop += box.offsetHeight - before;
}
