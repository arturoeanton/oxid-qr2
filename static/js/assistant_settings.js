// Connecting the assistant to a model: provider, address, key and model.
// The key goes once to the local server, which keeps it; it never comes back.
import { ask } from './ask.js';
import { $ } from './state.js';

export const ai = { status: null, models: {}, onChange: () => {}, onJev: () => {} };

export async function aiCall(path, body) {
  const r = await fetch(`/api/ai/${path}`, body === undefined ? {} : { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) })
    .catch(() => { throw new Error('The simulator (oxid-qr2d) is not answering. Check that it is still running.'); });
  const reply = await r.json().catch(() => ({ error: `the server answered ${r.status}` }));
  if (!reply.ok) throw new Error(reply.error);
  return reply.value;
}
export const account = () => ai.status?.accounts[ai.status.active];
const setStatus = (s) => { ai.status = s; $('btn-ai').dataset.on = s.ready ? '1' : ''; ai.onChange(); };

const PROVIDERS = {
  ollama: {
    name: 'Ollama', about: 'Models on this computer, free and private, or in Ollama Cloud.',
    presets: [['This computer', 'http://localhost:11434'], ['Ollama Cloud', 'https://ollama.com']],
    key: (url) => (/^https:\/\/ollama\.com/.test(url) ? 'Create one at ollama.com, Settings, Keys.' : 'Not needed for Ollama on this computer.'),
  },
  openai: {
    name: 'OpenAI-compatible', about: 'OpenAI, and the many services and local servers that speak its API.',
    presets: [['OpenAI', 'https://api.openai.com/v1'], ['OpenRouter', 'https://openrouter.ai/api/v1'], ['Groq', 'https://api.groq.com/openai/v1'], ['Mistral', 'https://api.mistral.ai/v1'], ['LM Studio', 'http://localhost:1234/v1'], ['vLLM', 'http://localhost:8000/v1']],
    key: (url) => (/\/\/(localhost|127\.0\.0\.1)/.test(url) ? 'Usually not needed for a server on this computer.' : 'Create one in the console of the provider.'),
  },
  anthropic: {
    name: 'Anthropic', about: 'Claude models, straight from the Anthropic API.', prefer: 'claude-opus-5-6',
    presets: [['Anthropic', 'https://api.anthropic.com']], key: () => 'Create one in the Claude Console, platform.claude.com.',
  },
  jev: {
    name: 'Jev', about: 'The decision model of TypeSafe.', prefer: 'jev-latest', decides: true,
    presets: [['TypeSafe', 'https://api.typesafe.ai'], ['Only in the US', 'https://api.us.typesafe.ai']], key: () => 'Create one at console.typesafe.ai, Keys.',
  },
};
export const providerName = (id) => PROVIDERS[id]?.name || id;

/** An input that filters a list of names, with the keyboard or the mouse. Any
 *  other name can be typed too: providers do not always list every model. */
export function modelPicker(input, list, { names, chosen }) {
  let shown = [], cur = -1, filter = false;
  const paint = () => {
    const words = filter ? input.value.toLowerCase().split(/\s+/).filter(Boolean) : [];
    shown = names().filter((n) => words.every((w) => n.toLowerCase().includes(w)));
    if (filter && input.value.trim() && !shown.includes(input.value.trim())) shown.push(input.value.trim());
    cur = Math.min(cur, shown.length - 1);
    list.innerHTML = '';
    shown.forEach((name, i) => {
      const b = document.createElement('button');
      b.type = 'button'; b.tabIndex = -1; b.id = `${list.id}-${i}`;
      b.setAttribute('role', 'option');
      b.setAttribute('aria-selected', String(i === cur));
      b.textContent = names().includes(name) ? name : `Use “${name}”`;
      b.onmousedown = (ev) => ev.preventDefault();      // the field keeps the focus
      b.onclick = () => pick(i);
      list.append(b);
    });
    list.children[cur]?.scrollIntoView({ block: 'nearest' });
    input.setAttribute('aria-expanded', String(!list.hidden));
    if (cur >= 0) input.setAttribute('aria-activedescendant', `${list.id}-${cur}`); else input.removeAttribute('aria-activedescendant');
  };
  const show = (on) => { list.hidden = !on; paint(); };
  const pick = (i) => { input.value = shown[i]; filter = false; cur = -1; show(false); chosen(input.value); };
  input.setAttribute('role', 'combobox');
  input.setAttribute('aria-controls', list.id);
  input.setAttribute('aria-autocomplete', 'list');
  input.onfocus = input.onclick = () => { filter = false; cur = names().indexOf(input.value); show(names().length > 0); };
  input.onblur = () => show(false);
  input.oninput = () => { filter = true; cur = 0; show(true); };
  input.onkeydown = (ev) => {
    if (ev.key === 'ArrowDown' || ev.key === 'ArrowUp') {
      ev.preventDefault();
      if (list.hidden) return show(true);
      cur = Math.max(0, Math.min(shown.length - 1, cur + (ev.key === 'ArrowDown' ? 1 : -1)));
      paint();
    } else if (ev.key === 'Enter' && !list.hidden && cur >= 0) { ev.preventDefault(); pick(cur); }
    else if (ev.key === 'Escape' && !list.hidden) { ev.stopPropagation(); show(false); }
  };
  return { refresh: () => { if (!list.hidden || document.activeElement === input) show(names().length > 0); } };
}

/** The models of the active provider, asked once per connection. */
export async function activeModels(again = false) {
  const id = ai.status?.active;
  if (!id) return [];
  if (again || !ai.models[id]) ai.models[id] = await aiCall('models', { provider: id });
  return ai.models[id];
}
export async function changeModel(model) {
  setStatus(await aiCall('configure', { provider: ai.status.active, model }));
}

// ── The dialog ─────────────────────────────────────────────────────────
let provider = 'ollama', names = [], asked = 0, picker;

function note(text, kind = '') { $('ai-models-note').textContent = text; $('ai-models-note').className = `ibm-muted ${kind}`; }
function showError(text) { $('ai-error').hidden = !text; $('ai-error').textContent = text; }

function choose(id) {
  provider = id;
  const p = PROVIDERS[id], a = ai.status?.accounts[id];
  showError('');
  document.querySelectorAll('[data-provider]').forEach((b) => b.setAttribute('aria-checked', String(b.dataset.provider === id)));
  const presets = $('ai-presets');
  presets.innerHTML = '';
  for (const [name, url] of p.presets) {
    const b = document.createElement('button');
    b.type = 'button'; b.textContent = name; b.dataset.url = url;
    b.onclick = () => { $('ai-url').value = url; $('ai-model').value = ''; urlChanged(); loadModels(); };
    presets.append(b);
  }
  presets.hidden = p.presets.length < 2;
  $('ai-privacy').textContent = p.decides
    ? 'With the backend on Auto, Jev receives a few numbers about the program (how many qubits and gates, how much they can entangle), never its text, and only when more than one simulator would do. If it is unsure or does not answer, local rules decide.'
    : 'Your question and what you attach to it (the program, by default) go to this provider and nowhere else.';
  $('ai-url').value = a?.base_url || p.presets[0][1];
  $('ai-key').value = '';
  $('ai-model').value = a?.model || '';
  $('ai-forget').hidden = !a?.has_key && !a?.model;
  urlChanged();
  loadModels();
}
const origin = (url) => { try { return new URL(url).origin; } catch { return url; } };
function urlChanged() {
  const url = $('ai-url').value.trim(), a = ai.status?.accounts[provider];
  const stored = a?.has_key && origin(url) === origin(a.base_url);
  for (const b of $('ai-presets').children) b.classList.toggle('active', b.dataset.url === url);
  $('ai-key').placeholder = stored ? `Stored${a.key_hint ? `, ends in ${a.key_hint}` : ''}. Leave empty to keep it.` : 'API key';
  $('ai-key-note').textContent = stored ? '' : PROVIDERS[provider].key(url);
}
const typed = () => ({ provider, base_url: $('ai-url').value.trim(), api_key: $('ai-key').value.trim() });

async function loadModels() {
  const mine = ++asked, a = ai.status?.accounts[provider], url = $('ai-url').value.trim();
  names = [];
  // Without a key there is no point in asking a cloud service.
  const local = /\/\/(localhost|127\.0\.0\.1|\[::1\])/.test(url);
  if (!local && !$('ai-key').value.trim() && !(a?.has_key && origin(url) === origin(a.base_url))) return note('Enter the key and the list of models fills itself.');
  note('Asking the provider for its models…');
  try {
    const list = await aiCall('models', typed());
    if (mine !== asked) return;
    names = list;
    const prefer = PROVIDERS[provider].prefer;
    if (!$('ai-model').value) $('ai-model').value = names.includes(prefer) ? prefer : names.length === 1 ? names[0] : '';
    note(names.length ? `${names.length} model${names.length === 1 ? '' : 's'} available. Type to search, or write another name.`
      : provider === 'ollama' ? 'Connected, but there are no models yet. Download one, for example: ollama pull gpt-oss:20b' : 'Connected, but the provider lists no models. Write the name of one.', 'ok');
    if (document.activeElement === $('ai-model')) picker.refresh();
  } catch (e) { if (mine === asked) note(e.message, 'bad'); }
}

export function openAiSettings() {
  $('ai-dialog').hidden = false;
  $('ai-where').textContent = ai.status?.stored_in || '';
  choose(ai.status?.active || provider);
}
export function closeAiSettings() { $('ai-dialog').hidden = true; $('ai-key').value = ''; }

export async function initAiSettings() {
  document.querySelectorAll('[data-provider]').forEach((b, i, all) => {
    b.onclick = () => choose(b.dataset.provider);
    b.onkeydown = (ev) => {
      const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[ev.key];
      if (!step) return;
      ev.preventDefault();
      const next = all[(i + step + all.length) % all.length];
      next.focus(); next.click();
    };
  });
  picker = modelPicker($('ai-model'), $('ai-model-list'), { names: () => names, chosen: () => {} });
  $('ai-url').oninput = urlChanged;
  $('ai-url').onchange = loadModels;
  $('ai-key').onchange = loadModels;
  $('ai-reload').onclick = loadModels;
  $('ai-dialog-close').onclick = closeAiSettings;
  $('ai-dialog').onclick = (ev) => { if (ev.target === $('ai-dialog')) closeAiSettings(); };
  $('ai-form').onsubmit = async (ev) => {
    ev.preventDefault();
    showError('');
    let model = $('ai-model').value.trim();
    // Part of a name that can only be one model is that model.
    const like = names.includes(model) ? [] : names.filter((n) => n.toLowerCase().includes(model.toLowerCase()));
    if (model && like.length === 1) model = like[0];
    if (!model) { showError('Choose a model first.'); return $('ai-model').focus(); }
    $('ai-save').disabled = true;
    try {
      const status = await aiCall('configure', { ...typed(), model });
      delete ai.models[provider];
      if (names.length) ai.models[provider] = names;
      closeAiSettings();
      setStatus(status);
      if (PROVIDERS[provider].decides) ai.onJev(); else $('ai-input').focus();
    } catch (e) { showError(e.message); }
    $('ai-save').disabled = false;
  };
  $('ai-forget').onclick = async () => {
    if (!await ask({ title: `Forget ${PROVIDERS[provider].name}?`, text: `Its settings and its key are removed from this computer. To make the key unusable everywhere, revoke it in the provider's site.`, yes: 'Forget', danger: true })) return;
    try { setStatus(await aiCall('forget', { provider })); delete ai.models[provider]; if (PROVIDERS[provider].decides) ai.onJev(); choose(provider); } catch (e) { showError(e.message); }
  };
  try { setStatus(await aiCall('status')); } catch { /* the offline banner already says it */ }
}
