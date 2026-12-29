export interface Box { left: number; top: number; right: number; bottom: number }

/** Arrow keys on a wall of tiles: the tile in that direction that stands closest, or null at the edge and for other keys. */
export function nearest(key: string, at: number, tiles: readonly Box[]): number | null {
  if (key === 'Home' || key === 'End') return tiles.length ? (key === 'Home' ? 0 : tiles.length - 1) : null;
  const from = tiles[at];
  if (!from) return null;
  if (key === 'ArrowRight') return at + 1 < tiles.length ? at + 1 : null;
  if (key === 'ArrowLeft') return at > 0 ? at - 1 : null;
  if (key !== 'ArrowDown' && key !== 'ArrowUp') return null;
  const x = (from.left + from.right) / 2;
  let best: number | null = null;
  let leastAway = Infinity;
  let leastAside = Infinity;
  tiles.forEach((t, i) => {
    const away = key === 'ArrowDown' ? t.top - from.bottom : from.top - t.bottom;
    if (away < 0) return;
    const aside = Math.max(t.left - x, x - t.right, 0);
    if (!Number.isFinite(away) || !Number.isFinite(aside)) return;
    // Select the nearest row first; compare horizontal distance only within it.
    if (away < leastAway || (away === leastAway && aside < leastAside)) {
      leastAway = away;
      leastAside = aside;
      best = i;
    }
  });
  return best;
}
