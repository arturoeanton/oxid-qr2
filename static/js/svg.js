// The circuit as a vector drawing, for papers and slides.
import { esc } from './editor.js';

/** The colours of the screen, turned into ink on white paper. */
const PAPER = {
  '#566579': '#111', '#121923': '#fff', '#263242': '#999', '#3a4757': '#999', '#24504b': '#b5b5b5', '#0e131b': '#fff',
  '#4b3f6b': '#6b4fa0', '#4a5361': '#555', '#b48cff': '#6b4fa0', '#5f6b7a': '#333', '#8a97a8': '#111',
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
  line() { return { stroke: PAPER[this.strokeStyle] || this.strokeStyle, 'stroke-width': this.lineWidth, 'stroke-dasharray': this.dash }; }
  ink() { return PAPER[this.fillStyle] || this.fillStyle; }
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
