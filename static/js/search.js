// Searching as you type: used by the lesson picker and the command palette.

/** Lower case and without accents: "Schrödinger" → "schrodinger". */
export const fold = (text) => text.normalize('NFD').replace(/[\u0300-\u036f]/g, '').toLowerCase();

/** The words of what was typed. */
export const wordsOf = (query) => fold(query).split(/\s+/).filter(Boolean);

/** Is every word somewhere in the text? */
export const matches = (words, text) => { const t = fold(text); return words.every((w) => t.includes(w)); };
