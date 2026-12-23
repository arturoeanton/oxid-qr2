// Accessibility: what it takes to use the IDE without a mouse or without seeing the drawings.
//
//  * Dialogs (help, IBM, palette): focus moves in on opening, does not escape
//    with Tab, and returns to where it was on closing.
//  * The drawings (qubits, circuit, spectrum) carry a text description that
//    is kept up to date.
//  * Compile errors and state changes are announced in a region that screen
//    readers read on their own.

const $ = (id) => document.getElementById(id);
const FOCUSABLE = 'button, [href], input, select, textarea, summary, [tabindex]:not([tabindex="-1"])';
const visible = (e) => !e.disabled && e.getClientRects().length > 0;

// ───────────────────────────── Dialogs ──────────────────────────────

let lastOutside = null;
document.addEventListener('focusin', (ev) => {
  if (!ev.target.closest('#help, #ibm, #palette, #picker, #ai-dialog, #ask')) lastOutside = ev.target;
});

function watchDialog(overlay) {
  const box = overlay.querySelector('[role=dialog]') || overlay;
  box.setAttribute('aria-modal', 'true');
  if (!box.hasAttribute('tabindex')) box.tabIndex = -1;
  let opener = null;
  const sync = () => {
    if (!overlay.hidden) {
      opener = lastOutside;
      // Whoever opened it may have placed the focus already (the palette, in its field).
      requestAnimationFrame(() => {
        if (overlay.hidden || overlay.contains(document.activeElement)) return;
        ([...box.querySelectorAll(FOCUSABLE)].find(visible) || box).focus();
      });
    } else if (opener && document.contains(opener) && (document.activeElement === document.body || overlay.contains(document.activeElement))) {
      // An entry of a menu is hidden again: the focus goes to the menu's button.
      (visible(opener) ? opener : opener.closest('.menu')?.querySelector('button') || opener).focus();
    }
  };
  new MutationObserver(sync).observe(overlay, { attributes: true, attributeFilter: ['hidden'] });
  overlay.addEventListener('keydown', (ev) => {
    if (ev.key !== 'Tab') return;
    const items = [...box.querySelectorAll(FOCUSABLE)].filter(visible);
    if (!items.length) { ev.preventDefault(); return; }
    const first = items[0], last = items[items.length - 1];
    if (ev.shiftKey && (document.activeElement === first || document.activeElement === box)) { ev.preventDefault(); last.focus(); }
    else if (!ev.shiftKey && document.activeElement === last) { ev.preventDefault(); first.focus(); }
  });
}

// ───────────────────────────── Announcements ────────────────────────

let pending = 0, lastSaid = '';
/** Says `text` in the region that screen readers read on their own. */
function announce(text, wait = 0) {
  clearTimeout(pending);
  pending = setTimeout(() => {
    if (text === lastSaid) return;
    lastSaid = text;
    $('announcer').textContent = text;
  }, wait);
}

function watchCompile() {
  const info = $('compile-info');
  let hadError = false;
  new MutationObserver(() => {
    const error = info.classList.contains('err');
    // It compiles on every keystroke: wait until the person stops typing.
    if (error) announce(`Compile error. ${info.textContent}`, 1200);
    else if (hadError) announce('The program compiles again.', 1200);
    hadError = error;
  }).observe(info, { childList: true, characterData: true, subtree: true, attributes: true, attributeFilter: ['class'] });
}

function watchState() {
  const state = $('st-state');
  new MutationObserver(() => {
    const s = state.dataset.state;
    if (s === 'finished' || s === 'paused') announce(`Program ${state.textContent.toLowerCase()}.`, 300);
  }).observe(state, { attributes: true, attributeFilter: ['data-state'] });
}

// ───────────────────── Description of the drawings ───────────────────

const pct = (x) => `${Math.round(100 * x)}%`;

/** The qubits in words: probability of 1 and whether each is entangled. */
export function describeQubits(frame, names) {
  if (!frame || !frame.n) return 'No qubits yet: compile a program to see them.';
  const q = frame.qubits, n = frame.n, shown = Math.min(n, 16);
  const parts = [];
  for (let k = 0; k < shown; k++) {
    const p1 = q[k * 5], purity = q[k * 5 + 4];
    const what = purity < 0.99 ? `is entangled, with a ${pct(p1)} chance of 1` : p1 < 0.005 ? 'is 0' : p1 > 0.995 ? 'is 1' : `has a ${pct(p1)} chance of 1`;
    parts.push(`${names?.[k] ?? 'q' + k} ${what}`);
  }
  return `${n} qubit${n === 1 ? '' : 's'}. ${parts.join('; ')}${n > shown ? `; and ${n - shown} more` : ''}. Click a qubit, or use the command palette, to measure it by hand.`;
}

function describeDrawings() {
  const app = window.qr2ide?.app;
  if (!app) return;
  const set = (id, text) => { const c = $(id); if (c && c.getAttribute('aria-label') !== text) c.setAttribute('aria-label', text); };
  set('cv-qubits', describeQubits(app.frame, app.compiled?.qubits));
  const f = app.frame, total = app.compiled?.ops?.length ?? f?.total;
  set('cv-circ', app.compiled ? `Circuit diagram. ${$('circ-info').textContent.trim()}.${f && total ? ` Next statement: ${Math.min(f.pc + 1, total)} of ${total}.` : ''}` : 'Circuit diagram: nothing compiled yet.');
  set('cv-spec', 'Chart of the most likely results. The same numbers are listed in the Log when the program finishes.');
}

// ───────────────────────────── Start ────────────────────────────────

$('skip-editor').onclick = () => $('src').focus();
for (const id of ['help', 'ibm', 'palette', 'picker', 'ai-dialog', 'ask']) watchDialog($(id));
for (const id of ['cv-qubits', 'cv-circ', 'cv-spec']) $(id)?.setAttribute('role', 'img');
watchCompile();
watchState();
describeDrawings();
setInterval(describeDrawings, 700);
