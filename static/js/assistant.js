// The assistant: a chat at the right of the lab that sees what the user sees.
//
// One answer is a loop: the model speaks and may ask for tools; the tools run
// here (assistant_tools.js), their results go back, and so on until it has
// nothing else to do. The server (ai.rs) only talks to the provider.
import { ask } from './ask.js';
import { $, app } from './state.js';
import { recompile } from './engine.js';
import { send } from './session.js';
import { openEntry, whatIsOpen } from './projects.js';
import { saveSetting, setting } from './store.js';
import { markdown } from './markdown.js';
import { CONTEXTS, contextNamed } from './assistant_context.js';
import { dropFile, hideRing, lineDiff, runTool, setFile, toolLabel, toolSpecs, useCode } from './assistant_tools.js';
import { account, activeModels, ai, changeModel, closeAiSettings, initAiSettings, modelPicker, openAiSettings, providerName } from './assistant_settings.js';

const MAX_ROUNDS = 16;
const CHAT_KEY = 'oxid-qr2.chat.v1';

// history: what the model has seen (it only grows). turns: what is on screen.
const chat = { history: [], turns: [], sent: {}, off: new Set(), extra: new Set(), busy: null };

const make = (tag, cls, text) => {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text != null) e.textContent = text;
  return e;
};
const button = (cls, text, title, onclick) => { const b = make('button', cls, text); b.type = 'button'; if (title) b.title = title; b.onclick = onclick; return b; };

// ── Keeping the conversation while the tab lives ───────────────────────
function store() {
  try {
    sessionStorage.setItem(CHAT_KEY, JSON.stringify({ history: chat.history, turns: chat.turns, sent: chat.sent }));
  } catch { try { sessionStorage.removeItem(CHAT_KEY); } catch { /* storage switched off */ } }
}
function restore() {
  try { Object.assign(chat, JSON.parse(sessionStorage.getItem(CHAT_KEY) || '{}')); } catch { /* start empty */ }
}

// ── Drawing ────────────────────────────────────────────────────────────
const list = () => $('ai-chat');
const nearEnd = () => list().scrollHeight - list().scrollTop - list().clientHeight < 60;
const toEnd = () => { list().scrollTop = list().scrollHeight; };

function codeBlock(lang, text, closed) {
  const box = make('div', 'ai-code'), bar = make('div', 'ai-code-bar');
  bar.append(make('span', '', lang || 'text'));
  const copy = button('', 'Copy', 'Copy the code', async () => { await navigator.clipboard.writeText(text).catch(() => {}); copy.textContent = 'Copied'; setTimeout(() => { copy.textContent = 'Copy'; }, 1500); });
  bar.append(copy);
  const whole = lang === 'html' ? /<\w/.test(text) : ['qr2', 'qasm', 'openqasm', ''].includes(lang) && /^\s*(qreg|OPENQASM|qubit)\b/m.test(text);
  if (closed && whole) bar.append(button('', 'Use this', lang === 'html' ? 'Put it in the form of the program' : 'Replace the program with this one', () => {
    const turn = { who: 'ai', parts: [] };
    for (const change of useCode(lang, text)) recordChange(turn, change);
    recompile();
    chat.turns.push(turn);
    store(); draw(); toEnd();
  }));
  box.append(bar, make('pre', '', text));
  return box;
}
const prose = (text) => markdown(text, { code: codeBlock, onLesson: (id) => { if (app.examples.some((e) => e.id === id) || app.exercises.some((e) => `e:${e.id}` === id)) openEntry(id); } });

/** Remembers a change to a file; several in one turn become a single card. */
function recordChange(turn, { name, before, after, created }) {
  const old = turn.parts.find((p) => p.type === 'change' && p.file === name && !p.state && p.after === before && p.where === whatIsOpen());
  if (old) old.after = after;
  else turn.parts.push({ type: 'change', file: name, before, after, created: !!created, where: whatIsOpen() });
}

function changeCard(part) {
  const box = make('div', `ai-change ${part.state || ''}`), head = make('div', 'ai-change-head');
  const diff = lineDiff(part.before, part.after);
  const plus = diff.filter((l) => l.kind === '+').length, minus = diff.filter((l) => l.kind === '-').length;
  head.append(make('b', '', part.file), make('span', 'plus', `+${plus}`), make('span', 'minus', `−${minus}`));
  if (part.state) head.append(make('span', 'ai-state', part.state === 'undone' ? 'undone' : 'kept'));
  else {
    const settle = (state) => { part.state = state; store(); draw(); };
    head.append(button('', 'Undo', 'Put the file back as it was', async () => {
      if (part.where && part.where !== whatIsOpen()) return ask({ title: 'This change is in another program', text: `It was made in “${part.where}”. Open it to undo the change.`, no: null });
      const doc = app.docs.find((d) => d.name === part.file);
      if (!doc) return settle('undone');
      if (doc.text !== part.after && !await ask({ title: 'Undo anyway?', text: `“${part.file}” changed after this edit. The later changes are lost too.`, yes: 'Undo', danger: true })) return;
      if (part.created) dropFile(part.file); else setFile(part.file, part.before);
      recompile();
      // The model must know that its change is no longer there.
      chat.undone = [...(chat.undone || []), part.file];
      settle('undone');
    }), button('primary', 'Keep', 'Accept the change', () => settle('kept')));
  }
  const body = make('div', 'ai-diff');
  body.tabIndex = 0;
  body.setAttribute('role', 'region');
  body.setAttribute('aria-label', `Changes in ${part.file}`);
  let gap = false;
  diff.forEach((l, i) => {
    const close = diff.slice(Math.max(0, i - 2), i + 3).some((x) => x.kind !== ' ');
    if (!close) { if (!gap && diff.length > 5) body.append(make('div', 'gap', '⋯')); gap = true; return; }
    gap = false;
    body.append(make('div', { '+': 'add', '-': 'del', ' ': '' }[l.kind], `${l.kind === '-' ? '−' : l.kind} ${l.text}`));
  });
  box.append(head, body);
  return box;
}

function drawPart(part, live) {
  switch (part.type) {
    case 'text': { const d = make('div', 'ai-text'); d.append(prose(part.text)); return d; }
    case 'thinking': {
      const d = make('details', 'ai-thinking');
      d.append(make('summary', live ? 'live' : '', live ? 'Thinking…' : 'Thought about it'), make('div', '', part.text));
      return part.text.trim() || live ? d : null;
    }
    case 'tool': {
      const d = make(part.result ? 'details' : 'div', `ai-tool ${part.failed ? 'failed' : part.result ? 'done' : 'live'}`);
      const line = make(part.result ? 'summary' : 'span', '', part.label);
      d.append(line);
      if (part.result) d.append(make('pre', '', part.result));
      return d;
    }
    case 'change': return changeCard(part);
    case 'notice': return make('p', 'ai-notice', part.text);
    case 'error': {
      const d = make('div', 'ai-error');
      d.setAttribute('role', 'alert');
      d.append(make('p', '', part.text));
      if (!chat.busy && chat.turns.at(-1)?.parts?.at(-1) === part) {
        const row = make('div', 'ai-row');
        row.append(button('', 'Try again', '', () => { chat.turns.at(-1).parts.pop(); converse(chat.turns.at(-1)); }), button('', 'AI settings', '', openAiSettings));
        d.append(row);
      }
      return d;
    }
  }
  return null;
}

function drawTurn(turn, live) {
  const box = make('div', `ai-turn ${turn.who}`);
  if (turn.who === 'user') {
    box.append(make('div', 'ai-bubble', turn.text));
    if (turn.chips?.length) box.append(make('small', '', turn.chips.map((c) => `@${c}`).join('  ')));
    return box;
  }
  turn.parts.forEach((p, i) => { const e = drawPart(p, live && i === turn.parts.length - 1); if (e) box.append(e); });
  const last = turn.parts.at(-1);
  if (live && (!last || (last.type === 'tool' && last.result) || last.type === 'change')) box.append(make('div', 'ai-wait', 'Thinking…'));
  return box;
}

function draw() {
  const box = list();
  box.innerHTML = '';
  if (!chat.turns.length) box.append(welcome());
  for (const t of chat.turns) box.append(drawTurn(t, !!chat.busy && t === chat.turns.at(-1)));
  $('ai-new').disabled = !chat.turns.length;
}
/** While an answer arrives only its own turn is redrawn, once per frame. */
let frame = 0;
function drawLive() {
  if (frame) return;
  frame = requestAnimationFrame(() => {
    frame = 0;
    if (!chat.turns.length) return;
    const stick = nearEnd(), open = [...(list().lastElementChild?.querySelectorAll('details') || [])].map((d) => d.open);
    const fresh = drawTurn(chat.turns.at(-1), !!chat.busy);
    [...fresh.querySelectorAll('details')].forEach((d, i) => { d.open = !!open[i]; });
    list().lastElementChild?.replaceWith(fresh);
    if (stick) toEnd();
  });
}

function suggestions() {
  if (!$('exercise').hidden) return ['Give me a hint, but not the answer', 'Explain what this exercise asks', 'What is wrong with my answer?', 'Which lesson should I review first?'];
  if ($('compile-info').classList.contains('err')) return ['Fix the error', 'Explain this error', 'Show me an example of the right syntax'];
  if (app.lesson) return ['Explain this lesson in simple words', 'Walk me through it, step by step', 'Make a form to play with this program', 'What should I try changing?'];
  return ['Explain what this program does', 'Add comments to the code', 'Make a form for this program', 'Can it be done with fewer gates?'];
}
function welcome() {
  const box = make('div', 'ai-welcome');
  if (!ai.status?.ready) {
    box.append(make('h4', '', 'An expert at your side'),
      make('p', '', 'Ask about the lesson or the exercise you have open, get help with an error, or ask for a change: the assistant sees your program and can edit it, run it and build its form. You review every change.'),
      button('primary', 'Connect a model', '', openAiSettings),
      make('p', 'ibm-muted', 'It works with Ollama (on this computer or in its cloud), with any OpenAI-compatible service and with the Anthropic API.'));
    return box;
  }
  box.append(make('h4', '', 'What are we working on?'), make('p', '', 'I can see your program. Type @ to show me something else.'));
  for (const text of suggestions()) box.append(button('ai-suggest', text, '', () => submit(text)));
  return box;
}

// ── Context chips and the @ menu ───────────────────────────────────────
const attached = () => CONTEXTS.filter((c) => c.there() && (chat.extra.has(c.name) || (c.auto && !chat.off.has(c.name))));
let chipsShown = '';
function drawChips() {
  const now = attached().map((c) => c.name), key = now.join();
  if (key === chipsShown) return;
  chipsShown = key;
  const box = $('ai-chips');
  box.innerHTML = '';
  for (const name of now) {
    const c = contextNamed(name), chip = make('span', 'ai-chip', `@${c.title}`);
    chip.title = c.about;
    const x = button('', '✕', `Do not send: ${c.title}`, () => { chat.extra.delete(name); chat.off.add(name); drawChips(); $('ai-input').focus(); });
    x.setAttribute('aria-label', x.title);
    chip.append(x);
    box.append(chip);
  }
}
const at = { items: [], cur: 0, start: -1 };
function atMenu() {
  const input = $('ai-input'), menu = $('ai-at');
  const m = /(^|\s)@([\w-]*)$/.exec(input.value.slice(0, input.selectionStart));
  if (!m) { menu.hidden = true; input.removeAttribute('aria-activedescendant'); return; }
  at.start = input.selectionStart - m[2].length - 1;
  const word = m[2].toLowerCase(), on = new Set(attached());
  at.items = CONTEXTS.filter((c) => c.name.startsWith(word) || c.title.toLowerCase().startsWith(word));
  at.items.sort((a, b) => b.there() - a.there());
  at.cur = Math.max(0, Math.min(at.cur, at.items.length - 1));
  menu.innerHTML = '';
  at.items.forEach((c, i) => {
    const b = button('', '', '', () => pickAt(i));
    b.id = `ai-at-${i}`; b.tabIndex = -1;
    b.setAttribute('role', 'option');
    b.setAttribute('aria-selected', String(i === at.cur));
    b.disabled = !c.there();
    b.append(make('b', '', c.title), make('span', '', c.there() ? c.about : `${c.about} (nothing yet)`));
    if (on.has(c)) b.append(make('i', '', '✓'));
    b.onmousedown = (ev) => ev.preventDefault();
    menu.append(b);
  });
  menu.hidden = !at.items.length;
  menu.children[at.cur]?.scrollIntoView({ block: 'nearest' });
  if (!menu.hidden) input.setAttribute('aria-activedescendant', `ai-at-${at.cur}`);
}
function pickAt(i) {
  const c = at.items[i], input = $('ai-input');
  if (!c?.there()) return;
  input.setRangeText('', at.start, input.selectionStart, 'end');
  chat.extra.add(c.name); chat.off.delete(c.name);
  at.cur = 0;
  $('ai-at').hidden = true;
  drawChips();
  input.focus();
}

// ── The conversation ───────────────────────────────────────────────────
/** The message as the model reads it: the attached context, then the words. */
function compose(text) {
  const blocks = [], used = [];
  for (const c of attached()) {
    let content;
    try { content = c.text(); } catch (e) { content = `(could not be read: ${e.message})`; }
    used.push(c.title);
    if (chat.sent[c.name] === content) blocks.push(`<context name="${c.name}">Unchanged since it was last sent.</context>`);
    else blocks.push(`<context name="${c.name}">\n${content}\n</context>`);
    chat.sent[c.name] = content;
  }
  if (chat.undone?.length) blocks.unshift(`<context name="note">The user undid your changes to: ${[...new Set(chat.undone)].join(', ')}.</context>`);
  chat.undone = [];
  // One-off attachments go with one message.
  chat.extra.clear();
  return { content: `${blocks.join('\n')}\n\n${text}`, used };
}

/** Asks for one turn and applies its events to `turn`. Returns `done`. */
async function askModel(turn, signal) {
  const r = await fetch('/api/ai/chat', { method: 'POST', signal, headers: { 'content-type': 'application/json' }, body: JSON.stringify({ messages: chat.history, tools: toolSpecs }) });
  if (!r.ok) throw new Error(r.status === 413 ? 'The conversation is too long. Start a new chat.' : `The server answered ${r.status}.`);
  const reader = r.body.pipeThrough(new TextDecoderStream()).getReader();
  let rest = '', done = null;
  const add = (type, text) => {
    const last = turn.parts.at(-1);
    if (last?.type === type) last.text += text; else turn.parts.push({ type, text });
  };
  for (;;) {
    const { value, done: end } = await reader.read();
    if (end) break;
    rest += value;
    const lines = rest.split('\n');
    rest = lines.pop();
    for (const line of lines) {
      const ev = JSON.parse(line);
      if (ev.type === 'text' || ev.type === 'thinking') add(ev.type, ev.text);
      else if (ev.type === 'tool_start') turn.parts.push({ type: 'tool', name: ev.name, label: `${toolLabel(ev.name)}…` });
      else if (ev.type === 'notice') { if (!chat.warned) turn.parts.push({ type: 'notice', text: ev.text }); chat.warned = true; }
      else if (ev.type === 'error') throw new Error(ev.text);
      else if (ev.type === 'done') done = ev;
    }
    drawLive();
  }
  if (!done) throw new Error('The answer was cut off before the end. Try again.');
  return done;
}

async function converse(turn) {
  const stop = new AbortController(), history = chat.history, opened = app.opened;
  chat.busy = stop;
  $('ai-send').hidden = true; $('ai-stop').hidden = false;
  $('ai-chat').setAttribute('aria-busy', 'true');
  draw(); toEnd();
  // Every round must start from the parts that are already settled.
  let settled = turn.parts.length;
  const said = () => turn.parts.slice(settled).filter((p) => p.type === 'text').map((p) => p.text).join('\n');
  try {
    for (let round = 0; ; round++) {
      if (round === MAX_ROUNDS) { turn.parts.push({ type: 'notice', text: `Stopped after ${MAX_ROUNDS} steps. Write “go on” to continue.` }); break; }
      settled = turn.parts.length;
      const done = await askModel(turn, stop.signal);
      if (done.reason === 'refusal') {
        history.length = turn.from;
        chat.sent = {};
        turn.parts.push({ type: 'notice', text: 'The model declined to answer this. Try asking in another way.' });
        break;
      }
      const message = { role: 'assistant', content: said(), raw: done.raw };
      if (done.tool_calls.length) message.tool_calls = done.tool_calls.map(({ id, name, args }) => ({ id, name, args }));
      if (message.content || message.tool_calls) history.push(message);
      if (!done.tool_calls.length) {
        if (done.reason === 'length') turn.parts.push({ type: 'notice', text: 'The answer reached the length limit of the model. Write “go on” to continue.' });
        else if (!message.content) turn.parts.push({ type: 'notice', text: 'The model finished without saying anything. Try again, or choose another model.' });
        break;
      }
      const lines = turn.parts.slice(settled).filter((p) => p.type === 'tool');
      for (const [i, call] of done.tool_calls.entries()) {
        const part = lines[i] || { type: 'tool' };
        if (!lines[i]) turn.parts.push(part);
        part.label = `${toolLabel(call.name, call.args)}…`;
        drawLive();
        const result = stop.signal.aborted ? { content: 'Not run: the user stopped the answer.', failed: true }
          : done.reason === 'length' ? { content: 'Not run: the call was cut off at the length limit. Do it in smaller parts.', failed: true }
          : opened !== app.opened ? { content: 'Not run: the user has opened another program meanwhile. Stop here and tell them.', failed: true }
          : await runTool(call, { changed: (c) => recordChange(turn, c) });
        Object.assign(part, { label: toolLabel(call.name, call.args), result: result.content, failed: result.failed });
        history.push({ role: 'tool', id: call.id, name: call.name, content: result.content, failed: result.failed });
        drawLive();
      }
      // What the assistant wrote is what it last saw: no need to send it again.
      store();
      if (stop.signal.aborted) throw new DOMException('', 'AbortError');
    }
  } catch (e) {
    turn.parts = turn.parts.filter((p) => p.type !== 'tool' || p.result);
    if (e.name === 'AbortError') {
      const text = said();
      if (text && history.at(-1)?.role !== 'assistant') history.push({ role: 'assistant', content: text });
      turn.parts.push({ type: 'notice', text: 'Stopped.' });
    } else {
      turn.parts = [...turn.parts.slice(0, settled), ...turn.parts.slice(settled).filter((p) => p.type === 'change')];
      turn.parts.push({ type: 'error', text: e instanceof TypeError ? 'The simulator (oxid-qr2d) is not answering. Check that it is still running.' : e.message });
    }
  }
  if (chat.busy !== stop) return;   // a new chat was started meanwhile
  chat.busy = null;
  $('ai-send').hidden = false; $('ai-stop').hidden = true;
  $('ai-chat').setAttribute('aria-busy', 'false');
  const stick = nearEnd();
  cancelAnimationFrame(frame); frame = 0;
  draw();
  if (stick) toEnd();
  store();
  // Read out once, complete, instead of word by word.
  const answer = turn.parts.filter((p) => ['text', 'error', 'notice'].includes(p.type)).at(-1);
  if (answer) $('ai-said').textContent = answer.text.slice(0, 1500);
}

export function submit(text) {
  text = text.trim();
  if (!text || chat.busy) return;
  setOpen(true);
  if (!ai.status?.ready) { $('ai-input').value = text; return openAiSettings(); }
  hideRing();
  const from = chat.history.length, { content, used } = compose(text);
  chat.history.push({ role: 'user', content });
  chat.turns.push({ who: 'user', text, chips: used }, { who: 'ai', parts: [], from });
  $('ai-input').value = '';
  grow(); drawChips();
  converse(chat.turns.at(-1));
}

/** Stops the model, and the runs it asked for. */
function stopAnswer() {
  chat.busy?.abort();
  send({ cmd: 'pause' });
}
function newChat() {
  if (chat.busy) {
    stopAnswer();
    chat.busy = null;
    $('ai-send').hidden = false; $('ai-stop').hidden = true;
    $('ai-chat').setAttribute('aria-busy', 'false');
  }
  Object.assign(chat, { history: [], turns: [], sent: {}, off: new Set(), extra: new Set(), undone: [], warned: false });
  store(); draw(); drawChips();
  $('ai-input').focus();
}

// ── The column ─────────────────────────────────────────────────────────
const isOpen = () => !$('ai').hidden;
function setOpen(on, focus = false) {
  if (on !== isOpen()) {
    $('ai').hidden = $('ai-split').hidden = !on;
    $('btn-ai').setAttribute('aria-expanded', String(on));
    $('btn-ai').classList.toggle('active', on);
    saveSetting('assistantOpen', on);
    if (on) { draw(); drawChips(); grow(); toEnd(); } else { hideRing(); if (focus) $('btn-ai').focus(); }
  }
  if (on && focus) $('ai-input').focus();
}
const setWidth = (px) => $('ai').style.setProperty('--ai-width', `${Math.round(Math.max(300, Math.min(px, innerWidth * 0.6)))}px`);
function grow() {
  const t = $('ai-input');
  t.style.height = 'auto';
  t.style.height = `${Math.min(t.scrollHeight + 2, 180)}px`;
}

function initSplit() {
  const bar = $('ai-split');
  const save = () => saveSetting('assistantWidth', $('ai').offsetWidth);
  bar.onpointerdown = (ev) => {
    ev.preventDefault();
    bar.setPointerCapture(ev.pointerId);
    bar.classList.add('active');
    bar.onpointermove = (m) => setWidth(innerWidth - m.clientX - 10);
    bar.onpointerup = bar.onpointercancel = () => { bar.onpointermove = null; bar.classList.remove('active'); save(); };
  };
  bar.onkeydown = (ev) => {
    const step = { ArrowLeft: 24, ArrowRight: -24 }[ev.key];
    if (step) { ev.preventDefault(); setWidth($('ai').offsetWidth + step); save(); }
  };
}

function initModelSwitch() {
  const box = $('ai-switch'), input = $('ai-switch-input'), note = $('ai-switch-note'), opener = $('ai-model-btn');
  let names = [];
  const close = () => { box.hidden = true; opener.setAttribute('aria-expanded', 'false'); };
  const picker = modelPicker(input, $('ai-switch-list'), {
    names: () => names,
    chosen: async (model) => { try { await changeModel(model); close(); $('ai-input').focus(); } catch (e) { note.textContent = e.message; } },
  });
  opener.onclick = async () => {
    if (!box.hidden) return close();
    if (!ai.status?.ready) return openAiSettings();
    box.hidden = false; opener.setAttribute('aria-expanded', 'true');
    input.value = account().model;
    note.textContent = `Asking ${providerName(ai.status.active)} for its models…`;
    input.focus();
    try { names = await activeModels(true); note.textContent = `${names.length} models from ${providerName(ai.status.active)}`; picker.refresh(); } catch (e) { note.textContent = e.message; }
  };
  box.addEventListener('keydown', (ev) => { if (ev.key === 'Escape') { ev.stopPropagation(); close(); opener.focus(); } });
  document.addEventListener('pointerdown', (ev) => { if (!box.hidden && !box.contains(ev.target) && !opener.contains(ev.target)) close(); });
  $('ai-switch-settings').onclick = () => { close(); openAiSettings(); };
}

function onStatus() {
  const ready = !!ai.status?.ready;
  $('ai-model-btn').textContent = ready ? account().model : 'Choose a model';
  $('ai-model-btn').title = ready ? `${providerName(ai.status.active)} · ${account().base_url}. Click to change the model.` : 'Connect a model';
  $('btn-ex-ai').hidden = !ready;
  watchError();
  if (isOpen() && !chat.busy) draw();
}
const watchError = () => { $('btn-ai-fix').hidden = !ai.status?.ready || !$('compile-info').classList.contains('err'); };

export function initAssistant() {
  restore();
  for (const t of chat.turns) if (t.who === 'ai') t.parts = t.parts.filter((p) => p.type !== 'tool' || p.result);
  ai.onChange = onStatus;
  // Another account may choose another simulator.
  ai.onJev = () => { if ($('sel-backend').value === 'auto' && app.frame?.state !== 'running') recompile(); };
  initAiSettings();
  initSplit();
  initModelSwitch();
  setWidth(setting('assistantWidth', 400));
  const input = $('ai-input');
  $('btn-ai').onclick = () => setOpen(!isOpen(), true);
  $('ai-close').onclick = () => setOpen(false, true);
  $('ai-new').onclick = newChat;
  $('ai-config').onclick = openAiSettings;
  $('ai-attach').onclick = () => {
    if (!/(^|\s)$/.test(input.value.slice(0, input.selectionStart))) input.setRangeText(' ', input.selectionStart, input.selectionStart, 'end');
    input.setRangeText('@', input.selectionStart, input.selectionStart, 'end');
    input.focus(); atMenu();
  };
  $('ai-stop').onclick = stopAnswer;
  $('ai-composer').onsubmit = (ev) => { ev.preventDefault(); submit(input.value); };
  input.oninput = () => { grow(); at.cur = 0; atMenu(); };
  input.onclick = atMenu;
  input.onblur = () => { $('ai-at').hidden = true; };
  input.onkeydown = (ev) => {
    if (ev.isComposing) return;
    if (!$('ai-at').hidden) {
      if (ev.key === 'ArrowDown' || ev.key === 'ArrowUp') { ev.preventDefault(); at.cur = (at.cur + (ev.key === 'ArrowDown' ? 1 : -1) + at.items.length) % at.items.length; return atMenu(); }
      if ((ev.key === 'Enter' || ev.key === 'Tab') && at.items[at.cur]?.there()) { ev.preventDefault(); return pickAt(at.cur); }
      if (ev.key === 'Escape') { ev.stopPropagation(); $('ai-at').hidden = true; return; }
    }
    if (ev.key === 'Enter' && !ev.shiftKey) { ev.preventDefault(); submit(input.value); }
  };
  $('btn-ai-fix').onclick = () => submit('Fix the error, and tell me in one or two sentences what was wrong.');
  $('btn-ex-ai').onclick = () => submit('Give me a hint for this exercise, looking at what I have so far. Do not give me the answer.');
  document.addEventListener('keydown', (ev) => {
    if ((ev.ctrlKey || ev.metaKey) && !ev.shiftKey && !ev.altKey && ev.key.toLowerCase() === 'i') { ev.preventDefault(); setOpen(!isOpen() || document.activeElement !== input, true); }
    else if (ev.key === 'Escape') { hideRing(); if (!$('ai-dialog').hidden) closeAiSettings(); }
  });
  document.addEventListener('pointerdown', () => { if (!$('ai-ring').hidden) hideRing(); });
  new MutationObserver(watchError).observe($('compile-info'), { attributes: true, attributeFilter: ['class'] });
  // The chips follow what is open; the welcome suggestions too.
  let shown = '';
  setInterval(() => {
    if (!isOpen()) return;
    drawChips();
    const now = suggestions().join();
    if (now !== shown && !chat.turns.length) draw();
    shown = now;
  }, 400);
  if (setting('assistantOpen', false) && innerWidth > 900) setOpen(true);
}
export const openAssistant = () => setOpen(true, true);
export { openAiSettings, newChat };
