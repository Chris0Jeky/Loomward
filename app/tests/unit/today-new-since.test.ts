import { describe, expect, it } from 'vitest';
import type { ChangesNewSince, NewSinceReason, Root, Volume } from '../../src/lib/contracts.gen';
import { formatBytes, parseBytes } from '../../src/lib/format/bytes';
import { newSinceLines, type NewSinceLine, type NewSinceReads } from '../../src/views/today/model';

const iso = '2026-10-23T08:30:00.000Z';
const vol = (id: string): Volume => ({
  volume_id: id, display_name: id, mount_points: [], filesystem: 'NTFS', label: null, online: true, read_only: false, removable: false,
  capacity_bytes: '1000000000', free_bytes: '400000000',
  device: { bus_type: 'nvme', seek_penalty: false, multiple_disks: false, basis: 'ioctl_storage_query_property' },
  tier: { tier: 1, basis: 'declared', declared_tier: 1, hint_tier: 1, note: '' },
  features: { file_ids_128: true, hard_links: true, sparse_files: true, compression: false, reparse_points: true, usn_journal: true },
  observed_at: iso,
});
const root = (id: string, volume_id: string | null = 'a', grant_state: Root['grant_state'] = 'active'): Root => ({
  root_id: id, display_path: { text: 'Synthetic folder', truncated: false }, origin: 'owner_granted', dataset_class: 'personal',
  volume_id, granted_at: iso, granted_via: 'desktop_picker', grant_state, totals: null,
  scan: { state: 'complete', last_job_id: null, generation: '7', finished_at: iso, coverage: 'complete' },
});
const file = (node_id: string, logical_bytes: string) =>
  ({ node_id, name: node_id, path: { text: 'Synthetic file', truncated: false }, logical_bytes, allocated_bytes: null });
const folder = (node_id: string, logical_bytes: string | null) =>
  ({ ...file(node_id, '0'), logical_bytes, coverage: 'complete' as const });
const answer = (over: Partial<ChangesNewSince> = {}): ChangesNewSince => ({
  root_id: 'r', generation: '7', outcome: 'ok',
  baseline: { run: '4', mode: 'full', finished_at: iso, complete: true }, latest: null,
  new_files: 1, new_dirs: 1, logical_bytes: '1024', allocated_bytes: null, allocation_unknown_files: 1,
  largest_files: [], largest_folders: [], partial: false, partial_reasons: [], caveats: [], ...over,
});
const words: Record<NewSinceReason, string> = {
  baseline_not_completed: 'the earlier scan did not finish', baseline_incomplete: 'the earlier scan was not complete',
  coverage_partial: 'the folder is only partly scanned', scan_running: 'a scan is running',
  catalogue_repairing: 'folder sizes are being repaired', changes_since_scan: 'the folder changed after its last scan',
};

// Deliberately separate materialized oracle: sort candidate lists and date strings,
// rather than use the production accumulator. Same immutable byte display contract.
function oracle(volumes: Volume[], roots: Root[], reads: NewSinceReads): NewSinceLine[] {
  const results: NewSinceLine[] = [];
  for (const v of volumes) {
    const mine = roots.filter(r => r.grant_state === 'active' && r.volume_id === v.volume_id);
    if (!mine.length) continue;
    const byRoot = mine.map(r => reads.get(r.root_id) ?? null);
    const valid = byRoot.filter((a): a is ChangesNewSince => a !== null && a.outcome === 'ok' && a.new_files !== null && parseBytes(a.logical_bytes) !== null);
    const missing = byRoot.filter(a => a?.outcome === 'no_baseline').length;
    const unread = mine.length - valid.length - missing;
    const notes: string[] = [];
    if (missing === 1) notes.push('1 granted folder has no earlier scan to compare with, so it is not counted.');
    else if (missing) notes.push(`${missing} granted folders have no earlier scan to compare with, so they are not counted.`);
    if (unread) notes.push(`${unread} granted folder${unread === 1 ? '' : 's'} could not be read, so ${unread === 1 ? 'it is' : 'they are'} not counted.`);
    const base = { volumeId: v.volume_id, name: v.display_name, notes };
    if (!valid.length) {
      results.push({ ...base, text: 'New since the last scan: not known.', unknown: true, href: null, linkText: '' });
      continue;
    }
    const dates = valid.map(a => new Date(a.baseline?.finished_at ?? 'bad'))
      .filter(d => Number.isFinite(d.getTime()))
      .map(d => `${d.getFullYear()}-${('0' + (d.getMonth() + 1)).slice(-2)}-${('0' + d.getDate()).slice(-2)}`).sort();
    const oldest = dates[0];
    const since = valid.length === 1
      ? oldest ? `the scan on ${oldest}` : 'an earlier scan (date unknown)'
      : oldest ? `each folder's previous scan (the oldest on ${oldest})` : "each folder's previous scan (dates unknown)";
    const reasons = Array.from(new Set(valid.flatMap(a => a.partial_reasons)));
    if (valid.some(a => a.partial)) notes.unshift(reasons.length
      ? `Partial, so the figure may be off: ${reasons.map(r => words[r]).join('; ')}.`
      : 'Partial, so the figure may be off.');
    notes.push('Logical size. Moved or recreated files count as new.');
    const candidates = valid.flatMap(a => a.largest_folders);
    const known = (items: { node_id: string; logical_bytes: string | null }[]) =>
      items.map(i => ({ node_id: i.node_id, bytes: parseBytes(i.logical_bytes) })).filter(i => i.bytes !== null)
        .sort((a,b) => a.bytes! < b.bytes! ? 1 : a.bytes! > b.bytes! ? -1 : 0)[0];
    const bestFolder = known(candidates);
    const bestFile = bestFolder ? undefined : known(valid.flatMap(a => a.largest_files));
    const target = bestFolder ?? bestFile ?? candidates[0];
    const size = valid.map(a => parseBytes(a.logical_bytes)!).reduce((a,b) => a+b, 0n);
    const count = valid.map(a => a.new_files!).reduce((a,b) => a+b, 0);
    results.push({ ...base,
      text: `New since ${since}: ${valid.length < mine.length ? 'At least ' : ''}${formatBytes(String(size))} in ${count} file${count === 1 ? '' : 's'}.`,
      unknown: false, href: target ? `#/explorer?node=${encodeURIComponent(target.node_id)}` : null,
      linkText: bestFolder ? 'Open the largest new folder in Explorer' : bestFile ? 'Open the largest new file in Explorer' : 'Open a new folder in Explorer',
    });
  }
  return results;
}

describe('Today new-since aggregation', () => {
  it('reads each qualifying logical-byte figure once, not once to qualify and again to add', () => {
    const roots: Root[] = [], reads: NewSinceReads = new Map();
    let byteReads = 0;
    for (let i = 0; i < 120; i++) {
      const id = `r${i}`;
      roots.push(root(id));
      const a = answer(i >= 110 ? { outcome: 'no_baseline', new_files: null, baseline: null } : {});
      Object.defineProperty(a, 'logical_bytes', { get: () => { byteReads++; return i < 100 ? '1024' : null; } });
      reads.set(id, a);
    }
    const row = newSinceLines([vol('a')], roots, reads)[0]!;
    expect(row.text).toContain('At least 100 KiB in 100 files.');
    expect(row.notes.slice(0, 2)).toEqual([
      '10 granted folders have no earlier scan to compare with, so they are not counted.',
      '10 granted folders could not be read, so they are not counted.',
    ]);
    expect(byteReads).toBe(110); // 100 valid and 10 unknown; no-baseline entries stay untouched
  });

  it('keeps folder priority, BigInt ordering, root/candidate tie order and lazy file fallback', () => {
    const roots = ['first','second','third'].map(id => root(id));
    let fileReads = 0;
    const a = answer({ largest_folders: [folder('unknown', null), folder('one', '9007199254740992')] });
    const b = answer({ largest_folders: [folder('two first', '9007199254740993'), folder('two later', '9007199254740993')] });
    const c = answer({ largest_folders: [folder('three', '9007199254740993')] });
    for (const row of [a,b,c]) Object.defineProperty(row, 'largest_files', { get: () => { fileReads++; return [file('enormous', '99999999999999999999')]; } });
    const reads: NewSinceReads = new Map([['first',a], ['second',b], ['third',c]]);
    expect(newSinceLines([vol('a')], roots, reads)[0]).toMatchObject({
      href: '#/explorer?node=two%20first', linkText: 'Open the largest new folder in Explorer',
    });
    expect(fileReads).toBe(0);
    reads.set('first', answer({ largest_folders: [folder('zero', '0')], largest_files: [file('bigger', '999')] }));
    reads.set('second', answer({ largest_folders: [folder('unknown', null)] }));
    reads.set('third', answer());
    expect(newSinceLines([vol('a')], roots, reads)[0]!.href).toBe('#/explorer?node=zero');
    reads.set('first', answer({ largest_folders: [folder('unknown first', null)], largest_files: [file('first file', '8')] }));
    reads.set('second', answer({ largest_folders: [folder('malformed', '00')], largest_files: [file('second file', '8')] }));
    expect(newSinceLines([vol('a')], roots, reads)[0]!.href).toBe('#/explorer?node=first%20file');
    reads.set('first', answer({ largest_folders: [folder('unknown first', null)], largest_files: [file('invalid file', '00')] }));
    reads.set('second', answer({ largest_folders: [folder('unknown second', null)] }));
    expect(newSinceLines([vol('a')], roots, reads)[0]).toMatchObject({ href: '#/explorer?node=unknown%20first', linkText: 'Open a new folder in Explorer' });
  });

  it('uses the minimum local calendar date and keeps reason first-observation order', () => {
    const dates = [new Date(2026, 10, 1, 1), new Date(2026, 9, 31, 23, 50), new Date(2026, 9, 31, 0)];
    const roots = dates.map((_, i) => root(`r${i}`));
    const reasons: NewSinceReason[][] = [['changes_since_scan','coverage_partial'], ['scan_running','coverage_partial'], ['baseline_incomplete','scan_running']];
    const reads: NewSinceReads = new Map(dates.map((d,i) => [`r${i}`, answer({
      baseline: { run: '4', mode: 'full', complete: true, finished_at: d.toISOString() },
      partial: i === 1, partial_reasons: reasons[i],
    })]));
    expect(newSinceLines([vol('a')], roots, reads)[0]).toMatchObject({
      text: "New since each folder's previous scan (the oldest on 2026-10-31): 3.00 KiB in 3 files.",
      notes: ['Partial, so the figure may be off: the folder changed after its last scan; the folder is only partly scanned; a scan is running; the earlier scan was not complete.', 'Logical size. Moved or recreated files count as new.'],
    });
  });

  it('agrees exactly with the independent oracle in 240 seeded heterogeneous snapshots', () => {
    let seed = 340217;
    const rand = (n: number) => { seed ^= seed << 13; seed ^= seed >>> 17; seed ^= seed << 5; return (seed >>> 0) % n; };
    const values = [null, 'bad', '00', '0', '1', '9007199254740992', '9007199254740993', '99999999999999999999'];
    const dateValues = [null, 'not a date', iso, '2026-10-21T23:59:00Z', '2026-10-20T01:01:00Z'];
    const allReasons = Object.keys(words) as NewSinceReason[];
    for (let trial = 0; trial < 240; trial++) {
      const volumes = [vol('a'), vol('b'), vol('c'), vol('a')].slice(0, rand(5));
      const roots: Root[] = [];
      const reads: NewSinceReads = new Map();
      for (let i = 0, n = rand(31); i < n; i++) {
        const id = `r${rand(Math.max(1, n))}`;
        const location = ['a','b','c','off-list',null][rand(5)]!;
        roots.push(root(id, location, rand(5) === 0 ? 'revoked' : 'active'));
        const mode = rand(6);
        if (mode === 0) { reads.delete(id); continue; }
        if (mode === 1) { reads.set(id, null); continue; }
        if (mode === 2) { reads.set(id, answer({ outcome: 'no_baseline', baseline: null, new_files: null, logical_bytes: null })); continue; }
        const largest_folders = Array.from({ length: rand(5) }, (_,j) => folder(`dir ${i}-${j}`, values[rand(values.length)]!));
        const largest_files = Array.from({ length: rand(5) }, (_,j) => file(`file ${i}-${j}`, values[1 + rand(values.length-1)]!));
        reads.set(id, answer({
          logical_bytes: values[rand(values.length)]!,
          new_files: rand(7) === 0 ? null : rand(4),
          baseline: rand(5) === 0 ? null : { run: '4', complete: true, mode: 'full', finished_at: dateValues[rand(dateValues.length)]! },
          partial: rand(2) === 0,
          partial_reasons: Array.from({ length: rand(4) }, () => allReasons[rand(allReasons.length)]!),
          largest_files, largest_folders,
        }));
      }
      expect(newSinceLines(volumes, roots, reads), `fixture ${trial}`).toEqual(oracle(volumes, roots, reads));
    }
  });
});
