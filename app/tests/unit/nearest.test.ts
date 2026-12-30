import { expect, it } from 'vitest';
import { nearest } from '../../src/lib/shell/nearest';

// three wide tiles over two wider ones
const box = (left: number, top: number, w: number) => ({ left, top, right: left + w, bottom: top + 40 });
const wall = [box(0, 0, 100), box(110, 0, 100), box(220, 0, 100), box(0, 60, 155), box(165, 60, 155)];

it('goes to the tile under or over this one, and stops at the edges', () => {
  expect(nearest('ArrowDown', 2, wall)).toBe(4);
  expect(nearest('ArrowDown', 0, wall)).toBe(3);
  expect(nearest('ArrowUp', 4, wall)).toBe(2);
  expect(nearest('ArrowUp', 1, wall)).toBeNull();
  expect(nearest('ArrowDown', 4, wall)).toBeNull();
});
it('reads on to the next row with left and right, and jumps to the ends', () => {
  expect(nearest('ArrowRight', 2, wall)).toBe(3);
  expect(nearest('ArrowLeft', 0, wall)).toBeNull();
  expect([nearest('Home', 3, wall), nearest('End', 0, wall)]).toEqual([0, 4]);
  expect(nearest('x', 0, wall)).toBeNull();
  expect(nearest('ArrowDown', -1, wall)).toBeNull();
});

it('does not skip a nearer row on a wide tile wall', () => {
  const down = [box(0, 0, 20), box(1100, 41, 20), box(0, 42, 40)];
  expect(nearest('ArrowDown', 0, down)).toBe(1);
  const up = [box(0, 82, 20), box(1100, 41, 20), box(0, 40, 40)];
  expect(nearest('ArrowUp', 0, up)).toBe(1);
});

it('uses horizontal distance only within the same row, keeping stable ties', () => {
  const sameRow = [box(100, 0, 20), box(0, 41, 20), box(200, 41, 20), box(105, 41, 20)];
  expect(nearest('ArrowDown', 0, sameRow)).toBe(3);
  expect(nearest('ArrowDown', 0, sameRow.slice(0, 3))).toBe(1);
  expect(nearest('ArrowDown', 0, [sameRow[0]!, box(NaN, 41, 20), box(105, 42, 20)])).toBe(2);
});
