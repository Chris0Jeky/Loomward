import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { Drawer, step } from '../../src/lib/shell/drawer.svelte';

beforeEach(() => { vi.useFakeTimers(); });
afterEach(() => { vi.useRealTimers(); });
const make = () => new Drawer<'a' | 'b'>({ first: 100, next: 50, leave: 200 });

it('a press opens a group, moves to another, and closes the one on show', () => {
  const d = make();
  d.press('a'); expect(d.open).toBe('a');
  d.press('b'); expect(d.open).toBe('b');
  d.press('b'); expect(d.open).toBe(null);
});

it('a resting mouse opens after a pause and the drawer closes after the mouse leaves', () => {
  const d = make();
  d.rest('a', 'mouse'); vi.advanceTimersByTime(99); expect(d.open).toBe(null);
  vi.advanceTimersByTime(1); expect(d.open).toBe('a');
  d.leave('mouse'); vi.advanceTimersByTime(199); expect(d.open).toBe('a');
  d.hold(); vi.advanceTimersByTime(500); expect(d.open).toBe('a'); // back over the drawer in time
  d.leave('mouse'); vi.advanceTimersByTime(200); expect(d.open).toBe(null);
});

it('a mouse that only passes over opens nothing', () => {
  const d = make();
  d.rest('a', 'mouse'); vi.advanceTimersByTime(60); d.leave('mouse');
  vi.advanceTimersByTime(1000); expect(d.open).toBe(null);
});

it('a press on a group the mouse opened keeps it, and leaving no longer closes it', () => {
  const d = make();
  d.rest('a', 'mouse'); vi.advanceTimersByTime(100);
  d.press('a'); expect(d.open).toBe('a');
  d.leave('mouse'); vi.advanceTimersByTime(1000); expect(d.open).toBe('a');
  d.press('a'); expect(d.open).toBe(null);
});

it('a drawer the mouse opened stays once something inside has the focus', () => {
  const d = make();
  d.rest('a', 'mouse'); vi.advanceTimersByTime(100);
  d.keep(); d.leave('mouse'); vi.advanceTimersByTime(1000);
  expect(d.open).toBe('a');
  d.close();
  d.rest('a', 'mouse'); vi.advanceTimersByTime(100);
  d.leave('mouse'); d.keep(); vi.advanceTimersByTime(1000); // the mouse had already left
  expect(d.open).toBe('a');
});

it('touch and pen never open by resting', () => {
  const d = make();
  d.rest('a', 'touch'); d.rest('a', 'pen'); vi.advanceTimersByTime(1000);
  expect(d.open).toBe(null);
});

it('a close cancels an opening that was on its way', () => {
  const d = make();
  d.rest('a', 'mouse'); d.close(); vi.advanceTimersByTime(1000);
  expect(d.open).toBe(null);
});

it('arrow keys wrap, Home and End jump, and other keys or an unknown place do nothing', () => {
  expect(step('ArrowDown', 2, 3)).toBe(0);
  expect(step('ArrowUp', 0, 3)).toBe(2);
  expect(step('Home', 2, 3)).toBe(0);
  expect(step('End', 0, 3)).toBe(2);
  expect(step('a', 0, 3)).toBe(null);
  expect(step('ArrowDown', -1, 3)).toBe(null);
  expect(step('ArrowDown', 0, 0)).toBe(null);
});
