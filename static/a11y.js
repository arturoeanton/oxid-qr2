// Accesibilidad: lo que hace falta para usar el IDE sin ratón o sin ver los dibujos.
//
//  * Diálogos (ayuda, IBM, paleta): el foco entra al abrir, no se escapa con
//    Tab y vuelve a donde estaba al cerrar.
//  * Los dibujos (qubits, circuito, espectro) llevan una descripción en texto
//    que se mantiene al día.
//  * Los errores de compilación y los cambios de estado se anuncian en una
//    región que los lectores de pantalla leen sola.

const $ = (id) => document.getElementById(id);
const FOCUSABLE = 'button, [href], input, select, textarea, summary, [tabindex]:not([tabindex="-1"])';
const visible = (e) => !e.disabled && e.getClientRects().length > 0;

// ───────────────────────────── Diálogos ─────────────────────────────

let lastOutside = null;
document.addEventListener('focusin', (ev) => {
  if (!ev.target.closest('#help, #ibm, #palette')) lastOutside = ev.target;
});

function watchDialog(overlay) {
  const box = overlay.querySelector('[role=dialog]') || overlay;
  box.setAttribute('aria-modal', 'true');
  if (!box.hasAttribute('tabindex')) box.tabIndex = -1;
  let opener = null;
  const sync = () => {
    if (!overlay.hidden) {
      opener = lastOutside;
      // Quien abre puede haber puesto ya el foco (la paleta, en su campo).
      requestAnimationFrame(() => {
        if (overlay.hidden || overlay.contains(document.activeElement)) return;
        ([...box.querySelectorAll(FOCUSABLE)].find(visible) || box).focus();
      });
    } else if (opener && document.contains(opener) && (document.activeElement === document.body || overlay.contains(document.activeElement))) {
      opener.focus();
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

// ───────────────────────────── Anuncios ─────────────────────────────

let pending = 0, lastSaid = '';
/** Dice `text` en la región que los lectores de pantalla leen sola. */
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
    // Se compila en cada tecla: se espera a que la persona deje de escribir.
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

// ───────────────────── Descripción de los dibujos ─────────────────────

const pct = (x) => `${Math.round(100 * x)}%`;

/** Los qubits en palabras: probabilidad de 1 y si está entrelazado. */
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

// ───────────────────────────── Arranque ─────────────────────────────

$('skip-editor').onclick = () => $('src').focus();
for (const id of ['help', 'ibm', 'palette']) watchDialog($(id));
for (const id of ['cv-qubits', 'cv-circ', 'cv-spec']) $(id)?.setAttribute('role', 'img');
watchCompile();
watchState();
describeDrawings();
setInterval(describeDrawings, 700);
