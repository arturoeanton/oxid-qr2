// The circuit as a vector drawing, for papers and slides.
import { esc } from './editor.js';

/** The circuit's colours on white paper, whatever the theme on screen. Nothing
 *  has run in a saved drawing: only the colours of what is still to run differ. */
export const PAPER = {
  wire: '#999', rail: '#999', now: '#111', done: '#111', todo: '#111', nowFill: '#fff', doneFill: '#fff', todoFill: '#fff',
  bpDone: '#b5b5b5', bpTodo: '#b5b5b5', flowNow: '#6b4fa0', flowDone: '#6b4fa0', flowTodo: '#6b4fa0',
  setNow: '#555', setDone: '#555', setTodo: '#555', margin: '#fff', railLabel: '#333', label: '#111',
};
const n = (v) => +v.toFixed(2);

/** The part of the canvas interface the circuit uses, written down as SVG. */
export class SvgPen {
  constructor(width, height) {
    Object.assign(this, { width, height, out: [], path: '', kept: [], turn: '', dash: '', lineWidth: 1, strokeStyle: '#111', fillStyle: '#111', font: '10px monospace', textAlign: 'left' });
  }
  put(tag, attributes, body) {
    const text = Object.entries({ ...attributes, transform: this.turn.trim() }).filter(([, v]) => v !== '').map(([k, v]) => ` ${k}="${v}"`).join('');
    this.out.push(body === undefined ? `<${tag}${text}/>` : `<${tag}${text}>${body}</${tag}>`);
  }
  line() { return { stroke: this.strokeStyle, 'stroke-width': this.lineWidth, 'stroke-dasharray': this.dash }; }
  ink() { return this.fillStyle; }
  save() { this.kept.push(this.turn); }
  restore() { this.turn = this.kept.pop(); }
  translate(x, y) { this.turn += ` translate(${n(x)} ${n(y)})`; }
  rotate(angle) { this.turn += ` rotate(${n(angle * 180 / Math.PI)})`; }
  setLineDash(dash) { this.dash = dash.join(' '); }
  clip() { this.path = ''; }
  rect() {}
  beginPath() { this.path = ''; }
  moveTo(x, y) { this.path += `M${n(x)} ${n(y)}`; }
  lineTo(x, y) { this.path += `L${n(x)} ${n(y)}`; }
  /** Always a whole circle here. */
  arc(x, y, r) { this.path += `M${n(x - r)} ${n(y)}a${r} ${r} 0 1 0 ${2 * r} 0a${r} ${r} 0 1 0 ${-2 * r} 0`; }
  stroke() { this.put('path', { d: this.path, fill: 'none', ...this.line() }); }
  fill() { this.put('path', { d: this.path, fill: this.ink() }); }
  fillRect(x, y, width, height) { this.put('rect', { x: n(x), y: n(y), width: n(width), height: n(height), fill: this.ink() }); }
  strokeRect(x, y, width, height) { this.put('rect', { x: n(x), y: n(y), width: n(width), height: n(height), fill: 'none', ...this.line() }); }
  fillText(text, x, y, room = Infinity) {
    const size = parseFloat(this.font), long = text.length * size * 0.605 > room;
    this.put('text', { x: n(x), y: n(y + size * 0.34), fill: this.ink(), 'font-size': size, 'text-anchor': { center: 'middle', right: 'end' }[this.textAlign] || 'start', ...(long && { textLength: n(room), lengthAdjust: 'spacingAndGlyphs' }) }, esc(text));
  }
  toString() {
    return `<svg xmlns="http://www.w3.org/2000/svg" width="${this.width}" height="${this.height}" viewBox="0 0 ${this.width} ${this.height}" font-family="Menlo, Consolas, monospace">\n<rect width="100%" height="100%" fill="#fff"/>\n${this.out.join('\n')}\n</svg>\n`;
  }
}
