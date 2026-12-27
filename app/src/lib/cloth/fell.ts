/**
 * A disk as cloth on a loom: used space is woven, free space is thread still waiting, and the fell line is the edge
 * between them. This module draws and moves it. It knows no Svelte and no volume, only a fraction and thread colours.
 *
 * Threads keep the product's one rule (app/viz/colour.js): the tier's metal runs down, and what runs across is meaning.
 * A whole disk has no single label, so the thread that runs across stays undyed.
 */
export interface Threads {
  ground: string;
  /** Runs across: undyed, and what is left bare on the free side. */
  across: string;
  /** Runs down: the tier's metal, or null when the tier is unknown (then it is only marked, not drawn as a metal). */
  down: string | null;
  unknown: string;
  /** The fell line and its light. */
  edge: string;
}
export interface Cloth { used: number | null; threads: Threads }

type Rgb = [number, number, number];
const rgb = (hex: string): Rgb => { const v = parseInt(hex.trim().slice(1), 16); return [(v >> 16) & 255, (v >> 8) & 255, v & 255]; };
/** Lighten (k > 0) or darken (k < 0) one thread within its own colour. */
function toneRgb(colour: Rgb, k: number, alpha = 1): string {
  return `rgb(${colour.map((c) => Math.round(k >= 0 ? c + (255 - c) * k : c * (1 + k))).join(' ')} / ${alpha})`;
}
const tone = (hex: string, k: number, alpha = 1): string => toneRgb(rgb(hex), k, alpha);
/** A repeatable 0..1 for thread n, so the same cloth is drawn the same way every time. */
const grain = (n: number, salt: number): number => (Math.imul(n + 1, 73856093) ^ Math.imul(salt, 19349663)) >>> 0;
const jitter = (n: number, salt: number): number => (grain(n, salt) % 101) / 100 - 0.5;

/** Weaves the rectangle (0, 0, w, h) with threads `pitch` px apart. */
export function weave(g: CanvasRenderingContext2D, w: number, h: number, pitch: number, t: Threads): void {
  const wide = pitch * 0.8;
  const across = rgb(t.across), down = t.down === null ? null : rgb(t.down);
  g.fillStyle = t.ground;
  g.fillRect(0, 0, w, h);
  for (let j = 0; j * pitch < h; j++) {
    g.fillStyle = toneRgb(across, -0.38 + jitter(j, 1) * 0.16);
    g.fillRect(0, j * pitch, w, wide);
  }
  // A column's colour never varies between crossings; unknown dots share one style.
  if (down === null) g.fillStyle = tone(t.unknown, 0, 0.6);
  for (let i = 0; i * pitch < w; i++) {
    const x = i * pitch;
    const strand = down === null ? null : toneRgb(down, jitter(i, 2) * 0.34 - 0.2);
    for (let j = i % 2; j * pitch < h; j += 2) {
      const y = j * pitch - pitch * 0.28;
      if (strand === null) { g.fillRect(x + wide * 0.3, j * pitch + wide * 0.3, wide * 0.4, wide * 0.4); continue; }
      g.fillStyle = strand;
      g.fillRect(x, y, wide, pitch * 1.36);
      g.fillStyle = 'rgb(255 255 255 / 0.16)';
      g.fillRect(x, y, Math.max(1, wide * 0.3), pitch * 1.36);
      g.fillStyle = 'rgb(0 0 0 / 0.34)';
      g.fillRect(x, y + pitch * 1.26, wide, pitch * 0.12);
    }
  }
}

/** Bare threads from x to the right edge; dotted ones when the fraction is unknown. */
function bare(g: CanvasRenderingContext2D, from: number, w: number, h: number, pitch: number, t: Threads, bend: (thread: number) => number): void {
  g.strokeStyle = tone(t.across, 0.12);
  g.lineWidth = Math.max(1, pitch * 0.12);
  for (let j = 0; j * pitch < h; j++) {
    const y = j * pitch + pitch * 0.4;
    g.beginPath();
    g.moveTo(from, y);
    g.quadraticCurveTo((from + w) / 2, y + bend(j) * 2, w, y);
    g.stroke();
  }
}

/** The whole picture at rest: a small cloth beside a disk's name. */
export function drawStill(g: CanvasRenderingContext2D, w: number, h: number, pitch: number, c: Cloth): void {
  g.clearRect(0, 0, w, h);
  if (c.used === null) return; // the frame's dotted edge says unknown; nothing is drawn that could read as a level
  g.fillStyle = c.threads.ground;
  g.fillRect(0, 0, w, h);
  const fell = w * c.used;
  bare(g, fell, w, h, pitch, c.threads, () => 0);
  g.save(); g.beginPath(); g.rect(0, 0, fell, h); g.clip(); weave(g, w, h, pitch, c.threads); g.restore();
  g.fillStyle = c.threads.edge;
  g.fillRect(Math.max(0, fell - 1), 0, 2, h);
}

/** Threads a pointer crossed between two heights: the ones it plucks. */
export function crossed(from: number, to: number, pitch: number): number[] {
  const a = Math.floor(Math.min(from, to) / pitch);
  const b = Math.floor(Math.max(from, to) / pitch);
  return Array.from({ length: b - a }, (_, i) => a + 1 + i);
}
/** How far a plucked thread stands from rest, `ms` after the pluck. */
export function swing(ms: number, height = 7): number {
  const s = ms / 1000;
  return height * Math.exp(-2.6 * s) * Math.cos(34 * s);
}
const STILL_AFTER = 1900;

/** The large cloth. It draws only while something moves, and jumps straight to the end when motion is reduced. */
export class FellLine {
  #g: CanvasRenderingContext2D;
  #w = 0;
  #h = 0;
  #pitch = 14;
  #art = document.createElement('canvas');
  #cloth: Cloth | null = null;
  #at = 0;
  #plucked = new Map<number, number>();
  #light: [number, number] | null = null;
  #lastY: number | null = null;
  #frame = 0;
  #reduced = matchMedia('(prefers-reduced-motion: reduce)');

  constructor(private readonly canvas: HTMLCanvasElement) {
    this.#g = canvas.getContext('2d')!;
    this.#reduced.addEventListener('change', this.#calm);
  }
  /** Motion was turned off while something moved: everything is at its end at once. */
  #calm = (): void => {
    if (!this.#reduced.matches) return;
    this.#plucked.clear(); this.#light = null; this.#lastY = null; this.#at = this.#cloth?.used ?? 0;
    this.#wake();
  };

  set(c: Cloth): void {
    const same = JSON.stringify(this.#cloth?.threads) === JSON.stringify(c.threads);
    this.#cloth = c;
    if (!same) this.#paint();
    // An unknown level is never on the way from the last one: the old disk's cloth is gone at once (invariant 4).
    if (c.used === null || this.#reduced.matches) this.#at = c.used ?? 0;
    this.#wake();
  }
  resize(): void {
    const box = this.canvas.getBoundingClientRect();
    const dpr = Math.min(devicePixelRatio || 1, 2);
    if (!box.width || !box.height) return;
    this.#w = box.width; this.#h = box.height; this.#pitch = box.width < 600 ? 10 : 14;
    this.canvas.width = Math.round(box.width * dpr); this.canvas.height = Math.round(box.height * dpr);
    this.#g.setTransform(dpr, 0, 0, dpr, 0, 0);
    this.#paint();
    this.#wake();
  }
  /** A pointer at (x, y) carries the light, and plucks the bare threads it crosses. */
  touch(x: number, y: number): void {
    if (this.#reduced.matches) return;
    this.#light = [x, y];
    if (this.#lastY !== null && x > this.#at * this.#w && this.#cloth?.used !== null) for (const j of crossed(this.#lastY, y, this.#pitch)) this.#plucked.set(j, performance.now());
    this.#lastY = y;
    this.#wake();
  }
  leave(): void { this.#light = null; this.#lastY = null; this.#wake(); }
  destroy(): void { cancelAnimationFrame(this.#frame); this.#reduced.removeEventListener('change', this.#calm); }

  #paint(): void {
    if (!this.#cloth || !this.#w) return;
    this.#art.width = this.canvas.width; this.#art.height = this.canvas.height;
    const a = this.#art.getContext('2d')!;
    const k = this.canvas.width / this.#w;
    a.setTransform(k, 0, 0, k, 0, 0);
    weave(a, this.#w, this.#h, this.#pitch, this.#cloth.threads);
  }
  #wake(): void { if (!this.#frame && this.#w) this.#frame = requestAnimationFrame((now) => this.#draw(now)); }
  #draw(now: number): void {
    this.#frame = 0;
    const c = this.#cloth;
    if (!c) return;
    const g = this.#g, w = this.#w, h = this.#h, t = c.threads;
    let moving = false;
    g.globalCompositeOperation = 'source-over';
    g.fillStyle = t.ground;
    g.fillRect(0, 0, w, h);
    const goal = c.used ?? 0;
    if (Math.abs(goal - this.#at) > 0.0006) { this.#at += (goal - this.#at) * 0.085; moving = true; } else this.#at = goal;
    const fell = w * this.#at;
    if (c.used === null) g.setLineDash([2, 9]);
    bare(g, fell, w, h, this.#pitch, t, (j) => {
      const since = now - (this.#plucked.get(j) ?? -Infinity);
      if (since > STILL_AFTER) { this.#plucked.delete(j); return 0; }
      moving = true;
      return swing(since);
    });
    g.setLineDash([]);
    if (fell > 0.5) {
      g.save(); g.beginPath(); g.rect(0, 0, fell, h); g.clip(); g.drawImage(this.#art, 0, 0, w, h); g.restore();
    }
    const [lx, ly] = this.#light ?? [w * 0.62, h * 0.26];
    const glow = g.createRadialGradient(lx, ly, 0, lx, ly, Math.max(260, w * 0.36));
    glow.addColorStop(0, tone(t.edge, 0.55, 0.5)); glow.addColorStop(1, tone(t.edge, 0.3, 0));
    g.globalCompositeOperation = 'soft-light'; g.fillStyle = glow; g.fillRect(0, 0, w, h); g.fillRect(0, 0, w, h);
    const dusk = g.createRadialGradient(lx, ly, w * 0.08, lx, ly, w * 0.8);
    dusk.addColorStop(0, 'rgb(255 255 255)'); dusk.addColorStop(1, 'rgb(58 57 72)');
    g.globalCompositeOperation = 'multiply'; g.fillStyle = dusk; g.fillRect(0, 0, w, h);
    if (fell > 0.5) {
      const line = g.createLinearGradient(fell - 90, 0, fell + 50, 0);
      line.addColorStop(0, tone(t.edge, 0, 0)); line.addColorStop(0.64, tone(t.edge, 0.1, 0.5)); line.addColorStop(1, tone(t.edge, 0, 0));
      g.globalCompositeOperation = 'screen'; g.fillStyle = line; g.fillRect(fell - 90, 0, 140, h);
      g.globalCompositeOperation = 'source-over'; g.fillStyle = tone(t.edge, 0.25); g.fillRect(fell - 1.5, 0, 3, h);
    }
    g.globalCompositeOperation = 'source-over';
    if (moving) this.#wake();
  }
}
