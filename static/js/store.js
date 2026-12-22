// What the IDE remembers (projects, exercises, layout, view mode, finished lessons).
//
// It lives in a SQLite file on the server's side (see store.rs). The page
// arrives with a copy embedded, so reading is immediate; every change goes
// back as one small request. If the server does not answer, the change stays
// queued and is retried until it does. A change the server refuses does not
// hold up the others.
import { log } from './log.js';

const data = { projects: {}, settings: {}, exercises: {} };
const unsaved = new Map();   // "table/key" → { table, key, value } (value undefined = delete)
const told = new Set();      // refused changes the user already knows about
let sending = false, failed = false, leaving = false, timer = 0;

const url = ({ table, key }) => `/api/store/${table}/${encodeURIComponent(key)}`;
const request = (item) => (item.value === undefined
  ? { method: 'DELETE' }
  : { method: 'PUT', headers: { 'content-type': 'application/json' }, body: JSON.stringify(item.value) });

async function send(path, init) {
  const r = await fetch(path, init);
  const reply = await r.json().catch(() => ({ ok: false, error: r.status === 413 ? 'it is larger than 16 MB' : `the server answered ${r.status}` }));
  if (!reply.ok) throw Object.assign(new Error(reply.error), { refused: true });
}

async function flush() {
  if (sending) return;
  sending = true;
  clearTimeout(timer);
  try {
    for (let next; (next = [...unsaved].find(([, item]) => !item.refused));) {
      const [id, item] = next;
      try {
        await send(url(item), request(item));
      } catch (e) {
        if (!e.refused) throw e;
        item.refused = true;
        if (!told.has(id)) log('err', 'not saved', `“${item.key}” could not be stored: ${e.message}. It stays in this page: save a copy before closing it.`);
        told.add(id);
        continue;
      }
      told.delete(id);
      // It may have changed again while it was travelling.
      if (unsaved.get(id) === item) unsaved.delete(id);
    }
    if (failed) log('ok', 'saved', 'The server is back and your changes are stored.');
    failed = false;
    if (unsaved.size) timer = setTimeout(() => { for (const item of unsaved.values()) item.refused = false; flush(); }, 10000);
  } catch (e) {
    if (!failed) log('err', 'not saved', `Your last changes are not stored yet (${e.message}). They stay in this page and will be sent again.`);
    failed = true;
    timer = setTimeout(flush, 2000);
  }
  sending = false;
}

// The server returns object keys in alphabetical order, so compare without order.
const canonical = (v) => JSON.stringify(v, (_, x) => (x && typeof x === 'object' && !Array.isArray(x)
  ? Object.fromEntries(Object.entries(x).sort(([a], [b]) => (a < b ? -1 : 1))) : x));
const same = (a, b) => canonical(a) === canonical(b);

// ── The other tabs of this browser ──
// Each one has its own copy: without this, the last tab to save a project would
// undo what was written in the others.
const tabs = 'BroadcastChannel' in window ? new BroadcastChannel('oxid-qr2') : null;
/** `react(name, project)`: another tab saved a project (`undefined` if it deleted it). */
export function onOtherTab(react) {
  if (!tabs) return;
  tabs.onmessage = ({ data: { table, key, value, cleared } }) => {
    if (cleared) { leaving = true; location.reload(); return; }
    if (table !== 'projects' && key !== 'lessonsDone') return;   // each tab keeps its own layout
    if (value === undefined) delete data[table][key]; else data[table][key] = value;
    unsaved.delete(`${table}/${key}`);
    if (table === 'projects') react(key, value);
  };
}

function change(table, key, value) {
  if (leaving || same(data[table][key], value)) return;
  if (value === undefined) delete data[table][key]; else data[table][key] = value;
  unsaved.set(`${table}/${key}`, { table, key, value });
  tabs?.postMessage({ table, key, value });
  flush();
}

/** A copy: edit it and hand it back to `saveProjectData`. */
export const allProjects = () => structuredClone(data.projects);
export const saveProjectData = (name, project) => change('projects', name, structuredClone(project));
export const removeProjectData = (name) => change('projects', name, undefined);
export const allExercises = () => data.exercises;
export const saveExerciseData = (id, answer) => change('exercises', id, structuredClone(answer));
export const setting = (key, fallback) => (key in data.settings ? structuredClone(data.settings[key]) : fallback);
export const saveSetting = (key, value) => change('settings', key, structuredClone(value));

/** Empties one table (`projects`, `settings` or `exercises`) on the server and starts the page again. */
export async function clearTable(table) {
  for (const [id, item] of unsaved) if (item.table === table) unsaved.delete(id);
  while (sending) await new Promise((r) => setTimeout(r, 50));   // nothing may land after the reset
  await send(`/api/store/${table}`, { method: 'DELETE' });
  tabs?.postMessage({ cleared: table });
  leaving = true;
  location.hash = '';
  location.reload();
}
/** True once a reset is reloading the page: nothing on screen should be saved again. */
export const isLeaving = () => leaving;

// ── Versions before the server-side store kept all this in the browser ──
const OLD = { projects: 'oxid-qr2.projects.v1', layout: 'oxid-qr2.layout.v2', mode: 'oxid-qr2.mode', wrap: 'oxid-qr2.wrap', lessonsDone: 'oxid-qr2.lessons-done' };

/** Moves what an older version left in this browser to the server, once. */
async function adoptBrowserStorage() {
  const old = {};
  try {
    for (const [name, key] of Object.entries(OLD)) if (localStorage.getItem(key) !== null) old[name] = localStorage.getItem(key);
  } catch { return; }
  if (!Object.keys(old).length) return;
  const parse = (text) => { try { return JSON.parse(text); } catch { return undefined; } };
  const projects = Object.entries(parse(old.projects ?? '{}') ?? {}).filter(([, p]) => p && typeof p === 'object' && p.files);
  for (const [name, project] of projects) {
    let free = name;
    // Same name, different contents: keep both.
    for (let n = 1; free in data.projects && !same(data.projects[free], project); n++) free = `${name}_browser${n > 1 ? n : ''}`;
    saveProjectData(free, project);
  }
  const adopt = (key, value) => { if (value !== undefined && !(key in data.settings)) saveSetting(key, value); };
  if ('layout' in old) adopt('layout', parse(old.layout));
  if ('mode' in old) adopt('mode', old.mode);
  if ('wrap' in old) adopt('wrap', old.wrap === '1');
  if ('lessonsDone' in old) adopt('lessonsDone', parse(old.lessonsDone));
  // The browser copy goes away only when the server has everything.
  while (unsaved.size) await new Promise((r) => setTimeout(r, 200));
  for (const key of Object.values(OLD)) localStorage.removeItem(key);
  if (projects.length) log('info', 'projects', `${projects.length} project(s) moved from this browser to the server.`);
}

/** Reads the copy embedded in the page. Call it before anything else. */
export function initStore() {
  const embedded = JSON.parse(document.getElementById('store-data').textContent || '{}');
  Object.assign(data.projects, embedded.projects);
  Object.assign(data.settings, embedded.settings);
  Object.assign(data.exercises, embedded.exercises);
  if (embedded.error) log('err', 'storage', `Your projects could not be read: ${embedded.error}`);
  else adoptBrowserStorage();
  if (embedded.damaged?.length) log('err', 'storage', `These entries are damaged and could not be read: ${embedded.damaged.join(', ')}. The rest is fine.`);
}

/** The page is closing: send what is still queued, or ask before losing it. */
export function flushOnExit(ev) {
  for (const item of unsaved.values()) {
    const init = request(item);
    // Browsers let at most 64 KB outlive the page.
    if (failed || item.refused || (init.body?.length ?? 0) > 20000) { ev.preventDefault(); return; }
    fetch(url(item), { ...init, keepalive: true }).catch(() => {});
  }
}
