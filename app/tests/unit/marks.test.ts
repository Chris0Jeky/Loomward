// The plain sentences on the Folder map: each engine state gets its own, and none claims more than was sent.
import { expect, it } from 'vitest';
import { render } from 'svelte/server';
import { coverageSentence, driveSpeed, readReason } from '../../src/lib/format/marks';
import { readLine, tiersOn } from '../../src/views/atlas/shared.svelte';
import Inspector from '../../src/views/atlas/Inspector.svelte';
import { buildTree } from '../../viz/layout.js';
import { nodeInfo } from '../../viz/woven-treemap.js';
import type { Palette, SliceNodeLike } from '../../viz/types.js';

const STATES = ['partial', 'excluded', 'denied', 'unscanned', 'unknown', 'stale', 'cancelled'];
const n = (kind: string, coverage: string, tier: number | null = null) => ({ kind, coverage, threads: { residency: { volume_id: 'v', tier, tier_basis: tier === null ? 'unknown' : 'declared' } } }) as never as SliceNodeLike;

it('only a complete scan of something says that everything was read', () => {
  expect(readLine([n('atlas', 'complete'), n('root', 'complete')])).toBe('Everything here was read.');
  expect(readLine([n('root', 'complete')])).toBe('Everything here was read.');
  expect(readLine([n('atlas', 'complete')])).toBe('Nothing has been scanned yet.');
  expect(readLine([])).toBe('Nothing has been scanned yet.');
  const said = STATES.map((s) => readLine([n('root', s), n('dir', s)]));
  expect(new Set(said).size).toBe(STATES.length);
  for (const s of said) expect(s).not.toMatch(/Everything/);
  expect(coverageSentence('something_new')).toBe('State of the scan: something new.');
});

it('a drive box without a tier is not a box of unknown speed', () => {
  expect(tiersOn([n('atlas', 'complete'), n('volume', 'complete'), n('root', 'complete', 1), n('dir', 'complete', 0)])).toEqual({ known: [0, 1], missing: false });
  expect(tiersOn([n('volume', 'complete'), n('root', 'complete')])).toEqual({ known: [], missing: true });
  expect([0, 1, 2, 9].map(driveSpeed)).toEqual(['fast drive', 'slower drive', 'slow drive', 'slow drive']);
});

it('a file that is only online is left out with its reason, and its size is not called too low', () => {
  const file = { node_id: 'a', parent: null, kind: 'file', name: 'a.jpg', depth: 0, size_bytes: '10', logical_bytes: '10', allocated_bytes: '0', size_unknown_files: 0, files: 1, dirs: 0, child_count: 0, folded_count: null,
    coverage: 'excluded', live: false, ext_family: null, modified_at: null,
    threads: { meaning: { state: 'none', label: null }, residency: { volume_id: 'v', tier: null, tier_basis: 'unknown' }, permission: { state: 'excluded', reason: 'cloud_placeholder' } } } as never as SliceNodeLike;
  const node = nodeInfo(buildTree({ anchor_node_id: 'a', basis: 'logical', complete: true, truncated: false, nodes: [file] } as never).root);
  const text = render(Inspector, { props: { node, status: 'Hover', basis: 'logical', provisional: false, palette: {} as Palette, path: ['a.jpg'] } }).body.replace(/<[^>]*>/g, '');
  expect(text).toContain('Left out on purpose');
  expect(text).toContain(readReason('cloud_placeholder'));
  expect(text).not.toMatch(/too low|out of date/);
});
