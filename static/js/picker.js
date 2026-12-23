// The picker: every lesson, exercise and project as a card, with a search box.
//
// The focus starts in the box. From there ↓ goes to the cards, the arrows move
// between them as they are laid out, and typing goes back to the box. Enter in
// the box opens the best match, which is the highlighted one.
import { $, app } from './state.js';
import { entries, openEntry, saveProject } from './projects.js';
import { matches, wordsOf, fold } from './search.js';

const SECTIONS = [['lesson', 'Lessons'], ['exercise', 'Exercises'], ['project', 'Your projects']];
let only = '';      // the section shown, or '' for all of them
let best = null;    // the card that Enter opens from the box

const el = (tag, cls, text) => {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text != null) e.textContent = text;
  return e;
};

/** How well an entry answers: 0 is its number, 1 its title, 2 the rest; `null`, not at all. */
function rank(entry, words) {
  if (!words.length) return 0;
  if (words.length === 1 && fold(entry.number) === words[0]) return 0;
  if (matches(words, `${entry.number} ${entry.title}`)) return 1;
  return matches(words, `${entry.number} ${entry.title} ${entry.summary} ${entry.topic}`) ? 2 : null;
}

function cardOf(entry) {
  const card = el('button', 'pick-card');
  card.type = 'button';
  card.dataset.entry = entry.value;
  const head = el('span', 'pick-head');
  if (entry.number) head.append(el('span', 'pick-num', entry.number));
  head.append(el('span', 'pick-title', entry.title));
  card.append(head, el('span', 'pick-sum', entry.summary));
  const marks = el('span', 'pick-marks');
  if (entry.value === app.entry) {
    card.setAttribute('aria-current', 'true');
    marks.append(el('span', 'pick-mark now', 'Open now'));
  }
  if (entry.done) marks.append(el('span', 'pick-mark done', '✓ Done'));
  for (const [text, why, cls] of entry.marks) {
    const mark = el('span', cls ? `pick-mark ${cls}` : 'pick-mark', text);
    if (why) mark.title = why;
    marks.append(mark);
  }
  if (marks.childElementCount) card.append(marks);
  card.onclick = () => choose(entry.value);
  return card;
}

function draw() {
  const words = wordsOf($('pick-input').value), out = $('pick-list');
  const found = entries().map((entry) => ({ entry, at: rank(entry, words) })).filter((x) => x.at != null);
  for (const b of $('pick-sections').children) {
    const n = b.dataset.section ? found.filter((x) => x.entry.section === b.dataset.section).length : found.length;
    b.querySelector('i').textContent = n;
    b.classList.toggle('active', b.dataset.section === only);
    b.setAttribute('aria-pressed', String(b.dataset.section === only));
  }
  out.textContent = '';
  best = null;
  let shown = 0, bestAt = 9;
  for (const [section, title] of SECTIONS) {
    if (only && only !== section) continue;
    // Within a section the best answers go first; without a search, the usual order.
    const here = found.filter((x) => x.entry.section === section).sort((a, b) => a.at - b.at);
    const mine = section === 'project';
    if (!here.length && (words.length || !mine)) continue;
    const box = el('section', 'pick-section');
    box.setAttribute('aria-label', title);
    const head = el('div', 'pick-section-head');
    head.append(el('h3', '', title));
    if (mine) {
      const add = el('button', 'mini', 'New project…');
      add.id = 'pick-new';
      add.onclick = () => { closePicker(); $('btn-new').click(); };
      head.append(add);
    }
    box.append(head);
    if (!here.length) box.append(el('p', 'pick-none', 'None yet. A project is a program of your own, saved as you type. To start from a lesson, open it and choose Menu ▾ → Save a copy…'));
    // Exercises come by topic, unless a search has put them in another order.
    const topics = words.length ? [''] : [...new Set(here.map((x) => x.entry.topic))];
    for (const topic of topics) {
      if (topic) box.append(el('h4', '', topic));
      const grid = el('div', 'pick-grid');
      for (const { entry, at } of here) {
        if (topics[0] && entry.topic !== topic) continue;
        const card = cardOf(entry);
        if (words.length && at < bestAt) { bestAt = at; best = card; }
        grid.append(card);
        shown++;
      }
      if (grid.childElementCount) box.append(grid);
    }
    out.append(box);
  }
  best?.classList.add('best');
  if (!shown && (words.length || only !== 'project')) out.append(el('p', 'pick-none', words.length ? `Nothing matches “${$('pick-input').value.trim()}”. Try a topic (“grover”, “rsa”, “noise”) or a lesson's number.` : 'Nothing here.'));
  $('pick-count').textContent = words.length ? `${shown} match${shown === 1 ? '' : 'es'}` : '';
}

function choose(value) {
  closePicker();
  if (value !== app.entry) openEntry(value);
}

export function openPicker(section = '') {
  only = section;
  saveProject();   // what was just typed counts
  $('pick-input').value = '';
  $('picker').hidden = false;
  draw();
  $('pick-list').scrollTop = 0;
  $('pick-list').querySelector('[aria-current]')?.scrollIntoView({ block: 'center' });
  $('pick-input').focus();
}
export const closePicker = () => { $('picker').hidden = true; };
/** Something in the lists changed: another tab saved a project, for example. */
export const redrawPicker = () => { if (!$('picker').hidden) draw(); };

/** The card next to `from` in the direction of the arrow, as they are on screen. */
function neighbour(from, key) {
  const cards = [...$('pick-list').querySelectorAll('.pick-card')], i = cards.indexOf(from);
  if (key === 'ArrowLeft') return cards[i - 1];
  if (key === 'ArrowRight') return cards[i + 1];
  const at = from.getBoundingClientRect(), down = key === 'ArrowDown', middle = at.left + at.width / 2;
  const away = (c) => { const r = c.getBoundingClientRect(); return [down ? r.top - at.top : at.top - r.top, Math.abs(r.left + r.width / 2 - middle)]; };
  let next = null, near = [Infinity, Infinity];
  for (const c of cards) {
    const d = away(c);
    if (d[0] > 4 && (d[0] < near[0] - 4 || (d[0] < near[0] + 4 && d[1] < near[1]))) { next = c; near = d; }
  }
  return next;
}

function onKey(ev) {
  const input = $('pick-input'), card = ev.target.closest('.pick-card');
  const go = (e) => { ev.preventDefault(); e.focus(); e.scrollIntoView({ block: 'nearest' }); };
  if (ev.key === 'Escape') { ev.stopPropagation(); return closePicker(); }
  if (ev.target === input) {
    if (ev.key === 'Enter' && !ev.isComposing) { ev.preventDefault(); if (best) choose(best.dataset.entry); }
    else if (ev.key === 'ArrowDown') {
      const first = best || $('pick-list').querySelector('[aria-current]') || $('pick-list').querySelector('.pick-card');
      if (first) go(first);
    }
    return;
  }
  if (!card) return;
  if (ev.key.startsWith('Arrow')) {
    const next = neighbour(card, ev.key);
    if (next) go(next);
    else { ev.preventDefault(); if (ev.key === 'ArrowUp') input.focus(); }
  } else if (ev.key === 'Home' || ev.key === 'End') {
    const cards = $('pick-list').querySelectorAll('.pick-card');
    go(cards[ev.key === 'Home' ? 0 : cards.length - 1]);
  } else if (ev.key === 'Backspace' || (ev.key.length === 1 && ev.key !== ' ' && !ev.ctrlKey && !ev.metaKey && !ev.altKey)) {
    input.focus();   // the key itself is then typed in the box
  }
}

export function initPicker() {
  const tabs = $('pick-sections');
  for (const [section, title] of [['', 'All'], ...SECTIONS]) {
    const b = el('button', '', `${title} `);
    b.dataset.section = section;
    b.append(el('i'));
    b.onclick = () => { only = section; draw(); $('pick-list').scrollTop = 0; };
    tabs.append(b);
  }
  for (const [id, section] of [['btn-choose', ''], ['btn-exercises', 'exercise'], ['btn-projects', 'project']]) $(id).onclick = () => openPicker(section);
  $('btn-pick-close').onclick = closePicker;
  $('pick-input').oninput = () => { draw(); $('pick-list').scrollTop = 0; };
  $('picker').addEventListener('keydown', onKey);
  $('picker').onclick = (ev) => { if (ev.target === $('picker')) closePicker(); };
}
