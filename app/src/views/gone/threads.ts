import type { Box, Fate } from './model';

/** The colours of the theme, read by the caller. */
export interface Dyes { warp: string; cloth: string; danger: string; accent: string; unknown: string }
/** One tile as drawn: `out` is pulled out, `fates` what its threads come to (null while the answer is awaited). */
export interface Patch { box: Box; out: boolean; fates: ((n: number) => Fate[]) | null }
/** Where equal files stay: a tile, or null for a place that is not drawn. */
export interface Haven { patch: number | null; files: number }

type State = 'home' | 'pulled' | Fate;
interface Cell { patch: number; hx: number; hy: number; odd: boolean; r: number; state: State; x: number; y: number; sx: number; sy: number; tx: number; ty: number; t: number; wait: number }

/** Fixed noise for a thread: the same picture every time. */
const noise = (n: number): number => {
  n = Math.imul(n ^ (n >>> 15), 2246822519);
  n = Math.imul(n ^ (n >>> 13), 3266489917);
  return ((n ^ (n >>> 16)) >>> 0) / 4294967296;
};

/** The cloth of If it were gone: pull a tile out and what is only there falls. It illustrates; the numbers are said in words. */
export class Threads {
  private g: CanvasRenderingContext2D;
  private cells: Cell[] = [];
  private patches: Patch[] = [];
  private dyes: Dyes | null = null;
  private w = 0;
  private h = 0;
  private u = 9;
  private raf = 0;
  private last = 0;
  private still = matchMedia('(prefers-reduced-motion: reduce)');
  private onStill = () => { if (this.still.matches) this.end(); };

  constructor(private canvas: HTMLCanvasElement) {
    this.g = canvas.getContext('2d')!;
    this.still.addEventListener('change', this.onStill);
  }
  destroy(): void {
    cancelAnimationFrame(this.raf);
    this.raf = 0;
    this.still.removeEventListener('change', this.onStill);
  }

  /** New places for the tiles, or a new size: everything stands where it belongs at once. */
  lay(w: number, h: number, unit: number, patches: Patch[], havens: Haven[], dyes: Dyes): void {
    const dpr = Math.min(devicePixelRatio || 1, 2);
    this.canvas.width = Math.round(w * dpr);
    this.canvas.height = Math.round(h * dpr);
    this.g.setTransform(dpr, 0, 0, dpr, 0, 0);
    Object.assign(this, { w, h, u: unit });
    this.cells = [];
    patches.forEach(({ box }, patch) => {
      const cols = Math.floor(box.w / unit), rows = Math.floor(box.h / unit);
      for (let k = 0; k < cols * rows; k++) {
        const col = k % cols, row = Math.floor(k / cols);
        const hx = box.x + col * unit + (box.w - cols * unit) / 2, hy = box.y + row * unit + (box.h - rows * unit) / 2;
        this.cells.push({ patch, hx, hy, odd: (col + row) % 2 === 1, r: noise(this.cells.length + 1), state: 'home', x: hx, y: hy, sx: hx, sy: hy, tx: hx, ty: hy, t: 1, wait: 0 });
      }
    });
    this.set(patches, havens, dyes);
    this.end();
  }

  set(patches: Patch[], havens: Haven[], dyes: Dyes): void {
    this.patches = patches;
    this.dyes = dyes;
    const u = this.u, columns = Math.max(1, Math.floor((this.w - 16) / u)), heap = new Array<number>(columns).fill(0);
    const own = patches.map(() => [] as Cell[]);
    for (const c of this.cells) own[c.patch]!.push(c);
    const fall: [Cell, State, number, number][] = [];
    const total = havens.reduce((a, x) => a + x.files, 0);
    own.forEach((cells, p) => {
      const { out, fates } = patches[p]!, fate = out && fates ? fates(cells.length) : [];
      cells.forEach((c, k) => {
        const state: State = !out ? 'home' : fate[k] ?? 'pulled';
        let tx = c.hx, ty = c.hy;
        if (state === 'safe') {
          let at = c.r * total, i = 0;
          while (i < havens.length - 1 && at >= havens[i]!.files) at -= havens[i++]!.files;
          const there = havens[i]?.patch ?? null, stand = there === null ? undefined : own[there];
          if (stand?.length) { const q = stand[Math.floor(noise(k + 7) * stand.length)]!; tx = q.hx; ty = q.hy; }
          else ty = -3 * u; // it stays in a place that is not drawn
        } else if (state === 'lost') {
          const near = Math.max(0, Math.min(columns - 1, Math.floor(c.hx / u + (c.r - 0.5) * 26)));
          let b = near;
          for (let j = Math.max(0, near - 9); j < Math.min(columns, near + 10); j++) if (heap[j]! < heap[b]!) b = j;
          tx = 8 + b * u;
          ty = heap[b]!++; // its place in the pile; the height comes when the pile is known
        }
        fall.push([c, state, tx, ty]);
      });
    });
    const pitch = Math.min(u * 0.62, (this.h * 0.42) / Math.max(1, ...heap)); // a large loss is a dense pile, not one over the whole picture
    for (const [c, state, tx, at] of fall) {
      const ty = state === 'lost' ? this.h - 30 - (at + 1) * pitch : at;
      if (state === c.state && Math.abs(tx - c.tx) < 1 && Math.abs(ty - c.ty) < 1) continue;
      Object.assign(c, { sx: c.x, sy: c.y, tx, ty, state, t: 0, wait: state === 'lost' ? 0.55 * c.r + 0.25 * (1 - c.hy / this.h) : 0.35 * c.r });
    }
    if (this.still.matches) this.end();
    else if (!this.raf) { this.last = performance.now(); this.raf = requestAnimationFrame(this.frame); }
  }

  private end(): void {
    cancelAnimationFrame(this.raf);
    this.raf = 0;
    for (const c of this.cells) Object.assign(c, { t: 1, wait: 0, x: c.tx, y: c.ty });
    this.draw();
  }
  private frame = (now: number): void => {
    const dt = Math.min(0.04, (now - this.last) / 1000);
    this.last = now;
    let live = false;
    for (const c of this.cells) {
      if (c.t >= 1) continue;
      live = true;
      if (c.wait > 0) { c.wait -= dt; continue; }
      const falls = c.state === 'lost', far = Math.abs(c.tx - c.sx) + Math.abs(c.ty - c.sy) > 1;
      const t = (c.t = Math.min(1, c.t + dt / 0.78)), e = falls ? t * t : 1 - (1 - t) ** 3;
      c.x = c.sx + (c.tx - c.sx) * e + (falls ? Math.sin(t * 9 + c.r * 6) * 5 * (1 - t) : 0);
      c.y = c.sy + (c.ty - c.sy) * e - (falls || !far ? 0 : Math.sin(Math.PI * t) * 50 * (0.4 + c.r));
    }
    this.draw();
    this.raf = live ? requestAnimationFrame(this.frame) : 0;
  };

  private draw(): void {
    const g = this.g, d = this.dyes, u = this.u, tall = u * 0.56;
    if (!d) return;
    g.clearRect(0, 0, this.w, this.h);
    g.fillStyle = d.warp; // the warp shows where cloth is pulled out
    for (const { box: b } of this.patches) for (let x = b.x + u / 2 + 1; x < b.x + b.w - 3; x += u) g.fillRect(x, b.y + 3, 1, b.h - 6);
    for (const above of [false, true]) for (const c of this.cells) {
      const waits = c.wait > 0, moves = c.t < 1 && !waits;
      if ((moves || (c.state === 'lost' && !waits)) !== above || (c.state === 'safe' && c.t >= 1)) continue;
      g.globalAlpha = c.state === 'pulled' ? 0.35 : c.odd ? 1 : 0.72;
      if (!waits && (c.state === 'again' || c.state === 'unknown' || c.state === 'other')) {
        g.strokeStyle = c.state === 'again' ? d.cloth : c.state === 'other' ? d.accent : d.unknown;
        g.setLineDash(c.state === 'unknown' ? [1.5, 1.5] : []);
        g.strokeRect(c.x + 0.5, c.y + 1.5, u - 2.5, tall - 1);
        continue;
      }
      g.fillStyle = waits || c.state === 'home' || c.state === 'pulled' ? d.cloth : c.state === 'lost' ? d.danger : d.accent;
      g.fillRect(c.x, c.y + (c.odd ? 1 : 0), u - 1.4, tall);
    }
    g.globalAlpha = 1;
  }
}
