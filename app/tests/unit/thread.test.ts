import { expect, it } from 'vitest';
import { threadPath } from '../../src/lib/cloth/thread';

/** Every point the path names, in order. */
const points = (d: string) => {
  const out: [number, number][] = [];
  let x = 0, y = 0;
  for (const [, op, rest] of d.matchAll(/([MHVQ])([^MHVQ]*)/g)) {
    const v = rest!.trim().split(/[ ,]+/).map(Number);
    if (op === 'H') x = v[0]!; else if (op === 'V') y = v[0]!; else [x, y] = [v.at(-2)!, v.at(-1)!];
    out.push([x, y]);
  }
  return out;
};

it('runs from the line to its disk by way of the margin and the gap under the disks', () => {
  const p = points(threadPath({ from: { x: 44, y: 500 }, to: { x: 300, y: 200 }, margin: 22, gap: 8 }));
  expect(p[0]).toEqual([44, 500]);
  expect(p.at(-1)).toEqual([300, 200]);
  expect(Math.min(...p.map(([x]) => x))).toBe(22);
  // it only leaves the margin in the gap: never across what stands between the disks and the line
  expect(p.slice(1).filter(([x]) => x > 44).every(([, y]) => y <= 208 && y >= 200)).toBe(true);
});

it('stays a clean line when the disk is right above the margin, and when there is hardly any room', () => {
  for (const to of [{ x: 22, y: 200 }, { x: 10, y: 200 }]) {
    const p = points(threadPath({ from: { x: 24, y: 212 }, to, margin: 22, gap: 8 }));
    expect(p.flat().every(Number.isFinite)).toBe(true);
    expect(p.at(-1)).toEqual([to.x, to.y]);
  }
});
