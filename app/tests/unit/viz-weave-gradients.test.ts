import { afterEach, expect, it, vi } from 'vitest';
import { weaveTile } from '../../viz/weave.js';

afterEach(() => vi.unstubAllGlobals());

it('builds each highlight and shadow at most once per row or column, local to each tile', () => {
  const contexts: { gradients: number; stops: number; rects: number }[] = [];
  class ProbeCanvas {
    private readonly counts = { gradients: 0, stops: 0, rects: 0 };
    constructor() { contexts.push(this.counts); }
    getContext() {
      const counts = this.counts;
      return {
        createLinearGradient() {
          counts.gradients++;
          return { owner: counts, addColorStop() { counts.stops++; } };
        },
        set fillStyle(value: string | { owner: typeof counts }) {
          if (typeof value !== 'string' && value.owner !== counts) throw Error('foreign gradient');
        },
        fillRect() { counts.rects++; },
      };
    }
  }
  vi.stubGlobal('OffscreenCanvas', ProbeCanvas);
  for (const dpr of [1, 2]) {
    weaveTile(dpr, { colour: '#a376bc', alt: null, pattern: 'solid' },
      { colour: '#b48856', pattern: 'metal', tier: 1 }, { ink: '#161616', unknown: '#777777' });
  }
  expect(contexts).toHaveLength(2);
  for (const counts of contexts) {
    // No drawing short-cut: background + 64 crosses, 48 dark wefts, 16
    // under-warps and 32 shadows. Only gradient setup should shrink.
    expect(counts.rects).toBe(161);
    expect(counts.gradients).toBeLessThanOrEqual(32);
    expect(counts.stops).toBeLessThanOrEqual(112);
  }
});
