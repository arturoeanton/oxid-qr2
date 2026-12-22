// A small, safe Markdown renderer for the assistant's answers.
//
// The text comes from a language model, so it is never treated as HTML: every
// element is created here and every piece of text goes in as text. Images are
// not supported on purpose (loading one would tell its server what was asked).

const el = (tag, cls, text) => {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text != null) e.textContent = text;
  return e;
};

// code · bold · italic · strikethrough · link · bare address
const INLINE = /(`+)([\s\S]+?)\1(?!`)|\*\*([\s\S]+?)\*\*|(?<![\w*])\*(?!\s)([^*\n]+?)(?<!\s)\*(?![\w*])|(?<!\w)_(?!\s)([^_\n]+?)(?<!\s)_(?!\w)|~~([^~\n]+)~~|!?\[([^\]\n]*)\]\(([^)\s]+)(?:\s+"[^"]*")?\)|(https?:\/\/[^\s<>()]+[^\s<>().,;:!?'"])/g;

function link(text, href, onLesson) {
  if (href.startsWith('#')) {
    const b = el('button', 'md-lesson', text);
    b.type = 'button';
    b.onclick = () => onLesson?.(decodeURIComponentSafe(href.slice(1)));
    return b;
  }
  if (!/^https?:\/\//i.test(href)) return document.createTextNode(text);
  const a = el('a', '', text);
  a.href = href; a.target = '_blank'; a.rel = 'noopener noreferrer'; a.title = href;
  return a;
}
function decodeURIComponentSafe(s) { try { return decodeURIComponent(s); } catch { return s; } }

function inline(into, text, opts, depth = 0) {
  let last = 0;
  for (const m of text.matchAll(INLINE)) {
    into.append(text.slice(last, m.index));
    last = m.index + m[0].length;
    const nested = (tag, inner) => { const e = el(tag); if (depth < 6) inline(e, inner, opts, depth + 1); else e.textContent = inner; into.append(e); };
    if (m[1]) into.append(el('code', '', m[2].replace(/^ (.+) $/, '$1')));
    else if (m[3] != null) nested('strong', m[3]);
    else if (m[4] != null || m[5] != null) nested('em', m[4] ?? m[5]);
    else if (m[6] != null) nested('del', m[6]);
    else if (m[8] != null) into.append(link(m[7] || m[8], m[8], opts.onLesson));
    else into.append(link(m[9], m[9]));
  }
  into.append(text.slice(last));
}

const LIST = /^(\s*)([-*+]|\d{1,4}[.)])\s+(.*)$/;
const FENCE = /^(\s*)(`{3,}|~{3,})\s*([\w+-]*)/;
// A bar separates cells unless it is escaped or opens a ket: |0⟩, |Φ+⟩.
const cells = (row) => row.trim().replace(/^\||\|$/g, '').split(/(?<!\\)\|(?![^\s|⟩]{1,16}⟩)/).map((c) => c.trim().replace(/\\\|/g, '|'));

// ── Formulas ───────────────────────────────────────────────────────────
// The assistant is asked to write formulas in plain Unicode. Some models write
// LaTeX anyway: the common part of it is translated, so that it can be read.
const TEX = { rangle: '⟩', langle: '⟨', alpha: 'α', beta: 'β', gamma: 'γ', delta: 'δ', epsilon: 'ε', varepsilon: 'ε', theta: 'θ', lambda: 'λ', mu: 'μ', pi: 'π', rho: 'ρ', sigma: 'σ', tau: 'τ', phi: 'φ', varphi: 'φ', chi: 'χ', psi: 'ψ', omega: 'ω',
  Gamma: 'Γ', Delta: 'Δ', Theta: 'Θ', Lambda: 'Λ', Sigma: 'Σ', Phi: 'Φ', Psi: 'Ψ', Omega: 'Ω', otimes: '⊗', oplus: '⊕', times: '×', cdot: '·', cdots: '⋯', ldots: '…', dots: '…', pm: '±', mp: '∓', approx: '≈', neq: '≠', ne: '≠', leq: '≤', le: '≤', geq: '≥', ge: '≥',
  to: '→', rightarrow: '→', Rightarrow: '⇒', mapsto: '↦', longrightarrow: '→', in: '∈', sum: 'Σ', prod: 'Π', int: '∫', infty: '∞', dagger: '†', hbar: 'ħ', equiv: '≡', propto: '∝', vert: '|', lvert: '|', rvert: '|', mid: '|', quad: '  ', qquad: '  ', bmod: 'mod' };
const UP = { 0: '⁰', 1: '¹', 2: '²', 3: '³', 4: '⁴', 5: '⁵', 6: '⁶', 7: '⁷', 8: '⁸', 9: '⁹', '+': '⁺', '-': '⁻', '−': '⁻', n: 'ⁿ', i: 'ⁱ', '†': '†', '(': '⁽', ')': '⁾', k: 'ᵏ', x: 'ˣ' };
const DOWN = { 0: '₀', 1: '₁', 2: '₂', 3: '₃', 4: '₄', 5: '₅', 6: '₆', 7: '₇', 8: '₈', 9: '₉', '+': '₊', '-': '₋', i: 'ᵢ', j: 'ⱼ', k: 'ₖ', n: 'ₙ', x: 'ₓ' };
const script = (map, mark) => (_, a, b) => { const t = (a ?? b).trim(), all = [...t].map((c) => map[c]); return all.every(Boolean) ? all.join('') : `${mark}${t.length > 1 ? `(${t})` : t}`; };
const group = (s) => (/^[\w√α-ωΑ-Ω⁰-⁹₀-₉]*$/.test(s.trim()) ? s.trim() : `(${s.trim()})`);
function formula(tex) {
  let s = tex.replace(/\\(?:left|right|big|Big|bigl|bigr|displaystyle|limits)(?![A-Za-z])/g, '').replace(/\\[,;:!> ]/g, ' ').replace(/\\([|{}%$&#_])/g, (_, c) => (c === '{' ? '\u0001' : c === '}' ? '\u0002' : c === '|' ? '‖' : c));
  s = s.replace(/\\(?:[dt]?frac)\s*(\w)\s*(\w)/g, '\\frac{$1}{$2}').replace(/\\sqrt\s*(\w)/g, '\\sqrt{$1}');
  s = s.replace(/\\([A-Za-z]+)/g, (all, name) => TEX[name] ?? all);
  for (let before = ''; before !== s;) {               // from the innermost braces outwards
    before = s;
    s = s.replace(/\\(?:text|mathrm|mathbf|mathit|mathcal|operatorname|hat|vec|boxed)\s*\{([^{}]*)\}/g, '$1')
      .replace(/\\ket\s*\{([^{}]*)\}/g, '|$1⟩').replace(/\\bra\s*\{([^{}]*)\}/g, '⟨$1|')
      .replace(/\\sqrt\s*\{([^{}]*)\}/g, (_, a) => `√${group(a)}`)
      .replace(/\\[dt]?frac\s*\{([^{}]*)\}\s*\{([^{}]*)\}/g, (_, a, b) => `${group(a)}/${group(b)}`)
      .replace(/\^(?:\{([^{}\\]*)\}|([^\s{\\]))/g, script(UP, '^')).replace(/_(?:\{([^{}\\]*)\}|([^\s{\\]))/g, script(DOWN, '_'));
  }
  return s.replace(/\\\\/g, ' ').replace(/\\(?:begin|end)\s*\{[^}]*\}/g, ' ').replace(/\\([A-Za-z]+)/g, '$1').replace(/[{}]/g, '').replace(/\u0001/g, '{').replace(/\u0002/g, '}').replace(/\s+/g, ' ').trim();
}
/** Translates the formulas of a text, leaving code alone. */
export const readable = (text) => text.split(/((?:^|\n)[ \t]*(?:```|~~~)[\s\S]*?(?:\n[ \t]*(?:```|~~~)|$)|`[^`\n]*`)/).map((piece, i) => (i % 2 ? piece
  : piece.replace(/\s*(?:\\\[([\s\S]+?)\\\]|\$\$([\s\S]+?)\$\$)[ \t]*/g, (_, a, b) => `\n\n${formula(a ?? b)}\n\n`)
    .replace(/\\\(([\s\S]+?)\\\)|\$(?!\s)([^$\n]*[\\^_][^$\n]*)(?<!\s)\$/g, (_, a, b) => formula(a ?? b)))).join('');

/** Turns Markdown into elements. `opts.code(lang, text, closed)` builds a code
 *  block; `opts.onLesson(id)` opens a lesson linked as `#id`. */
export function markdown(text, opts = {}) {
  const out = document.createDocumentFragment();
  const lines = (opts.inner ? text : readable(text.replace(/\r\n?/g, '\n'))).split('\n');
  opts = { ...opts, inner: true };
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    let m;
    if (!line.trim()) { i++; continue; }
    if ((m = FENCE.exec(line))) {
      const body = [], indent = m[1].length, mark = m[2];
      for (i++; i < lines.length && !(lines[i].trim().startsWith(mark) && !lines[i].trim().slice(mark.length).replace(/[`~]/g, '')); i++) body.push(lines[i].slice(Math.min(indent, lines[i].search(/\S|$/))));
      const closed = i < lines.length;
      i++;
      out.append(opts.code ? opts.code(m[3].toLowerCase(), body.join('\n'), closed) : el('pre', '', body.join('\n')));
    } else if ((m = /^(#{1,6})\s+(.*?)\s*#*$/.exec(line))) {
      const h = el(m[1].length <= 2 ? 'h4' : 'h5');
      inline(h, m[2], opts);
      out.append(h); i++;
    } else if (/^\s*([-*_])(\s*\1){2,}\s*$/.test(line)) { out.append(el('hr')); i++; }
    else if (line.includes('|') && /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/.test(lines[i + 1] ?? '') && lines[i + 1].includes('-')) {
      const table = el('table'), head = el('tr'), names = cells(line);
      for (const c of names) { const th = el('th'); inline(th, c, opts); head.append(th); }
      table.append(head);
      for (i += 2; i < lines.length && lines[i].includes('|') && lines[i].trim(); i++) {
        const tr = el('tr'), row = cells(lines[i]);
        names.forEach((_, k) => { const td = el('td'); inline(td, row[k] ?? '', opts); tr.append(td); });
        table.append(tr);
      }
      const wrap = el('div', 'md-table');
      wrap.append(table);
      out.append(wrap);
    } else if (/^\s*>/.test(line)) {
      const body = [];
      for (; i < lines.length && /^\s*>/.test(lines[i]); i++) body.push(lines[i].replace(/^\s*>\s?/, ''));
      const q = el('blockquote');
      q.append(markdown(body.join('\n'), opts));
      out.append(q);
    } else if ((m = LIST.exec(line))) {
      const indent = m[1].length, ordered = /\d/.test(m[2]);
      const list = el(ordered ? 'ol' : 'ul');
      if (ordered) list.start = parseInt(m[2], 10);
      while (i < lines.length && (m = LIST.exec(lines[i])) && m[1].length === indent && /\d/.test(m[2]) === ordered) {
        const body = [m[3]], inner = lines[i].length - m[3].length;
        // What belongs to the item: indented lines, and the text that follows without a blank line.
        for (i++; i < lines.length; i++) {
          const pad = lines[i].search(/\S/);
          if (pad < 0) { if ((lines[i + 1] ?? '').search(/\S/) > indent) { body.push(''); continue; } break; }
          if (pad > indent) body.push(lines[i].slice(Math.min(pad, inner)));
          else if (LIST.test(lines[i]) || FENCE.test(lines[i]) || /^#{1,6}\s/.test(lines[i]) || body.at(-1) === '') break;
          else body.push(lines[i]);
        }
        const li = el('li');
        if (body.length === 1) inline(li, body[0], opts);
        else {
          li.append(markdown(body.join('\n'), opts));
          const p = li.firstElementChild;                // the first paragraph of an item needs no margin
          if (p?.tagName === 'P') p.replaceWith(...p.childNodes);
        }
        list.append(li);
        while (i < lines.length && !lines[i].trim() && LIST.exec(lines[i + 1] ?? '')?.[1].length === indent) i++;
      }
      out.append(list);
    } else {
      const body = [line];
      for (i++; i < lines.length && lines[i].trim() && !FENCE.test(lines[i]) && !LIST.test(lines[i]) && !/^(#{1,6}\s|\s*>)/.test(lines[i]); i++) {
        if (lines[i].includes('|') && /^\s*\|?\s*:?-{2,}/.test(lines[i + 1] ?? '')) break;
        body.push(lines[i]);
      }
      const p = el('p');
      body.forEach((l, k) => {
        inline(p, l.replace(/\s+$/, ''), opts);
        if (k < body.length - 1) p.append(/ {2}$/.test(l) ? el('br') : ' ');
      });
      out.append(p);
    }
  }
  return out;
}
