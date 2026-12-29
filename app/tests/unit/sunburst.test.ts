import { afterEach, describe, expect, it, vi } from 'vitest';
import { createSunburst } from '../../viz/sunburst.js';
import type { Palette, SliceLike } from '../../viz/types.js';

const RINGS = 4;

function makeCtx() {
  const arcs: number[] = [], texts: string[] = [], measurements: string[] = [];
  const noop = () => {};
  return {
    arcs,
    texts, measurements, font: '',
    arc: (_x: number, _y: number, r: number) => { arcs.push(r); },
    beginPath: noop,
    createRadialGradient: () => ({ addColorStop: noop }),
    moveTo: noop,
    lineTo: noop,
    stroke: noop,
    fill: noop,
    fillRect: noop,
    clearRect: noop,
    save: noop,
    restore: noop,
    clip: noop,
    translate: noop,
    rotate: noop,
    drawImage: noop,
    fillText: (t: string) => { texts.push(t); },
    setTransform: noop,
    setLineDash: noop,
    measureText(t: string) {
      measurements.push(t);
      return { width: t.length * (this.font.startsWith('20px') ? 10 : 5) };
    },
  };
}

const palette: Palette = {
  ink: '#101010', frame: '#1a1a1a', head: '#222222', scrim: '#000000', label: '#ffffff',
  labelDim: '#999999', fringe: '#333333', loose: '#444444', cursor: '#ff0000', hover: '#00ff00',
  shuttle: '#0000ff', track: '#555555', scale: '#666666',
  dyes: ['#e6194b', '#3cb44b'], undyed: '#808080', neutral: '#777777',
  metals: ['#ff8c00', '#ffd700', '#4682b4'], hollow: '#888888', permission: '#00ffff', unknown: '#123456',
  fontDisplay: '12px sans-serif', fontHead: '12px sans-serif', fontLabel: '11px sans-serif',
  fontNum: '11px sans-serif', fontSmall: '10px sans-serif',
};

// An anchor with no children lets the renderer paint the centre and ring tracks.
const slice: SliceLike = {
  anchor_node_id: 'root', basis: 'logical', complete: true, truncated: false,
  nodes: [{
    node_id: 'root', parent: null, kind: 'atlas', name: 'root', depth: 0,
    size_bytes: '0', size_unknown_files: 0, logical_bytes: '0', allocated_bytes: '0',
    files: 0, dirs: 0, child_count: 0, folded_count: null, coverage: 'complete', live: false,
    threads: {
      meaning: { state: 'none', label: null },
      residency: { volume_id: null, tier: null, tier_basis: 'unknown' },
      permission: { state: 'granted', reason: null },
    },
  }],
};

function draw(width: number, height: number, shown: SliceLike = slice, inspect?: (
  sb: ReturnType<typeof createSunburst>, main: ReturnType<typeof makeCtx>, bounds: { width: number; height: number }
) => void) {
  vi.stubGlobal('window', { devicePixelRatio: 1 });
  vi.stubGlobal('requestAnimationFrame', () => 0);
  vi.stubGlobal('cancelAnimationFrame', () => {});
  vi.stubGlobal('ResizeObserver', class {
    private cb: () => void;
    constructor(cb: () => void) { this.cb = cb; }
    observe() { this.cb(); }
    disconnect() {}
  });
  vi.stubGlobal('Path2D', class { moveTo() {} arc() {} closePath() {} });
  vi.stubGlobal('document', {
    createElement: () => ({ width: 0, height: 0, getContext: () => makeCtx() }),
  });

  const main = makeCtx();
  const bounds = { left: 0, top: 0, width: 1, height: 1 };
  const canvas = Object.assign(new EventTarget(), {
    width: 0,
    height: 0,
    style: {},
    getBoundingClientRect: () => bounds,
    getContext: () => main,
  });
  const sb = createSunburst(canvas as unknown as HTMLCanvasElement, { palette, rings: RINGS });
  try {
    sb.setSlice(shown);
    bounds.width = width;
    bounds.height = height;
    sb.resize();
    sb.renderFrame();
    inspect?.(sb, main, bounds);
    return main;
  } finally {
    sb.destroy();
  }
}

afterEach(() => vi.unstubAllGlobals());

describe('sunburst resize geometry', () => {
  it.each([
    { width: 200, height: 200, centre: 31, tracks: [41, 49, 57, 65] },
    { width: 100, height: 100, centre: 31, tracks: [34.5, 36, 37.5, 39] },
    { width: 400, height: 500, centre: 36.84, tracks: [70.38, 101.92, 133.46, 165] },
  ])('paints the centre and ring tracks after resizing to $width by $height', ({ width, height, centre, tracks }) => {
    const { arcs } = draw(width, height);
    for (const radius of [centre, ...tracks]) {
      expect(arcs).toContainEqual(expect.closeTo(radius, 8));
    }
  });
});

// #1159: the centre names the anchor's size; null is "not established", never 0.
it('writes "size unknown" at the centre when the anchor has no established totals', () => {
  const unread = { ...slice.nodes[0]!, coverage: 'partial', size_bytes: null, logical_bytes: null, allocated_bytes: null, files: null, dirs: null, child_count: null };
  expect(draw(200, 200, { ...slice, nodes: [unread] }).texts).toContain('size unknown');
  expect(draw(200, 200).texts).not.toContain('size unknown');
});

// Rotation only moves labels: it does not give a radial label a different amount of room.
it('orbits without refitting long names, but refits after a resize, font or slice change', () => {
  const root = slice.nodes[0]!;
  const label = 'Example synthetic project '.repeat(5);
  const fixture = (name: string): SliceLike => ({ ...slice, nodes: [
    { ...root, size_bytes: '32', child_count: 32 },
    ...Array.from({ length: 32 }, (_, i) => ({
      ...root, node_id: 'd' + i, name: i === 0 ? name : 'd' + i, parent: 0,
      kind: 'dir' as const, depth: 1, size_bytes: '1',
    })),
  ] });
  draw(800, 800, fixture(label), (sb, ctx, bounds) => {
    const drawn = (prefix: string) => ctx.texts.find(t => t.startsWith(prefix));
    const first = drawn('Exam');
    expect(first).toMatch(/^Exam.*…$/);
    const nextFrame = () => { ctx.measurements.length = 0; ctx.texts.length = 0; sb.renderFrame(); };
    sb.rotateBy(0.26);
    nextFrame();
    expect(drawn('Exam')).toBe(first);
    expect(ctx.measurements.filter(t => t.startsWith('Exam'))).toEqual([]);

    bounds.width = bounds.height = 1000;
    sb.resize();
    nextFrame();
    const larger = drawn('Exam');
    expect(larger!.length).toBeGreaterThan(first!.length);
    sb.setTheme({ ...palette, fontLabel: '20px sans-serif' });
    nextFrame();
    expect(drawn('Exam')!.length).toBeLessThan(larger!.length);
    sb.setSlice(fixture('Other synthetic project '.repeat(5)), { animate: false });
    nextFrame();
    expect(drawn('Exam')).toBeUndefined();
    expect(drawn('Oth')).toMatch(/^Oth.*…$/);
  });
});

it('a zoom ends while the folder it goes into is read again and again', () => {
  const node = (node_id: string, parent: number | null, size: string) => ({ ...slice.nodes[0]!, node_id, parent, name: node_id, kind: 'dir' as const, depth: parent === null ? 0 : 1, size_bytes: size, logical_bytes: size, child_count: 1 });
  const outer = { ...slice, nodes: [node('top', null, '10'), node('inner', 0, '10')], anchor_node_id: 'top' } as SliceLike;
  const inner = (child: string) => ({ ...slice, nodes: [node('inner', null, '10'), node(child, 0, '10')], anchor_node_id: 'inner' }) as SliceLike;
  let now = 0;
  const clock = vi.spyOn(performance, 'now').mockImplementation(() => now);
  try {
    draw(400, 400, outer, (sb) => {
      let frame: ((at: number) => void) | undefined;
      vi.stubGlobal('requestAnimationFrame', (next: (at: number) => void) => { frame = next; return 1; });
      sb.setSlice(inner('first'));
      for (const at of [300, 600, 900]) {
        now = at;
        frame!(at);
        if (at < 900) sb.setSlice(inner(`read-${at}`));
      }
      expect(sb.info('top')).toBeNull();
      expect(sb.info('first')).toBeNull();
      expect(sb.info('read-600')).toMatchObject({ id: 'read-600' });
    });
  } finally { clock.mockRestore(); }
});

it('nothing moves when the open folder is read again, and a zoom out of the one below ends', () => {
  const node = (node_id: string, parent: number | null) => ({ ...slice.nodes[0]!, node_id, parent, name: node_id, kind: 'dir' as const, depth: parent === null ? 0 : 1, size_bytes: '10', logical_bytes: '10', child_count: 1 });
  const top = { ...slice, nodes: [node('top', null), node('inner', 0)], anchor_node_id: 'top' } as SliceLike;
  const inner = { ...slice, nodes: [node('inner', null), node('leaf', 0)], anchor_node_id: 'inner' } as SliceLike;
  let now = 0;
  const clock = vi.spyOn(performance, 'now').mockImplementation(() => now);
  try {
    draw(400, 400, inner, (sb) => {
      let frame: ((at: number) => void) | null = null;
      vi.stubGlobal('requestAnimationFrame', (next: (at: number) => void) => { frame = next; return 1; });
      /** Whether another frame is wanted after this one: something still moves. */
      const moves = (at: number) => { now = at; const run = frame!; frame = null; run(at); return frame !== null; };
      sb.setSlice(inner);
      expect(moves(0)).toBe(false);
      sb.setSlice(top);
      expect(moves(300)).toBe(true);
      sb.setSlice(top);
      expect(moves(600)).toBe(true);
      sb.setSlice(top);
      expect(moves(900)).toBe(false);
    });
  } finally { clock.mockRestore(); }
});
