import { describe, expect, it } from 'vitest';
import { crossed, drawStill, swing, type Threads } from '../../src/lib/cloth/fell';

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
