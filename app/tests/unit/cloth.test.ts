import { describe, expect, it } from 'vitest';
import { crossed, drawStill, swing, weave, type Threads } from '../../src/lib/cloth/fell';

const threads: Threads = { ground: '#101010', across: '#c0c0c0', down: '#cc8844', unknown: '#888888', edge: '#ffcc66' };

/** Records what was filled and clipped; every other canvas call is accepted and ignored. */
function canvas() {
  const calls: [string, ...unknown[]][] = [];
  const g = new Proxy({} as Record<string, unknown>, {
    get: (own, k: string) => own[k] ?? ((...a: unknown[]) => { calls.push([k, ...a]); }),
    set: (own, k: string, v) => { own[k] = v; return true; },
  });
  return { g: g as unknown as CanvasRenderingContext2D, calls };
}

describe('the cloth', () => {
  it('ends where the used space ends', () => {
    const { g, calls } = canvas();
    drawStill(g, 200, 20, 5, { used: 0.6, threads });
    expect(calls).toContainEqual(['rect', 0, 0, 120, 20]); // woven up to here, bare threads after it
    expect(calls).toContainEqual(['fillRect', 119, 0, 2, 20]); // the fell line itself
  });

  it('draws nothing at all when the fill level is unknown, not an empty disk', () => {
    const { g, calls } = canvas();
    drawStill(g, 200, 20, 5, { used: null, threads });
    expect(calls).toEqual([['clearRect', 0, 0, 200, 20]]);
  });
});

describe('woven colour work', () => {
  function counted(value: string, count: {reads: number}): string {
    // The renderer only trims/reads a colour. Count these operations without changing the colour itself.
    const colour = new String(value);
    colour.trim = () => { count.reads++; return value.trim(); };
    return colour as unknown as string;
  }
  it('reads palette colours once per weave rather than once per crossing', () => {
    const { g } = canvas();
    const across = {reads: 0}, down = {reads: 0}, unknown = {reads: 0};
    weave(g, 240, 120, 5, {...threads, across: counted(threads.across, across), down: counted(threads.down!, down), unknown: counted(threads.unknown, unknown)});
    expect([across.reads, down.reads, unknown.reads]).toEqual([1, 1, 0]);
    across.reads = down.reads = unknown.reads = 0;
    weave(g, 240, 120, 5, {...threads, down: null, across: counted(threads.across, across), unknown: counted(threads.unknown, unknown)});
    expect([across.reads, down.reads, unknown.reads]).toEqual([1, 0, 1]);
  });

  it('paints unknown residency dots in a single style without treating them as known', () => {
    let style = '', assignments = 0;
    const dots: number[][] = [];
    const g = {
      set fillStyle(v: string) { style = v; assignments++; },
      fillRect(...rect: number[]) { if (style === 'rgb(136 136 136 / 0.6)') dots.push(rect); },
    } as unknown as CanvasRenderingContext2D;
    weave(g, 40, 20, 5, {...threads, down: null});
    expect(dots).toHaveLength(16);
    expect(dots[0]).toEqual([1.2, 1.2, 1.6, 1.6]);
    expect(dots.at(-1)).toEqual([36.2, 16.2, 1.6, 1.6]);
    expect(assignments).toBe(6); // ground, four across threads, one unknown style
  });
});

describe('plucked threads', () => {
  it('are the ones the pointer crossed, in either direction, and none when it stayed between two', () => {
    expect(crossed(12, 47, 10)).toEqual([2, 3, 4]);
    expect(crossed(47, 12, 10)).toEqual([2, 3, 4]);
    expect(crossed(12, 18, 10)).toEqual([]);
  });
  it('swing hard at first and are at rest within two seconds', () => {
    expect(swing(0)).toBe(7);
    expect(Math.abs(swing(1900))).toBeLessThan(0.06);
  });
});
