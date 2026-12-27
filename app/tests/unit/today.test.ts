import { describe, expect, it } from 'vitest';
import { Client } from '../../src/lib/transport/client';
import { createMockTransport } from '../../src/lib/transport/mock';
import type { AlertItem, AlertReport, ChangesNewSince, Job, ReclaimPlan, Root, Volume } from '../../src/lib/contracts.gen';
import { ageText, driveName, healthReading, jobNeed, largestGroup, leadVolume, linkName, missingSources, moreViews, nameDrives, needsEmptyText, nearlyFull, needsYou, newSinceLines, nextSteps, percentFull, reclaimTargets, rootNeed, statement, unevaluatedAlerts, unevaluatedLine, unplacedRoots, usedFraction, volumeRows, type NewSinceReads, type Sources } from '../../src/views/today/model';

const NOW = Date.parse('2026-10-30T12:00:00Z');
const iso = (minutesAgo: number) => new Date(NOW - minutesAgo * 60_000).toISOString();
const GiB = 2n ** 30n;
const client = () => new Client(createMockTransport({ now: () => new Date(NOW) }));

function volume(over: Partial<Volume> = {}): Volume {
  return {
    volume_id: 'vo_a', display_name: 'A:', mount_points: ['A:\\'], filesystem: 'NTFS', label: null, online: true, read_only: false, removable: false,
    capacity_bytes: String(100n * GiB), free_bytes: String(40n * GiB),
    device: { bus_type: 'nvme', seek_penalty: false, multiple_disks: false, basis: 'ioctl_storage_query_property' },
    tier: { tier: 1, basis: 'declared', declared_tier: 1, hint_tier: 1, note: '' },
    features: { file_ids_128: true, hard_links: true, sparse_files: true, compression: false, reparse_points: true, usn_journal: true },
    observed_at: iso(1), ...over,
  };
}
function root(over: Omit<Partial<Root>, 'scan'> & { scan?: Partial<Root['scan']> } = {}): Root {
  const { scan, ...rest } = over;
  return {
    root_id: 'rt_1', display_path: { text: 'A:\\data', truncated: false }, origin: 'owner_granted', dataset_class: 'personal', volume_id: 'vo_a',
    granted_at: iso(9000), granted_via: 'desktop_picker', grant_state: 'active', totals: null,
    scan: { state: 'complete', last_job_id: null, generation: '1', finished_at: iso(30), coverage: 'complete', ...scan }, ...rest,
  };
}
const job = (over: Partial<Job> = {}): Job => ({
  job_id: 'jb_1', seq: '1', rev: '1', kind: 'scan', state: 'running', root_id: 'rt_1', created_at: iso(10), started_at: iso(5), finished_at: null,
  progress: null, coverage: null, error: null, ...over,
} as Job);

describe('ageText', () => {
  it('says unknown for a missing or unparsable time, never "just now"', () => {
    expect(ageText(null, NOW)).toBe('at an unknown time');
    expect(ageText('not a time', NOW)).toBe('at an unknown time');
  });
  it('reads a time ahead of this clock as unknown, never as fresh (clock skew)', () => {
    expect(ageText(iso(-5), NOW)).toBe('at an unknown time (clock ahead)');
    expect(ageText(new Date(NOW + 1_000).toISOString(), NOW)).toBe('at an unknown time (clock ahead)');
    expect(ageText(iso(0), NOW)).toBe('just now');
  });
  it('steps from minutes to hours to days', () => {
    expect(ageText(iso(0), NOW)).toBe('just now');
    expect(ageText(iso(5), NOW)).toBe('5 min ago');
    expect(ageText(iso(180), NOW)).toBe('3 h ago');
    expect(ageText(iso(60 * 24 * 5), NOW)).toBe('5 d ago');
  });
});

describe('nameDrives', () => {
  const mine = root({ display_path: { text: 'C:\\made up\\My stuff', truncated: false } });
  const names = (name: string, roots: Root[] | null) => nameDrives([volume({ display_name: name, mount_points: [] })], roots).map((v) => v.display_name);
  it('never calls the drive by the name of the folder granted on it', () => {
    expect(names('My stuff', [mine])).toEqual(['The drive with My stuff']);
    expect(names('C:\\made up\\My stuff', [mine])).toEqual(['The drive with My stuff']); // after a catalogue rebuild the name is the whole path
  });
  it('uses the letter where Windows told it, and no other mount point', () => {
    const at = (...mount_points: string[]) => nameDrives([volume({ display_name: 'My stuff', mount_points })], [mine])[0]!.display_name;
    expect(nameDrives([volume({ display_name: 'My stuff', mount_points: ['E:\\'], online: false })], [mine])[0]!.display_name).toBe('The drive with My stuff');
    expect(at('C:\\')).toBe('C:');
    expect(at('D:\\Mounted\\Disk\\')).toBe('The drive with My stuff');
  });
  it('keeps every other name: a letter, a folder of another drive, or no roots read', () => {
    expect(names('C:', [mine])).toEqual(['C:']);
    expect(names('My stuff', [{ ...mine, volume_id: 'vo_b' }])).toEqual(['My stuff']);
    expect(names('My stuff', null)).toEqual(['My stuff']);
  });
  it('knows a name the engine cut at 64 characters', () => {
    const long = 'n'.repeat(70);
    expect(names('n'.repeat(64), [root({ display_path: { text: `C:\\${long}`, truncated: false } })])).toEqual([`The drive with ${long}`]);
    expect(names('n'.repeat(63), [root({ display_path: { text: `C:\\${long}`, truncated: false } })])).toEqual(['n'.repeat(63)]);
  });
  it('does not guess a folder name from a path that was itself cut', () => {
    expect(names('C:\\made up\\My stuff', [root({ display_path: { text: 'C:\\made up\\My stuff', truncated: true } })])).toEqual(['C:\\made up\\My stuff']);
  });
  it('tells two drives apart by the path when both hold a folder of that name', () => {
    const other = root({ root_id: 'rt_2', volume_id: 'vo_b', display_path: { text: 'D:\\My stuff', truncated: false } });
    expect(names('My stuff', [mine, other])).toEqual(['The drive with C:\\made up\\My stuff']);
  });
  it('renames a drive alert from its own label, never from the cached drive list, and leaves a folder alert alone', () => {
    const item = (over: Partial<AlertItem>) => ({ kind: 'low_space', status: 'alert', label: 'My stuff', volume_id: 'vo_a', root_id: null, measured_bytes: '1', threshold_bytes: '2', capacity_bytes: '3', coverage: 'complete', ...over }) as AlertItem;
    const alerts = { settings: {}, items: [item({}), item({ label: 'opaque-key' }), item({ kind: 'fast_growth', label: 'My stuff', root_id: 'rt_1' })] } as unknown as AlertReport;
    const src: Sources = { volumes: [volume({ display_name: 'a forgotten folder', mount_points: [] })], roots: [mine], alerts, jobs: null, reclaim: new Map() };
    expect(needsYou(src, NOW)[0]!.items.map((n) => n.name)).toEqual(['The drive with My stuff', 'opaque-key', 'My stuff']);
  });
});

describe('volume rows', () => {
  it('derives the fill level and states a granted folder with a recent scan', () => {
    expect(usedFraction(volume())).toBe(0.6);
    const [row] = volumeRows([volume()], [root()], NOW);
    expect(row).toMatchObject({ name: 'A:', online: true, used: 0.6, space: '40.0 GiB free of 100 GiB', tier: 'Tier 1 · declared', scan: '30 min ago', unknowns: [] });
  });

  it('keeps unknown capacity and free space unknown, with no fill level and no zero', () => {
    const [row] = volumeRows([volume({ capacity_bytes: null, free_bytes: null })], [root()], NOW);
    expect(row!.used).toBeNull();
    expect(row!.space).toBe('unknown free of unknown');
    expect(row!.unknowns).toContain('Free space and capacity were not observed.');
    expect(volumeRows([volume({ free_bytes: null })], [], NOW)[0]!.unknowns).toContain('Free space was not observed.');
    expect(volumeRows([volume({ capacity_bytes: null })], [], NOW)[0]!.unknowns).toContain('Capacity was not observed.');
  });

  it('draws no fill level when free space exceeds capacity or capacity is zero', () => {
    expect(usedFraction(volume({ free_bytes: String(200n * GiB) }))).toBeNull();
    expect(usedFraction(volume({ capacity_bytes: '0', free_bytes: '0' }))).toBeNull();
    expect(volumeRows([volume({ free_bytes: String(200n * GiB) })], [], NOW)[0]!.unknowns[0]).toMatch(/contradict/);
  });

  it('says an offline volume is showing its last observation, and an unknown tier is unknown', () => {
    const [row] = volumeRows([volume({ online: false, observed_at: iso(120), tier: { tier: null, basis: 'unknown', declared_tier: null, hint_tier: null, note: '' } })], [], NOW);
    expect(row).toMatchObject({ online: false, tier: 'Tier unknown' });
    expect(row!.unknowns).toEqual(['Offline: space figures are from the last observation, 2 h ago.', 'No tier is declared or hinted.']);
  });

  it('draws no fill level for an offline volume and words its figures as the last observation', () => {
    const [row] = volumeRows([volume({ online: false, observed_at: iso(120) })], [], NOW);
    expect(row!.used).toBeNull();
    expect(row!.space).toBe('Last observed: 40.0 GiB free of 100 GiB');
    expect(volumeRows([volume()], [], NOW)[0]!.space).toBe('40.0 GiB free of 100 GiB');
  });

  it('says what the scan age rests on: no folder, never scanned, unread, partial, newest of several', () => {
    const v = [volume()];
    expect(volumeRows(v, [], NOW)[0]!.scan).toBe('No granted folder');
    expect(volumeRows(v, [root({ volume_id: 'vo_other' })], NOW)[0]!.scan).toBe('No granted folder');
    expect(volumeRows(v, [root({ grant_state: 'revoked' })], NOW)[0]!.scan).toBe('No granted folder');
    expect(volumeRows(v, [root({ scan: { state: 'never_scanned', finished_at: null } })], NOW)[0]!.scan).toBe('Never scanned');
    const unread = volumeRows(v, null, NOW)[0]!;
    expect(unread.scan).toBe('unknown');
    expect(unread.unknowns).toContain('Granted folders could not be read, so scan age is unknown.');
    const two = volumeRows(v, [root(), root({ root_id: 'rt_2', scan: { finished_at: iso(10), coverage: 'partial', state: 'partial' } }), root({ root_id: 'rt_3', scan: { state: 'never_scanned', finished_at: null } })], NOW)[0]!;
    expect(two.scan).toBe('10 min ago');
    expect(two.unknowns).toEqual(['1 granted folder not scanned yet.', '1 granted folder scanned only in part.']);
  });

  it('never reads a future scan or observation time as a fresh age', () => {
    const [row] = volumeRows([volume({ online: false, observed_at: iso(-5) })], [root({ scan: { finished_at: iso(-5) } })], NOW);
    expect(row!.scan).toBe('at an unknown time (clock ahead)');
    expect(row!.unknowns).toEqual(['Offline: space figures are from the last observation, at an unknown time (clock ahead).']);
  });

  it('takes Last scan only from finished_at, which the service sets for completed scans alone', () => {
    // A failed, cancelled or partial run carries no finished_at (db.rs: max(finished_at_ns) WHERE state = 'completed'),
    // so it can never show as "Last scan: N min ago"; the partial run is still named in the unknowns.
    const [row] = volumeRows([volume()], [root({ scan: { state: 'partial', coverage: 'partial', finished_at: null } })], NOW);
    expect(row!.scan).toBe('Never scanned');
    expect(row!.unknowns).toEqual(['1 granted folder scanned only in part.']);
  });

  it('counts granted folders that sit on no listed volume', () => {
    expect(unplacedRoots([volume()], [root(), root({ root_id: 'rt_2', volume_id: null }), root({ root_id: 'rt_3', volume_id: 'vo_gone' }), root({ root_id: 'rt_4', volume_id: null, grant_state: 'revoked' })])).toBe(2);
  });
});

describe('disk health on volume rows', () => {
  const health = (h: NonNullable<Volume['storage_path']>['health']): Volume['storage_path'] => ({
    bus_type: 'nvme', bridge: null, usb_transport: null, logical_sector_bytes: null, physical_sector_bytes: null,
    removal_policy: null, write_cache_enabled: null, health: h,
  });
  const reporting = health({
    state: 'counters_present', reason: null,
    counters: { temperature_celsius: 34, read_errors_total: 0, read_errors_uncorrected: null, write_errors_total: 0, write_errors_uncorrected: null, power_on_hours: 1200, wear_percent: 3, start_stop_cycles: null, critical_warning: null, available_spare_percent: null, available_spare_threshold_percent: null, media_errors: null, unsafe_shutdowns: null },
  });
  const hidden = health({ state: 'unsupported_or_hidden', reason: 'not reported through this USB bridge', counters: null });

  it('reads a volume hidden behind a USB bridge as unknown, never healthy', () => {
    const r = healthReading(volume({ storage_path: hidden }));
    expect(r).toEqual({ text: 'Disk health: unknown (not reported through this USB bridge)', unknown: true, warning: false });
    expect(r.text).not.toMatch(/healthy/i);
  });

  it('says counters were reported, and only that, when the volume reports them', () => {
    const r = healthReading(volume({ storage_path: reporting }));
    expect(r.text).toContain('counters reported, not a verdict');
    expect(r.text).toContain('34 °C');
    expect(r.text).not.toMatch(/healthy/i);
    expect(r.unknown).toBe(false);
    expect(r.warning).toBe(false);
  });

  it('flags a drive-reported critical warning on the row, and an offline volume is not flagged', () => {
    const warned = health({
      state: 'counters_present', reason: null,
      counters: { ...reporting!.health.counters!, critical_warning: { available_spare_low: true, temperature: false, reliability_degraded: false, read_only: false, volatile_backup_failed: false, other_bits: 0 } },
    });
    const r = healthReading(volume({ storage_path: warned }));
    expect(r).toMatchObject({ unknown: false, warning: true });
    expect(r.text).toMatch(/^Disk health: the drive reports a critical warning \(available spare below threshold\) — counters reported, not a verdict/);
    expect(r.text).not.toMatch(/healthy/i);
    expect(volumeRows([volume({ storage_path: warned })], [], NOW)[0]).toMatchObject({ healthWarning: true, healthUnknown: false });
    expect(healthReading(volume({ online: false, storage_path: warned })).warning).toBe(false);
  });

  it('reads an absent storage path as not observed, and an offline volume as not observed whatever it held', () => {
    expect(healthReading(volume())).toEqual({ text: 'Disk health: unknown (not observed)', unknown: true, warning: false });
    const offline = healthReading(volume({ online: false, storage_path: reporting }));
    expect(offline).toEqual({ text: 'Disk health: unknown (not observed)', unknown: true, warning: false });
  });

  it('carries the health line and its unknown flag on each volume row, unchanged from diskHealthLine', () => {
    const [shown, absent] = volumeRows([volume({ storage_path: reporting }), volume({ volume_id: 'vo_b', display_name: 'B:' })], [], NOW);
    expect(shown).toMatchObject({ healthUnknown: false });
    expect(shown!.health).toMatch(/^Disk health: counters reported, not a verdict/);
    expect(absent).toMatchObject({ health: 'Disk health: unknown (not observed)', healthUnknown: true });
  });
});

describe('reclaim targets', () => {
  const settings = { notifications_enabled: false, low_space_free_percent: 10, low_space_free_bytes: String(10n * GiB), growth_window_days: 7, growth_bytes: '1' };
  const report = { settings } as AlertReport;

  it('is nearly full below the larger of the percentage and the size, and never for unknown or offline', () => {
    expect(nearlyFull(volume({ capacity_bytes: String(1000n * GiB), free_bytes: String(50n * GiB) }), settings)).toBe(true); // 5% is under 10%
    expect(nearlyFull(volume({ capacity_bytes: String(1000n * GiB), free_bytes: String(150n * GiB) }), settings)).toBe(false);
    expect(nearlyFull(volume({ capacity_bytes: String(50n * GiB), free_bytes: String(8n * GiB) }), settings)).toBe(true); // 10 GiB beats 5 GiB
    expect(nearlyFull(volume({ free_bytes: null }), settings)).toBe(false);
    expect(nearlyFull(volume({ capacity_bytes: null }), settings)).toBe(false);
    expect(nearlyFull(volume({ capacity_bytes: String(100n * GiB), free_bytes: '0', online: false }), settings)).toBe(false);
  });

  it('asks only about nearly full volumes that hold an active granted folder', () => {
    const full = volume({ volume_id: 'vo_full', free_bytes: String(2n * GiB) });
    const noFolder = volume({ volume_id: 'vo_bare', free_bytes: String(2n * GiB) });
    const roomy = volume({ volume_id: 'vo_roomy' });
    const roots = [root({ volume_id: 'vo_full' }), root({ root_id: 'rt_2', volume_id: 'vo_roomy' }), root({ root_id: 'rt_3', volume_id: 'vo_bare', grant_state: 'revoked' })];
    expect(reclaimTargets([full, noFolder, roomy], roots, report)).toEqual(['vo_full']);
  });
});

describe('needs you', () => {
  it('flags a changed identity first, then the scans that need redoing, and nothing for healthy, scanning or revoked roots', () => {
    expect(rootNeed(root())).toBeNull();
    expect(rootNeed(root({ scan: { state: 'scanning' } }))).toBeNull();
    expect(rootNeed(root({ grant_state: 'revoked' }))).toBeNull();
    expect(rootNeed(root({ grant_state: 'identity_changed' }))!.text).toMatch(/Grant it again/);
    for (const state of ['never_scanned', 'stale', 'failed', 'partial'] as const) expect(rootNeed(root({ scan: { state } }))).not.toBeNull();
    const out = needsYou({ volumes: null, roots: [root({ scan: { state: 'stale' } }), root({ root_id: 'rt_2', grant_state: 'identity_changed' })], alerts: null, jobs: null, reclaim: new Map() }, NOW);
    expect(out).toHaveLength(1);
    expect(out[0]!.items.map((i) => i.key)).toEqual(['root-rt_2', 'root-rt_1']);
  });

  it('does not call a complete scan with partial or unknown coverage clean', () => {
    expect(rootNeed(root({ scan: { state: 'complete', coverage: 'complete' } }))).toBeNull();
    for (const coverage of ['partial', 'unknown', 'stale'] as const) {
      expect(rootNeed(root({ scan: { state: 'complete', coverage } }))!.text).toBe(`finished, but its coverage is ${coverage}, so its numbers may be incomplete.`);
    }
    expect(rootNeed(root({ scan: { state: 'scanning', coverage: 'partial' } }))).toBeNull();
    expect(rootNeed(root({ grant_state: 'revoked', scan: { state: 'complete', coverage: 'partial' } }))).toBeNull();
  });

  it('names each linked view for people and points "and N more" at every view among the hidden items', () => {
    expect(['alerts', 'health', 'duplicates', 'reclaim', 'review'].map(linkName)).toEqual(['Alerts', 'Grants & health', 'Duplicates', 'Reclaim', 'Learning review']);
    expect(linkName('something_new')).toBe('something_new');
    const kinds = ['scan', 'scan', 'scan', 'scan', 'scan', 'duplicates', 'refit', 'duplicates'] as const;
    const items = kinds.map((kind, n) => jobNeed(job({ job_id: `jb_${n}`, kind, root_id: null }), null, NOW)!);
    expect(moreViews(items, 5)).toEqual(['duplicates', 'review']);
    expect(moreViews(items, 8)).toEqual([]);
  });

  it('lists only unfinished jobs, with the view that shows each', () => {
    expect(jobNeed(job({ state: 'completed' }), null, NOW)).toBeNull();
    expect(jobNeed(job({ state: 'failed' }), null, NOW)).toBeNull();
    expect(jobNeed(job({ state: 'cancelled' }), null, NOW)).toBeNull();
    expect(jobNeed(job(), [root()], NOW)).toMatchObject({ name: 'A:\\data', text: 'scan is running, started 5 min ago.', view: 'health' });
    expect(jobNeed(job({ kind: 'duplicates', state: 'queued', root_id: null, started_at: null }), null, NOW)).toMatchObject({ name: null, text: 'Duplicate inspection is queued.', view: 'duplicates' });
    expect(jobNeed(job({ kind: 'reclaim', state: 'cancel_requested' }), null, NOW)!.view).toBe('reclaim');
    expect(jobNeed(job({ kind: 'refit' }), null, NOW)!.view).toBe('review');
  });

  it('assembles alerts, roots, jobs and reclaim from the mock transport, in that order', async () => {
    const c = client();
    const vols = (await c.call('volumes.list', {})).result.volumes;
    const roots = (await c.call('roots.list', {})).result.roots;
    const alerts = (await c.call('alerts.list', {})).result;
    const targets = reclaimTargets(vols, roots, alerts);
    expect(targets).toContain('vo_c'); // 9% free is under the 10% default, and the mock grants a folder on it
    const reclaim = new Map<string, ReclaimPlan | null>();
    for (const id of targets) reclaim.set(id, (await c.call('reclaim.plan', { volume_id: id, limit: 20 })).result);
    const src: Sources = { volumes: vols, roots, alerts, jobs: [job({ root_id: roots[0]!.root_id })], reclaim };
    const out = needsYou(src, NOW);
    expect(out.map((s) => s.section)).toEqual(['alerts', 'roots', 'jobs', 'reclaim']);
    expect(out[1]!.items.length).toBeGreaterThan(0);    expect(out[0]!.items[0]).toMatchObject({ name: 'Synthetic volume A', view: 'alerts' });
    expect(out[0]!.items[0]!.text).toBe('has 4.00 GiB free of 100 GiB, below 10.0 GiB.');
    const growth = { ...alerts.items[0]!, kind: 'fast_growth' as const, status: 'alert' as const, label: 'Projects', measured_bytes: String(7n * GiB), threshold_bytes: String(5n * GiB) };
    expect(needsYou({ ...src, alerts: { ...alerts, items: [growth] }, roots: [], jobs: [], reclaim: new Map() }, NOW)[0]!.items[0]!.text).toBe('grew +7.00 GiB between complete scans, flagged at 5.00 GiB or more.');
    expect(out[3]!.items[0]).toMatchObject({ name: 'C:', view: 'reclaim' });
    expect(out[3]!.items[0]!.text).toBe('largest group is tool-owned cleanup, 1 candidate, reclaimable size not observed yet (the folders hold 7.81 KiB).');
    expect(missingSources(src, 0)).toEqual([]);
  });

  it('picks the group with the most known reclaimable bytes, and says when a size is not observed', async () => {
    const plan = (await client().call('reclaim.plan', { volume_id: 'vo_c', limit: 20 })).result;
    expect(largestGroup(plan)).toEqual({ name: 'Tool-owned cleanup', text: '1 candidate, reclaimable size not observed yet (the folders hold 7.81 KiB).' });
    const cand = (reclaimable: string | null, allocated: string | null) => ({ ...plan.groups[0]!.candidates[0]!, reclaimable_bytes: reclaimable, allocated_bytes: allocated, logical_bytes: allocated });
    const two: ReclaimPlan = { ...plan, partial: true, groups: [
      { kind: 'tool_owned_cleanup', candidates: [cand('1000', '5000')] },
      { kind: 'archive_candidates', candidates: [cand('9000', '9000'), cand(null, '100')] },
      { kind: 'informational', candidates: [cand('999999', '999999')] },
    ] };
    expect(largestGroup(two)).toEqual({ name: 'Archive candidates', text: '2 candidates, 8.79 KiB reclaimable, 1 not observed yet. The plan is partial.' });
    expect(largestGroup({ ...plan, groups: [{ kind: 'relocate', candidates: [] }] })).toBeNull();
    // A stale root clears every size: unknown, never "0 B"; a partly known group says "at least".
    expect(largestGroup({ ...plan, groups: [{ kind: 'relocate', candidates: [cand(null, null)] }] }))
      .toEqual({ name: 'Relocate', text: '1 candidate, reclaimable size not observed yet (their size is not observed either).' });
    expect(largestGroup({ ...plan, groups: [{ kind: 'relocate', candidates: [cand(null, null), cand(null, '1024')] }] }))
      .toEqual({ name: 'Relocate', text: '2 candidates, reclaimable size not observed yet (the folders hold at least 1.00 KiB).' });
  });

  it('keeps an incomplete reclaim plan with no candidates visible, never as a clean result', async () => {
    const plan = (await client().call('reclaim.plan', { volume_id: 'vo_c', limit: 20 })).result;
    const empty: ReclaimPlan = { ...plan, partial: true, budget_hit: true, groups: [] };
    const out = needsYou({ volumes: [volume({ volume_id: 'vo_a' })], roots: [], alerts: null, jobs: [], reclaim: new Map([['vo_a', empty]]) }, NOW);
    expect(out.find((s) => s.section === 'reclaim')?.items[0]?.text).toBe('reclaim plan is incomplete and found no candidates yet; that is not a clean result.');
    expect(needsYou({ volumes: [volume({ volume_id: 'vo_a' })], roots: [], alerts: null, jobs: [], reclaim: new Map([['vo_a', { ...empty, partial: false, budget_hit: false, truncated: false }]]) }, NOW)).toEqual([]);
  });

  it('names a source that could not be read, and treats a failed reclaim plan as missing, not as empty', () => {
    const src: Sources = { volumes: [volume()], roots: null, alerts: null, jobs: [], reclaim: new Map([['vo_a', null]]) };
    expect(missingSources(src, 1)).toEqual(['granted folders', 'alerts', 'one reclaim plan']);
    expect(needsYou(src, NOW)).toEqual([]);
  });
});

describe('alerts that could not be evaluated', () => {
  const alertItem = (status: AlertItem['status']): AlertItem =>
    ({ kind: 'low_space', status, label: 'C:', volume_id: 'vo_a', root_id: null, measured_bytes: null, threshold_bytes: null, capacity_bytes: null, window_start: null, window_end: null, coverage: 'complete' }) as AlertItem;
  const report = (...items: AlertItem[]) => ({ settings: { notifications_enabled: false, low_space_free_percent: 10, low_space_free_bytes: String(10n * GiB), growth_window_days: 7, growth_bytes: '1' }, items }) as AlertReport;

  it('counts the alerts that were not evaluated, and neither the ok nor the active ones', () => {
    expect(unevaluatedAlerts(null)).toBe(0);
    expect(unevaluatedAlerts(report(alertItem('ok'), alertItem('alert')))).toBe(0);
    expect(unevaluatedAlerts(report(alertItem('unknown'), alertItem('insufficient_history'), alertItem('incomplete_coverage'), alertItem('ok')))).toBe(3);
  });

  it('says how many could not be evaluated, and says nothing when every alert was evaluated', () => {
    expect(unevaluatedLine(0)).toBeNull();
    expect(unevaluatedLine(1)).toBe('1 alert could not be evaluated; see Alerts.');
    expect(unevaluatedLine(2)).toBe('2 alerts could not be evaluated; see Alerts.');
  });

  it('keeps unevaluated alerts out of the needs list, and never shows "Nothing needs you." alone beside them', () => {
    const src: Sources = { volumes: null, roots: null, alerts: report(alertItem('unknown'), alertItem('incomplete_coverage')), jobs: null, reclaim: new Map() };
    expect(needsYou(src, NOW)).toEqual([]);
    expect(needsEmptyText(missingSources(src, 0).length, unevaluatedAlerts(src.alerts))).toBe('Nothing needs you in what was read.');
    expect(unevaluatedLine(unevaluatedAlerts(src.alerts))).toBe('2 alerts could not be evaluated; see Alerts.');
  });

  it('says "Nothing needs you." only when nothing was missing or unevaluated', () => {
    expect(needsEmptyText(0, 0)).toBe('Nothing needs you.');
    expect(needsEmptyText(0, 2)).toBe('Nothing needs you in what was read.');
    expect(needsEmptyText(1, 0)).toBe('Nothing needs you in what was read.');
  });
});

describe('new since the last scan', () => {
  const baseline = (over: Partial<NonNullable<ChangesNewSince['baseline']>> = {}) =>
    ({ run: '4', mode: 'full' as const, finished_at: '2026-10-23T08:30:00.000Z', complete: true, ...over });
  const file = (id: string, bytes: string) => ({ node_id: id, name: id, path: { text: id, truncated: false }, logical_bytes: bytes, allocated_bytes: null });
  const folder = (id: string, bytes: string | null) => ({ ...file(id, '0'), logical_bytes: bytes, coverage: 'complete' as const });
  function answer(over: Partial<ChangesNewSince> = {}): ChangesNewSince {
    return {
      root_id: 'rt_1', generation: '7', outcome: 'ok', baseline: baseline(), latest: baseline({ run: '7' }),
      new_files: 340, new_dirs: 12, logical_bytes: '13207024435', allocated_bytes: null, allocation_unknown_files: 2,
      largest_files: [file('nd_f1', '4000')], largest_folders: [folder('nd_d1', '9000')], partial: false, partial_reasons: [], caveats: [], ...over,
    };
  }
  const noBaseline = (): ChangesNewSince => answer({
    outcome: 'no_baseline', baseline: null, new_files: null, new_dirs: null, logical_bytes: null, allocation_unknown_files: null, largest_files: [], largest_folders: [],
  });
  const reads = (...e: [string, ChangesNewSince | null][]): NewSinceReads => new Map(e);

  it('words one line per volume with the scan date, the figure and a link to the largest new folder', () => {
    const lines = newSinceLines([volume(), volume({ volume_id: 'vo_b', display_name: 'B:' })], [root()], reads(['rt_1', answer()]));
    expect(lines).toHaveLength(1); // B: holds no granted folder
    expect(lines[0]).toMatchObject({
      volumeId: 'vo_a', name: 'A:', text: 'New since the scan on 2026-10-23: 12.3 GiB in 340 files.', unknown: false,
      href: '#/explorer?node=nd_d1', linkText: 'Open the largest new folder in Explorer',
    });
    // Moved and recreated files count as new, and the size is logical: said beside every figure.
    expect(lines[0]!.notes).toEqual(['Logical size. Moved or recreated files count as new.']);
  });

  it('never ranks a folder of unknown size as the largest: a known size wins, then a file, then a neutral link', () => {
    const unknownFolder = folder('nd_unknown', null);
    const known = newSinceLines([volume()], [root()], reads(['rt_1', answer({ largest_folders: [unknownFolder, folder('nd_small', '5')] })]));
    expect(known[0]).toMatchObject({ href: '#/explorer?node=nd_small', linkText: 'Open the largest new folder in Explorer' });
    const viaFile = newSinceLines([volume()], [root()], reads(['rt_1', answer({ largest_folders: [unknownFolder], largest_files: [file('nd_f', '9')] })]));
    expect(viaFile[0]).toMatchObject({ href: '#/explorer?node=nd_f', linkText: 'Open the largest new file in Explorer' });
    const only = newSinceLines([volume()], [root()], reads(['rt_1', answer({ largest_folders: [unknownFolder], largest_files: [] })]));
    expect(only[0]).toMatchObject({ href: '#/explorer?node=nd_unknown', linkText: 'Open a new folder in Explorer' });
  });

  it('falls back to the largest new file, encodes the link, and links nothing when nothing is new', () => {
    const files = newSinceLines([volume()], [root()], reads(['rt_1', answer({ largest_folders: [], largest_files: [file('nd_small', '5'), file('nd_big', '50')] })]));
    expect(files[0]).toMatchObject({ href: '#/explorer?node=nd_big', linkText: 'Open the largest new file in Explorer' });
    expect(newSinceLines([volume()], [root()], reads(['rt_1', answer({ largest_folders: [], largest_files: [file('nd a b', '5')] })]))[0]!.href).toBe('#/explorer?node=nd%20a%20b');
    const none = newSinceLines([volume()], [root()], reads(['rt_1', answer({ new_files: 0, new_dirs: 0, logical_bytes: '0', largest_files: [], largest_folders: [] })]));
    expect(none[0]).toMatchObject({ text: 'New since the scan on 2026-10-23: 0 B in 0 files.', href: null, unknown: false }); // a real zero: there was a baseline
  });

  it('sums the granted folders of a volume that have an earlier scan and names the rest, never counting them as zero', () => {
    const roots = [root(), root({ root_id: 'rt_2' }), root({ root_id: 'rt_3' }), root({ root_id: 'rt_4' })];
    const lines = newSinceLines([volume()], roots, reads(
      ['rt_1', answer()],
      ['rt_2', answer({ root_id: 'rt_2', baseline: baseline({ finished_at: '2026-10-16T08:30:00.000Z' }), new_files: 10, logical_bytes: String(GiB), largest_folders: [folder('nd_d2', String(2n * GiB))] })],
      ['rt_3', noBaseline()],
      ['rt_4', null],
    ));
    expect(lines[0]!.text).toBe("New since each folder's previous scan (the oldest on 2026-10-16): At least 13.3 GiB in 350 files.");
    expect(lines[0]!.href).toBe('#/explorer?node=nd_d2');
    expect(lines[0]!.notes).toEqual([
      '1 granted folder has no earlier scan to compare with, so it is not counted.',
      '1 granted folder could not be read, so it is not counted.',
      'Logical size. Moved or recreated files count as new.',
    ]);
  });

  it('shows no figure, and no zero, when no folder has an earlier scan or could be read', () => {
    const first = newSinceLines([volume()], [root()], reads(['rt_1', noBaseline()]));
    expect(first[0]).toMatchObject({ text: 'New since the last scan: not known.', unknown: true, href: null });
    expect(first[0]!.notes).toEqual(['1 granted folder has no earlier scan to compare with, so it is not counted.']);
    const down = newSinceLines([volume()], [root(), root({ root_id: 'rt_2' })], reads(['rt_1', null]));
    expect(down[0]!.text).toBe('New since the last scan: not known.');
    expect(down[0]!.notes).toEqual(['2 granted folders could not be read, so they are not counted.']);
    // An answer that claims ok but has no figure is not read as zero either.
    expect(newSinceLines([volume()], [root()], reads(['rt_1', answer({ new_files: null, logical_bytes: null })]))[0]!.unknown).toBe(true);
  });

  it('says a partial answer is partial and why, in words', () => {
    const lines = newSinceLines([volume()], [root()], reads(['rt_1', answer({ partial: true, partial_reasons: ['baseline_incomplete', 'scan_running'] })]));
    expect(lines[0]!.notes[0]).toBe('Partial, so the figure may be off: the earlier scan was not complete; a scan is running.');
    expect(lines[0]!.text).toBe('New since the scan on 2026-10-23: 12.3 GiB in 340 files.');
  });

  it('uses the local calendar date on both sides of UTC midnight', () => {
    for (const hour of [0, 23]) {
      const local = new Date(2026, 9, 23, hour, 30);
      const lines = newSinceLines([volume()], [root()], reads(['rt_1', answer({ baseline: baseline({ finished_at: local.toISOString() }) })]));
      expect(lines[0]!.text).toContain('the scan on 2026-10-23:');
    }
  });

  it('never invents a date: a baseline without a finish time reads as an unknown date', () => {
    const lines = newSinceLines([volume()], [root()], reads(['rt_1', answer({ baseline: baseline({ finished_at: null }) })]));
    expect(lines[0]!.text).toBe('New since an earlier scan (date unknown): 12.3 GiB in 340 files.');
  });

  it('leaves out revoked folders and folders on no listed volume, and shows nothing without volumes', () => {
    expect(newSinceLines([volume()], [root({ grant_state: 'revoked' })], reads(['rt_1', answer()]))).toEqual([]);
    expect(newSinceLines([volume()], [root({ volume_id: null })], reads(['rt_1', answer()]))).toEqual([]);
    expect(newSinceLines([], [root()], reads())).toEqual([]);
  });

  it('counts a folder whose answer could not be read among the sources not read', () => {
    const src: Sources = { volumes: [], roots: [], alerts: null, jobs: [], reclaim: new Map() };
    expect(missingSources(src, 0, 1)).toEqual(['alerts', 'what is new in one granted folder']);
    expect(missingSources(src, 1, 3)).toEqual(['alerts', 'one reclaim plan', 'what is new in 3 granted folders']);
    expect(missingSources(src, 0)).toEqual(['alerts']);
  });

  it('reads the mock transport: real node ids for the first folder, no earlier scan for the next, honest refusals', async () => {
    const c = client();
    const roots = (await c.call('roots.list', {})).result.roots.filter((r) => r.grant_state === 'active');
    const first = (await c.call('changes.new_since', { root_id: roots[0]!.root_id, baseline_run: null, limit: 3 })).result;
    expect(first.outcome).toBe('ok');
    expect(first.largest_files.length).toBeLessThanOrEqual(3);
    for (const n of [...first.largest_files, ...first.largest_folders]) {
      expect((await c.call('node.inspect', { node_id: n.node_id })).result.row.name).toBe(n.name); // Explorer can open it
    }
    const second = (await c.call('changes.new_since', { root_id: roots[1]!.root_id, baseline_run: null, limit: 3 })).result;
    expect(second).toMatchObject({ outcome: 'no_baseline', baseline: null, new_files: null, logical_bytes: null, largest_files: [] });
    const vols = (await c.call('volumes.list', {})).result.volumes;
    expect(newSinceLines(vols, roots, reads([roots[0]!.root_id, first], [roots[1]!.root_id, second])).length).toBeGreaterThan(0);
    await expect(c.call('changes.new_since', { root_id: roots[0]!.root_id, limit: 3 } as never)).rejects.toMatchObject({ code: 'invalid_request' });
    await expect(c.call('changes.new_since', { root_id: roots[0]!.root_id, baseline_run: null, limit: 51 })).rejects.toMatchObject({ code: 'invalid_request' });
    await expect(c.call('changes.new_since', { root_id: 'rt_nope', baseline_run: null, limit: 3 })).rejects.toMatchObject({ code: 'not_found' });
  });
});

it('keeps an alert the same item when a refresh puts another one before it, and names the volume of each', async () => {
  const report = (await client().call('alerts.list', {})).result;
  const low = report.items.find((i) => i.status === 'alert')!;
  const about = (volume_id: string): AlertItem => ({ ...low, volume_id: volume_id as AlertItem['volume_id'], root_id: null, label: volume_id });
  const keys = (...ids: string[]) => new Map(needsYou({ volumes: [], roots: [], jobs: [], reclaim: new Map(), alerts: { ...report, items: ids.map(about) } }, NOW)[0]!.items.map((n) => [n.key, n.volume]));
  const [key] = [...keys('vo_g').keys()];
  expect(keys('vo_c', 'vo_g').get(key!)).toBe('vo_g');
  expect(keys('vo_g', 'vo_g').size).toBe(2); // two alike still have a key each
});

describe('the disk on show', () => {
  const free = (id: string, gib: bigint, over: Partial<Volume> = {}) => volume({ volume_id: id, free_bytes: String(gib * GiB), ...over });

  it('never rounds a disk to full or to empty', () => {
    expect(percentFull(0.914)).toBe('91%');
    expect(percentFull(0.9999)).toBe('99%');
    expect(percentFull(1)).toBe('100%');
    expect(percentFull(0.0004)).toBe('under 1%');
    expect(percentFull(0)).toBe('0%');
    // from the bytes themselves: 64 MiB on 1 TiB, one byte free, and the two real ends
    const of = (cap: bigint, left: bigint) => percentFull(usedFraction({ capacity_bytes: String(cap), free_bytes: String(left) })!);
    expect([of(1024n * GiB, 1024n * GiB - (GiB >> 4n)), of(GiB, 1n), of(GiB, 0n), of(GiB, GiB)]).toEqual(['under 1%', '99%', '100%', '0%']);
  });

  it('says what is known, and says so when it is not', () => {
    expect(statement({ online: true, used: 0.6 })).toBe(' is 60% full');
    expect(statement({ online: true, used: null })).toBe(' did not say how full it is');
    expect(statement({ online: false, used: null })).toBe(' is offline');
  });

  it('opens on the disk below its low-space limit, then on the fullest one', async () => {
    const alerts = (await client().call('alerts.list', {})).result;
    const limits = { ...alerts, settings: { ...alerts.settings, low_space_free_percent: 10, low_space_free_bytes: String(50n * GiB) } };
    const fuller = free('vo_small', 5n, { capacity_bytes: String(1000n * GiB) }); // 99.5% full, 5 GiB free
    const low = free('vo_low', 40n);
    const roomy = free('vo_roomy', 90n);
    expect(leadVolume([roomy, low], limits)).toBe('vo_low');
    expect(leadVolume([low, fuller], limits)).toBe('vo_small'); // both are low: the fuller one
    // 20% full but below the limit goes before 80% full and fine
    const bigFine = free('vo_fine', 200n, { capacity_bytes: String(1000n * GiB) });
    const smallLow = free('vo_tight', 40n, { capacity_bytes: String(50n * GiB) });
    expect(leadVolume([bigFine, smallLow], limits)).toBe('vo_tight');
    expect(leadVolume([bigFine, smallLow], null)).toBe('vo_fine'); // without the limits only the fill level counts
  });

  it('does not open on an offline or unread disk while another one is known, and has none without disks', () => {
    const offline = free('vo_off', 1n, { online: false });
    const unread = free('vo_unread', 1n, { free_bytes: null });
    expect(leadVolume([offline, unread, free('vo_ok', 90n)], null)).toBe('vo_ok');
    expect(leadVolume([offline, unread], null)).toBe('vo_off');
    expect(leadVolume([], null)).toBeNull();
  });

  it('leads to at most two pages, and never says there is no granted folder when the folders were not read', () => {
    const line = (href: string | null) => ({ volumeId: 'vo_a', name: 'A:', text: '', notes: [], href, linkText: '', unknown: false });
    const texts = (...a: Parameters<typeof nextSteps>) => nextSteps(...a).map((s) => s.text);
    const plan = {} as ReclaimPlan;
    expect(nextSteps('vo_a', [root()], new Map([['vo_a', plan]]), [line('#/explorer?node=n1')])).toEqual([
      { href: '#/room?volume=vo_a', text: 'Make room' }, { href: '#/reclaim?volume=vo_a', text: 'See what could go' }, // two at most: what is new has its own section below
    ]);
    expect(texts('vo_a', [root()], new Map(), [line('#/explorer?node=n1')])).toEqual(['See what is new']);
    expect(texts('vo_a', [root()], new Map(), [line(null)])).toEqual(['Look inside']);
    expect(texts('vo_a', [root()], new Map([['vo_a', null]]), [])).toEqual(['Make room']); // nearly full, and only the reclaim plan could not be read
    expect(texts('vo_a', [], new Map(), [])).toEqual(['Grant a folder']);
    expect(texts('vo_a', null, new Map(), [])).toEqual(['Open Tiers']); // folders not read: it does not claim there are none
    expect(texts('vo_a', [root({ scan: { ...root().scan, generation: null } })], new Map(), [])).toEqual(['Open Tiers']); // nothing read yet: there is no inside to show
    expect(texts('vo_b', [root({ volume_id: 'vo_b' })], new Map([['vo_a', plan]]), [line('#/x')])).toEqual(['Look inside']);
  });
});


// Synthetic Today projections; no filesystem inventory or machine metadata.
function joinFixture(volumeCount: number, rootCount: number, jobCount: number) {
  const volumes = Array.from({ length: volumeCount }, (_, i) => volume({
    volume_id: 'vo_synthetic_' + i, display_name: 'hall-' + (i % 9), mount_points: [],
    free_bytes: String(2n * GiB), online: i % 11 !== 0,
  }));
  const roots = Array.from({ length: rootCount }, (_, i) => {
    const vi = i % volumeCount;
    return root({ root_id: 'rt_synthetic_' + i,
      display_path: { text: 'X:\\synthetic-' + vi + '\\hall-' + (vi % 9), truncated: i % 29 === 0 },
      dataset_class: 'synthetic', volume_id: i % 31 === 0 ? null : volumes[vi]!.volume_id,
      grant_state: i % 17 === 0 ? 'revoked' : 'active',
      scan: { state: i % 13 === 0 ? 'partial' : 'complete', coverage: i % 13 === 0 ? 'partial' : 'complete',
        finished_at: i % 23 === 0 ? null : iso(i % 180) } });
  });
  const jobs = Array.from({ length: jobCount }, (_, i) => job({
    job_id: 'jb_synthetic_' + i, root_id: roots[(i * 101 + rootCount - 1) % rootCount]!.root_id,
    state: i % 7 === 0 ? 'completed' : 'running',
  }));
  const alerts = {
    settings: { low_space_free_percent: 10, low_space_free_bytes: '0' },
    items: volumes.map((v) => ({ kind: 'low_space', status: 'alert', label: v.display_name, volume_id: v.volume_id,
      root_id: null, measured_bytes: '1', threshold_bytes: '2', capacity_bytes: '3', coverage: 'complete' })),
  } as unknown as AlertReport;
  const reads: NewSinceReads = new Map(roots.map((r, i) => [r.root_id, i % 3 === 0 ? null : {
    root_id: r.root_id, generation: '7', outcome: 'ok', baseline: { run: '4', mode: 'full', finished_at: iso(90), complete: true },
    latest: null, new_files: 4, new_dirs: 1, logical_bytes: String(200 + i), allocated_bytes: null, allocation_unknown_files: 4,
    largest_files: [], largest_folders: [], partial: false, partial_reasons: [], caveats: [],
  }]));
  return { volumes, roots, jobs, alerts, reads };
}

function observedProperty<T extends object>(rows: T[], key: keyof T) {
  let reads = 0;
  return { rows: rows.map((r) => new Proxy(r, { get(target, prop, receiver) {
    if (prop === key) reads++;
    return Reflect.get(target, prop, receiver);
  } })), reads: () => reads };
}

describe('Today bounded snapshot joins', () => {
  it('joins active roots once rather than scanning every root for each volume', () => {
    const f = joinFixture(24, 480, 1);
    let watched = observedProperty(f.roots, 'grant_state');
    volumeRows(f.volumes, watched.rows, NOW);
    expect(watched.reads()).toBeLessThanOrEqual(f.roots.length * 2);
    watched = observedProperty(f.roots, 'grant_state');
    newSinceLines(f.volumes, watched.rows, f.reads);
    expect(watched.reads()).toBeLessThanOrEqual(f.roots.length * 2);
    watched = observedProperty(f.roots, 'grant_state');
    reclaimTargets(f.volumes, watched.rows, f.alerts);
    expect(watched.reads()).toBeLessThanOrEqual(f.roots.length * 2);
    const vs = observedProperty(f.volumes, 'volume_id');
    unplacedRoots(vs.rows, f.roots);
    expect(vs.reads()).toBeLessThanOrEqual(f.volumes.length * 2);
  });

  it('does not search all roots again for each name and open job', () => {
    const f = joinFixture(24, 480, 800);
    const named = observedProperty(f.roots, 'volume_id');
    expect(nameDrives(f.volumes, named.rows)).toEqual(f.volumes.map((v) => ({
      ...v, display_name: driveName(v.display_name, v.volume_id, f.roots, f.volumes),
    })));
    expect(named.reads()).toBeLessThanOrEqual(f.roots.length * 5);
    const matched = observedProperty(f.roots, 'root_id');
    const result = needsYou({ ...f, roots: matched.rows, reclaim: new Map() }, NOW);
    expect(result.find((r) => r.section === 'jobs')?.items).toEqual(f.jobs.flatMap((j) => jobNeed(j, f.roots, NOW) ?? []));
    expect(matched.reads()).toBeLessThanOrEqual(f.roots.length * 4 + f.jobs.length);
  });

  it('keeps first-match semantics for duplicate IDs, online aliases and truncated paths', () => {
    const full = root({ root_id: 'rt_1', display_path: { text: 'X:\\one\\hall', truncated: false }, grant_state: 'revoked' });
    const other = root({ root_id: 'rt_1', volume_id: 'vo_other', display_path: { text: 'Y:\\different\\hall', truncated: true } });
    const detached = root({ root_id: 'rt_detached', volume_id: null, display_path: { text: 'Z:\\hall', truncated: false } });
    const prefix = '✨'.repeat(64);
    const long = root({ root_id: 'rt_long', volume_id: 'vo_long', display_path: { text: 'X:\\' + prefix + '-full', truncated: false } });
    const roots = [full, other, detached, long];
    const volumes = [volume({ display_name: 'hall', online: false, mount_points: ['A:\\'] }),
      volume({ display_name: 'hall', online: true, mount_points: ['B:\\'] }),
      volume({ volume_id: 'vo_other', display_name: 'hall', mount_points: [] }),
      volume({ volume_id: 'vo_long', display_name: prefix, mount_points: [] })];
    expect(nameDrives(volumes, roots).map((v) => v.display_name)).toEqual(['B:', 'B:', 'hall', 'The drive with ' + prefix + '-full']);
    const jobs = [job({ root_id: 'rt_1' }), job({ job_id: 'jb_2', root_id: 'rt_missing' })];
    const src: Sources = { volumes, roots, alerts: null, jobs, reclaim: new Map() };
    expect(needsYou(src, NOW).find((r) => r.section === 'jobs')?.items).toEqual(jobs.map((j) => jobNeed(j, roots, NOW)));
    expect(volumeRows(volumes, roots, NOW)[0]!.scan).toBe('No granted folder');
  });

  it('keeps per-volume row order, partial scans and missing new-since answers', () => {
    const f = joinFixture(12, 180, 1);
    expect(volumeRows(f.volumes, f.roots, NOW)).toEqual(f.volumes.flatMap((v) =>
      volumeRows([v], f.roots.filter((r) => r.volume_id === v.volume_id), NOW)));
    expect(newSinceLines(f.volumes, f.roots, f.reads)).toEqual(f.volumes.flatMap((v) =>
      newSinceLines([v], f.roots.filter((r) => r.volume_id === v.volume_id), f.reads)));
    expect(volumeRows(f.volumes, null, NOW).every((r) => r.scan === 'unknown')).toBe(true);
  });
});
