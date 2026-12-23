// What was changed in each lesson, kept in this browser (localStorage).
//
// A draft is `{ files: { name: { text, original, local } }, fields: { panel: { field: value } } }`:
// only the files that were changed, each with the text it was changed from, and
// what was typed in the lesson's forms. The lessons themselves are never touched.
// Projects and the answers to the exercises live on the server: see store.js.
const PREFIX = 'oxid-qr2.lesson.';
const drafts = new Map();        // lesson id → draft
const waiting = new Set();       // the ones this browser could not store

/** Reads what is stored. `react(id)`: another tab changed the draft of that lesson. */
export function initDrafts(react) {
  const read = (key, text) => {
    const id = key.slice(PREFIX.length);
    let draft = null;
    try { draft = JSON.parse(text); } catch { /* damaged: as if it was not there */ }
    if (draft?.files && typeof draft.files === 'object') drafts.set(id, { files: draft.files, fields: draft.fields || {} });
    else drafts.delete(id);
    return id;
  };
  try {
    for (const key of Object.keys(localStorage)) if (key.startsWith(PREFIX)) read(key, localStorage.getItem(key));
  } catch { /* storage is off in this browser: `keepDraft` will say so */ }
  window.addEventListener('storage', (ev) => {
    if (ev.key?.startsWith(PREFIX)) react(read(ev.key, ev.newValue));
  });
}

function store(id) {
  const draft = drafts.get(id);
  try {
    if (draft) localStorage.setItem(PREFIX + id, JSON.stringify(draft));
    else localStorage.removeItem(PREFIX + id);
    waiting.delete(id);
  } catch {
    // Without a draft there is nothing to lose.
    if (draft) waiting.add(id); else waiting.delete(id);
  }
}

export const draftOf = (id) => drafts.get(id) || null;
/** Was the lesson itself changed? What is typed in its form does not count. */
export const isModified = (id) => Object.keys(drafts.get(id)?.files || {}).length > 0;
export function keepDraft(id, draft) {
  const empty = !draft || (!Object.keys(draft.files).length && !Object.keys(draft.fields).length);
  if (empty && !drafts.has(id)) return;
  if (!empty && !waiting.has(id) && JSON.stringify(drafts.get(id)) === JSON.stringify(draft)) return;
  if (empty) drafts.delete(id); else drafts.set(id, structuredClone(draft));
  store(id);
  // There may be room now for the ones that did not fit.
  for (const other of [...waiting]) if (other !== id) store(other);
}
/** Is there something that would be lost with this page? For one lesson, or for any. */
export const isUnsaved = (id) => (id === undefined ? waiting.size > 0 : waiting.has(id));
