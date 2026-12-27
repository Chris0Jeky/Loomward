import type { AlertItem, AlertReport, AlertSettings, ChangesNewSince, GroupKind, Job, JobKind, NewSinceReason, ReclaimPlan, Root, Volume } from '../../lib/contracts.gen';
import { formatBytes, parseBytes } from '../../lib/format/bytes';
import { diskHealthLine, hasDiskHealthWarning } from '../../lib/format/volume';
import { measured, threshold } from '../alerts/model';

/**
 * Today is assembled from commands other views already call. Every source can be missing on its own
 * (null): a missing source is named, never read as "nothing there" (invariant 4).
 */
export interface Sources {
  volumes: Volume[] | null;
  roots: Root[] | null;
  alerts: AlertReport | null;
  jobs: Job[] | null;
  /** reclaim.plan per nearly full volume with a granted folder; null is a plan that could not be read. */
  reclaim: Map<string, ReclaimPlan | null>;
}

const MINUTE = 60_000;

/**
 * "5 min ago". A missing or unparsable time, and a time ahead of this clock (clock skew), are
 * "at an unknown time" (the clock-ahead form says so): never "just now" and never a fresh age (invariant 4).
 * Same wording and rule as reclaim/model.ts observationAge.
 */
export function ageText(at: string | null | undefined, now: number): string {
  const t = at ? Date.parse(at) : NaN;
  if (Number.isNaN(t)) return 'at an unknown time';
  const elapsed = now - t;
  if (elapsed < 0) return 'at an unknown time (clock ahead)';
  const m = Math.floor(elapsed / MINUTE);
  if (m < 1) return 'just now';
  if (m < 60) return `${m} min ago`;
  const h = Math.floor(m / 60);
  if (h < 48) return `${h} h ago`;
  return `${Math.floor(h / 24)} d ago`;
}

const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

/** Fraction of capacity in use, or null when either figure is unknown or they contradict each other. */
export function usedFraction(v: Pick<Volume, 'capacity_bytes' | 'free_bytes'>): number | null {
  const cap = parseBytes(v.capacity_bytes);
  const free = parseBytes(v.free_bytes);
  if (cap === null || free === null || cap === 0n || free > cap) return null;
  const used = Number(((cap - free) * 10000n) / cap) / 10000;
  return used || (free < cap ? 0.0001 : 0); // a disk with something on it is never empty
}

/** "91%" of a disk. Neither end is reached by rounding: only a disk with no free byte reads 100%, only an empty one 0%. */
export function percentFull(used: number): string {
  const p = Math.round(used * 100);
  if (p === 100 && used < 1) return '99%';
  if (p === 0 && used > 0) return 'under 1%';
  return `${p}%`;
}

export interface VolumeRow {
  id: string;
  name: string;
  online: boolean;
  used: number | null;
  /** "212 GiB free of 2.00 TiB", or what is unknown; "Last observed: ..." for an offline volume. */
  space: string;
  tier: string;
  /** Last scan of the granted folders on this volume, in words. */
  scan: string;
  /** The "Disk health" line for this volume (see healthReading). */
  health: string;
  /** True when the health line is unknown: not observed, hidden behind a bridge, or not reported. Never a healthy reading. */
  healthUnknown: boolean;
  /** True when the drive itself reported a critical warning; shown prominently, still as the drive's report. */
  healthWarning: boolean;
  /** Everything not known or not current about the row, said plainly. */
  unknowns: string[];
}

export function tierText(v: Volume): string {
  return v.tier.tier === null ? 'Tier unknown' : `Tier ${v.tier.tier} · ${v.tier.basis === 'declared' ? 'declared' : 'hinted'}`;
}

/**
 * The Disk health line for a Today row: diskHealthLine() unchanged, which itself reads an offline volume (not queried) as
 * not observed whatever it last held. Unknown is never healthy (invariant 4).
 */
export function healthReading(v: Volume): { text: string; unknown: boolean; warning: boolean } {
  const health = v.online ? v.storage_path?.health : undefined;
  const unknown = health?.state !== 'counters_present' || !health.counters;
  return { text: diskHealthLine(v), unknown, warning: hasDiskHealthWarning(v) };
}

const activeRoots = (roots: Root[]) => roots.filter((r) => r.grant_state === 'active');

/** A projection-local join: preserve source order and exclude inactive grants without repeating a full scan. */
function activeRootLookup(roots: Root[], queries: number): (id: string) => Root[] {
  if (queries <= 1) return (id) => activeRoots(roots).filter((r) => r.volume_id === id);
  const byVolume = new Map<string, Root[]>();
  for (const r of roots) {
    if (r.grant_state !== 'active' || r.volume_id === null) continue;
    const existing = byVolume.get(r.volume_id);
    if (existing) existing.push(r);
    else byVolume.set(r.volume_id, [r]);
  }
  return (id) => byVolume.get(id) ?? [];
}

/** A keyed join must keep the FIRST match, as Array.find did, even on duplicate wire IDs. */
function firstLookup<T>(rows: T[], key: (r: T) => string, queries: number): (id: string) => T | undefined {
  if (queries <= 1) return (id) => rows.find((r) => key(r) === id);
  const byId = new Map<string, T>();
  for (const r of rows) { const id = key(r); if (!byId.has(id)) byId.set(id, r); }
  return (id) => byId.get(id);
}

export function volumeRows(volumes: Volume[], roots: Root[] | null, now: number): VolumeRow[] {
  const rootsOn = activeRootLookup(roots ?? [], volumes.length);
  return volumes.map((v) => {
    const unknowns: string[] = [];
    const free = parseBytes(v.free_bytes);
    const cap = parseBytes(v.capacity_bytes);
    if (!v.online) unknowns.push(`Offline: space figures are from the last observation, ${ageText(v.observed_at, now)}.`);
    if (free === null && cap === null) unknowns.push('Free space and capacity were not observed.');
    else if (free === null) unknowns.push('Free space was not observed.');
    else if (cap === null) unknowns.push('Capacity was not observed.');
    else if (usedFraction(v) === null) unknowns.push('Free space and capacity contradict each other, so no fill level is drawn.');
    if (v.tier.tier === null) unknowns.push('No tier is declared or hinted.');

    let scan: string;
    if (roots === null) {
      scan = 'unknown';
      unknowns.push('Granted folders could not be read, so scan age is unknown.');
    } else {
      const mine = rootsOn(v.volume_id);
      const done = mine.flatMap((r) => (r.scan.finished_at ? [r.scan.finished_at] : []));
      const newest = done.reduce<string | null>((a, b) => (a === null || Date.parse(b) > Date.parse(a) ? b : a), null);
      if (!mine.length) scan = 'No granted folder';
      else if (newest === null) scan = 'Never scanned';
      else scan = ageText(newest, now);
      if (mine.length && done.length < mine.length && newest !== null) unknowns.push(`${plural(mine.length - done.length, 'granted folder')} not scanned yet.`);
      const partial = mine.filter((r) => r.scan.state === 'partial' || r.scan.coverage === 'partial').length;
      if (partial) unknowns.push(`${plural(partial, 'granted folder')} scanned only in part.`);
    }
    // An offline volume's figures are old: they are worded as such and draw no fill level (never shown as current).
    const space = `${formatBytes(v.free_bytes)} free of ${formatBytes(v.capacity_bytes)}`;
    const health = healthReading(v);
    return {
      id: v.volume_id, name: v.display_name, online: v.online, used: v.online ? usedFraction(v) : null,
      space: v.online ? space : `Last observed: ${space}`,
      tier: tierText(v), scan, health: health.text, healthUnknown: health.unknown, healthWarning: health.warning, unknowns,
    };
  });
}

const ENGINE_NAME_MAX = 64; // characters the engine keeps of a volume's name
const leaf = (path: string): string => path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;

/**
 * The engine names a volume after the first folder granted on it, so "My stuff is 94% full" would be said of the drive.
 * Such a name becomes "The drive with My stuff" (with the whole path when folders of that name sit on two drives); any other
 * name is kept. Where Windows told the letter, it is simply "C:". Only roots in the current list are matched, so this never brings back the name of a forgotten folder.
 */
export function driveName(name: string, volumeId: string | null, roots: Root[] | null, volumes: Volume[] | null = null): string {
  if (volumeId === null || !roots) return name;
  const canBeCut = [...name].length === ENGINE_NAME_MAX;
  const named = (text: string) => text === name || (canBeCut && text.startsWith(name));
  const path = roots.filter((r) => r.volume_id === volumeId && !r.display_path.truncated).map((r) => r.display_path.text).find((p) => named(p) || named(leaf(p)));
  if (path === undefined) return name;
  const letter = volumes?.find((v) => v.volume_id === volumeId && v.online)?.mount_points.find((m) => /^[A-Z]:\\$/.test(m));
  if (letter) return letter.slice(0, 2);
  const shared = roots.some((r) => r.volume_id !== volumeId && leaf(r.display_path.text) === leaf(path));
  return `The drive with ${shared ? path : leaf(path)}`;
}
/** Batch naming joins current roots only. Unlike scan coverage, naming uses all listed roots (even inactive ones),
 * and truncated paths may still demonstrate another volume with the same leaf. No index survives a projection. */
function driveNamer(roots: Root[] | null, volumes: Volume[] | null, queries: number): (name: string, id: string | null) => string {
  if (queries <= 1 || !roots) return (name, id) => driveName(name, id, roots, volumes);
  const paths = new Map<string, { text: string; leaf: string }[]>();
  const leaves = new Map<string, { first: string | null; shared: boolean }>();
  for (const r of roots) {
    const id = r.volume_id;
    const path = r.display_path;
    const tail = leaf(path.text);
    const existing = leaves.get(tail);
    if (!existing) leaves.set(tail, { first: id, shared: false });
    else if (existing.first !== id) existing.shared = true;
    if (id !== null && !path.truncated) {
      const mine = paths.get(id);
      const entry = { text: path.text, leaf: tail };
      if (mine) mine.push(entry);
      else paths.set(id, [entry]);
    }
  }
  // The old find selected the first ONLINE alias, not necessarily the first volume with this ID.
  const onlineVolume = firstLookup((volumes ?? []).filter((v) => v.online), (v) => v.volume_id, queries);
  return (name, id) => {
    if (id === null) return name;
    const canBeCut = [...name].length === ENGINE_NAME_MAX;
    const named = (value: string) => value === name || (canBeCut && value.startsWith(name));
    const match = paths.get(id)?.find((p) => named(p.text) || named(p.leaf));
    if (!match) return name;
    const letter = onlineVolume(id)?.mount_points.find((m) => /^[A-Z]:\\$/.test(m));
    if (letter) return letter.slice(0, 2);
    return 'The drive with ' + (leaves.get(match.leaf)?.shared ? match.text : match.leaf);
  };
}
export function nameDrives(volumes: Volume[], roots: Root[] | null): Volume[] {
  const name = driveNamer(roots, volumes, volumes.length);
  return volumes.map((v) => ({ ...v, display_name: name(v.display_name, v.volume_id) }));
}

/** Granted folders that sit on no listed volume: their space cannot be placed, and that is said. */
export function unplacedRoots(volumes: Volume[], roots: Root[]): number {
  const listed = new Set(volumes.map((v) => v.volume_id));
  return activeRoots(roots).filter((r) => r.volume_id === null || !listed.has(r.volume_id)).length;
}

/** Below the larger of the percentage and the size, exactly as the alert is defined. Unknown is never "nearly full". */
export function nearlyFull(v: Volume, s: AlertSettings): boolean {
  const cap = parseBytes(v.capacity_bytes);
  const free = parseBytes(v.free_bytes);
  if (!v.online || cap === null || free === null || cap === 0n) return false;
  const byPercent = (cap * BigInt(s.low_space_free_percent)) / 100n;
  const bySize = parseBytes(s.low_space_free_bytes) ?? 0n;
  return free < (byPercent > bySize ? byPercent : bySize);
}

/** The volumes Today asks reclaim.plan about: nearly full, with an active granted folder (without one the plan is refused). */
export function reclaimTargets(volumes: Volume[], roots: Root[], alerts: AlertReport): string[] {
  const near = volumes.filter((v) => nearlyFull(v, alerts.settings));
  if (!near.length) return [];
  const placed = new Set(activeRoots(roots).map((r) => r.volume_id));
  return near.filter((v) => placed.has(v.volume_id)).map((v) => v.volume_id);
}

/** The volume Today opens on: one below its low-space limit first, then the fullest whose fill level is known, then the first listed. */
export function leadVolume(volumes: Volume[], alerts: AlertReport | null): string | null {
  const level = (v: Volume): number => {
    const used = v.online ? usedFraction(v) : null;
    return used === null ? -1 : used + (alerts && nearlyFull(v, alerts.settings) ? 1 : 0);
  };
  return volumes.reduce<Volume | null>((best, v) => (!best || level(v) > level(best) ? v : best), null)?.volume_id ?? null;
}

/** What the large line says after the volume's name. */
export function statement(row: Pick<VolumeRow, 'online' | 'used'>): string {
  if (!row.online) return ' is offline';
  return row.used === null ? ' did not say how full it is' : ` is ${percentFull(row.used)} full`;
}

/** Where the open volume leads: at most two, the most useful first. Every one is a page that only reads. */
export function nextSteps(id: string, roots: Root[] | null, plans: Sources['reclaim'], news: NewSinceLine[]): { href: string; text: string }[] {
  const out: { href: string; text: string }[] = [];
  const read = !!roots && activeRoots(roots).some((r) => r.volume_id === id && r.scan.generation !== null);
  if (plans.has(id) && read) out.push({ href: `#/room?volume=${encodeURIComponent(id)}`, text: 'Make room' });
  if (plans.get(id)) out.push({ href: `#/reclaim?volume=${encodeURIComponent(id)}`, text: 'See what could go' });
  const grew = news.find((n) => n.volumeId === id)?.href;
  if (grew && out.length < 2) out.push({ href: grew, text: 'See what is new' });
  const here = roots && activeRoots(roots).filter((r) => r.volume_id === id);
  if (!out.length && here?.some((r) => r.scan.generation !== null)) out.push({ href: '#/explorer', text: 'Look inside' });
  if (!out.length && here && !here.length) out.push({ href: '#/health', text: 'Grant a folder' });
  return out.length ? out : [{ href: '#/tiers', text: 'Open Tiers' }];
}

export type Section = 'alerts' | 'roots' | 'jobs' | 'reclaim';

export interface Need {
  key: string;
  section: Section;
  /** A file or volume name from the machine: always rendered through VisibleName. */
  name: string | null;
  /** The volume it is about, or null when that is not known. */
  volume: string | null;
  text: string;
  view: string;
  linkText: string;
}

export const SECTION_TITLES: Record<Section, string> = {
  alerts: 'Alerts', roots: 'Granted folders', jobs: 'Unfinished work', reclaim: 'Reclaim on a nearly full volume',
};

/** The human name of every view Today links to; a view with no entry falls back to its slug. */
const VIEW_NAMES: Record<string, string> = {
  alerts: 'Alerts', health: 'Grants & health', duplicates: 'Duplicates', reclaim: 'Reclaim', review: 'Learning review',
};
export const linkName = (view: string): string => VIEW_NAMES[view] ?? view;

/** Where "and N more" points: every distinct view among the items not shown (jobs of mixed kinds live in several views). */
export function moreViews(items: Need[], shown: number): string[] {
  return [...new Set(items.slice(shown).map((i) => i.view))];
}

export function rootNeed(r: Root): Need | null {
  if (r.grant_state === 'identity_changed') {
    return { key: `root-${r.root_id}`, section: 'roots', name: r.display_path.text, volume: r.volume_id, text: 'now looks like a different folder, so its grant no longer applies. Grant it again to use it.', view: 'health', linkText: 'Open Grants & health' };
  }
  if (r.grant_state !== 'active') return null;
  const why: Partial<Record<Root['scan']['state'], string>> = {
    never_scanned: 'has not been scanned yet.',
    stale: 'was scanned before the folder changed, so the numbers are out of date.',
    failed: 'failed its last scan.',
    partial: 'was only partly scanned, so its numbers are incomplete.',
  };
  // A finished scan whose coverage is not complete is not a clean result either (invariant 4).
  const incompleteCoverage = r.scan.state === 'complete' && r.scan.coverage !== 'complete'
    ? `finished, but its coverage is ${r.scan.coverage}, so its numbers may be incomplete.` : undefined;
  const text = why[r.scan.state] ?? incompleteCoverage;
  return text ? { key: `root-${r.root_id}`, section: 'roots', name: r.display_path.text, volume: r.volume_id, text, view: 'health', linkText: 'Rescan in Grants & health' } : null;
}

const JOB_WORDS: Record<JobKind, { what: string; view: string; link: string }> = {
  scan: { what: 'Scan', view: 'health', link: 'Open Grants & health' },
  duplicates: { what: 'Duplicate inspection', view: 'duplicates', link: 'Open Duplicates' },
  reclaim: { what: 'Reclaim observation', view: 'reclaim', link: 'Open Reclaim' },
  coverage: { what: 'Coverage check', view: 'duplicates', link: 'Open Duplicates' },
  compare: { what: 'Comparison of same-size files', view: 'gone', link: 'Open If it were gone' },
  refit: { what: 'Model refit', view: 'review', link: 'Open Learning review' },
  teacher: { what: 'Teacher request', view: 'review', link: 'Open Learning review' },
};
const OPEN: Job['state'][] = ['queued', 'running', 'cancel_requested'];
const STATE_WORDS: Partial<Record<Job['state'], string>> = { queued: 'is queued', running: 'is running', cancel_requested: 'is being cancelled' };

export function jobNeed(j: Job, roots: Root[] | null, now: number): Need | null {
  if (!OPEN.includes(j.state)) return null;
  return jobNeedForRoot(j, j.root_id ? roots?.find((r) => r.root_id === j.root_id) : undefined, now);
}
function jobNeedForRoot(j: Job, root: Root | undefined, now: number): Need {
  const w = JOB_WORDS[j.kind];
  const since = j.started_at ? `, started ${ageText(j.started_at, now)}` : '';
  const what = root ? w.what.toLowerCase() : w.what; // a named folder comes first: "<folder> scan is running"
  return { key: `job-${j.job_id}`, section: 'jobs', name: root ? root.display_path.text : null, volume: root?.volume_id ?? null, text: `${what} ${STATE_WORDS[j.state]}${since}.`, view: w.view, linkText: w.link };
}

const GROUP_WORDS: Record<GroupKind, string> = {
  tool_owned_cleanup: 'Tool-owned cleanup', relocate: 'Relocate', archive_candidates: 'Archive candidates', informational: 'Informational',
};

/**
 * The group of candidates with the most known reclaimable bytes. Candidates whose reclaimable size is not yet
 * observed stay unknown, never zero; a group with nothing known is ranked by what it holds, and says so.
 */
export function largestGroup(plan: ReclaimPlan): { name: string; text: string } | null {
  const groups = plan.groups.filter((g) => g.kind !== 'informational' && g.candidates.length).map((g) => {
    let known = 0n;
    let held = 0n;
    let unknown = 0;
    let heldUnknown = 0; // a stale root's candidates carry no sizes at all: unknown, never zero
    for (const c of g.candidates) {
      const r = parseBytes(c.reclaimable_bytes);
      if (r === null) unknown++; else known += r;
      const h = parseBytes(c.allocated_bytes) ?? parseBytes(c.logical_bytes);
      if (h === null) heldUnknown++; else held += h;
    }
    return { g, known, held, unknown, heldUnknown };
  });
  if (!groups.length) return null;
  const best = groups.reduce((a, b) => (b.known > a.known || (b.known === a.known && b.held > a.held) ? b : a));
  const n = plural(best.g.candidates.length, 'candidate');
  const holds = best.heldUnknown === best.g.candidates.length ? 'their size is not observed either'
    : `the folders hold ${best.heldUnknown ? 'at least ' : ''}${formatBytes(String(best.held))}`;
  const size = best.unknown === best.g.candidates.length
    ? `reclaimable size not observed yet (${holds})`
    : `${formatBytes(String(best.known))} reclaimable${best.unknown ? `, ${best.unknown} not observed yet` : ''}`;
  const caveat = plan.partial || plan.truncated || plan.budget_hit ? ' The plan is partial.' : '';
  return { name: GROUP_WORDS[best.g.kind], text: `${n}, ${size}.${caveat}` };
}

/** The "needs you" items, grouped by section in display order. Sections with nothing in them are left out. */
export function needsYou(src: Sources, now: number): { section: Section; items: Need[] }[] {
  const items: Need[] = [];
  const seen = new Map<string, number>();
  const alerts = src.alerts?.items ?? [];
  const jobs = src.jobs ?? [];
  const name = driveNamer(src.roots, src.volumes, alerts.filter((i) => i.status === 'alert' && !i.root_id).length);
  const rootQueries = alerts.filter((i) => i.status === 'alert' && i.volume_id === null && i.root_id !== null).length
    + jobs.filter((j) => OPEN.includes(j.state) && j.root_id).length;
  const rootById = firstLookup(src.roots ?? [], (r) => r.root_id, rootQueries);
  const volumeById = firstLookup(src.volumes ?? [], (v) => v.volume_id, src.reclaim.size);
  for (const i of alerts) {
    if (i.status === 'alert') {
      // The key names what the alert is about, not its place in the list: a refresh that adds one must not turn this one into another.
      const about = `alert-${i.kind}-${i.volume_id ?? ''}-${i.root_id ?? ''}`;
      const n = (seen.get(about) ?? 0) + 1;
      seen.set(about, n);
      items.push({ key: n > 1 ? `${about}-${n}` : about, section: 'alerts', name: i.root_id ? i.label : name(i.label, i.volume_id), volume: i.volume_id ?? (i.root_id === null ? undefined : rootById(i.root_id)?.volume_id) ?? null, text: i.kind === 'fast_growth' ? `grew ${measured(i)} between complete scans, flagged at ${threshold(i)}.` : `has ${measured(i)}, ${threshold(i)}.`, view: 'alerts', linkText: 'Open Alerts' });
    }
  }
  const rootItems = (src.roots ?? []).flatMap((r) => rootNeed(r) ?? []);
  rootItems.sort((a, b) => Number(b.text.startsWith('now looks')) - Number(a.text.startsWith('now looks')));
  items.push(...rootItems);
  for (const j of jobs) if (OPEN.includes(j.state)) items.push(jobNeedForRoot(j, j.root_id ? rootById(j.root_id) : undefined, now));
  for (const [id, plan] of src.reclaim) {
    const g = plan ? largestGroup(plan) : null;
    const vol = volumeById(id);
    if (g) items.push({ key: `reclaim-${id}`, section: 'reclaim', name: vol?.display_name ?? id, volume: id, text: `largest group is ${g.name.toLowerCase()}, ${g.text}`, view: 'reclaim', linkText: 'Open Reclaim' });
    // An incomplete plan with no candidates is not a clean volume: keep its uncertainty visible.
    else if (plan && (plan.partial || plan.budget_hit || plan.truncated)) items.push({ key: `reclaim-${id}`, section: 'reclaim', name: vol?.display_name ?? id, volume: id, text: 'reclaim plan is incomplete and found no candidates yet; that is not a clean result.', view: 'reclaim', linkText: 'Open Reclaim' });
  }
  const order: Section[] = ['alerts', 'roots', 'jobs', 'reclaim'];
  return order.map((section) => ({ section, items: items.filter((i) => i.section === section) })).filter((s) => s.items.length);
}

/** Alert statuses that say why no alert was raised: the threshold could not be evaluated, so the alert is not clean either. */
const NOT_EVALUATED: AlertItem['status'][] = ['unknown', 'insufficient_history', 'incomplete_coverage'];

/** How many alerts Loomward could not evaluate. They raise nothing in "needs you", so they are counted here instead. */
export function unevaluatedAlerts(alerts: AlertReport | null): number {
  return (alerts?.items ?? []).filter((i) => NOT_EVALUATED.includes(i.status)).length;
}

/** The sentence that counts unevaluated alerts and points at Alerts, or null when every alert was evaluated. */
export function unevaluatedLine(n: number): string | null {
  return n ? `${plural(n, 'alert')} could not be evaluated; see Alerts.` : null;
}

/** The empty "needs you" sentence: "Nothing needs you." only when nothing was missing and no alert went unevaluated. */
export function needsEmptyText(missingCount: number, unevaluatedCount: number): string {
  return missingCount || unevaluatedCount ? 'Nothing needs you in what was read.' : 'Nothing needs you.';
}

/** What `changes.new_since` answered per granted folder; null is an answer that could not be read. */
export type NewSinceReads = Map<string, ChangesNewSince | null>;

export interface NewSinceLine {
  volumeId: string;
  /** The volume's name from the machine: always rendered through VisibleName. */
  name: string;
  /** "New since the scan on 2026-10-23: 12.3 GiB in 340 files." or what is not known. */
  text: string;
  /** Everything not clean about the figure, said plainly. */
  notes: string[];
  /** The Explorer route of the largest new folder (else file), or null when there is nothing to open. */
  href: string | null;
  linkText: string;
  /** True when no figure is shown: no earlier scan, or the answer could not be read. */
  unknown: boolean;
}

const REASON_WORDS: Record<NewSinceReason, string> = {
  baseline_not_completed: 'the earlier scan did not finish',
  baseline_incomplete: 'the earlier scan was not complete',
  coverage_partial: 'the folder is only partly scanned',
  scan_running: 'a scan is running',
  catalogue_repairing: 'folder sizes are being repaired',
  changes_since_scan: 'the folder changed after its last scan',
};
const MOVED_NOTE = 'Logical size. Moved or recreated files count as new.';

/** Local calendar date of a wire timestamp, or null when it is missing or unparsable. */
const dateOf = (at: string | null | undefined): string | null => {
  const t = at ? Date.parse(at) : NaN;
  if (Number.isNaN(t)) return null;
  const d = new Date(t);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
};

/**
 * One line per volume that holds a granted folder: what arrived since each folder's previous scan, summed over
 * the folders that have one. A folder with no earlier scan or an unreadable answer adds nothing to the sum and is
 * named, never counted as zero; a partial answer says why (invariant 4). Moved and recreated files count as new.
 */
export function newSinceLines(volumes: Volume[], roots: Root[], reads: NewSinceReads): NewSinceLine[] {
  const rootsOn = activeRootLookup(roots, volumes.length);
  return volumes.flatMap((v): NewSinceLine[] => {
    const mine = rootsOn(v.volume_id);
    if (!mine.length) return [];
    const answers = mine.map((r) => reads.get(r.root_id) ?? null);
    const counted = answers.flatMap((a) => (a && a.outcome === 'ok' && a.new_files !== null && parseBytes(a.logical_bytes) !== null ? [a] : []));
    const noBaseline = answers.filter((a) => a?.outcome === 'no_baseline').length;
    const unread = answers.length - counted.length - noBaseline;
    const notes: string[] = [];
    if (noBaseline) notes.push(`${plural(noBaseline, 'granted folder')} ${noBaseline === 1 ? 'has' : 'have'} no earlier scan to compare with, so ${noBaseline === 1 ? 'it is' : 'they are'} not counted.`);
    if (unread) notes.push(`${plural(unread, 'granted folder')} could not be read, so ${unread === 1 ? 'it is' : 'they are'} not counted.`);
    const base = { volumeId: v.volume_id, name: v.display_name };
    if (!counted.length) {
      return [{ ...base, text: 'New since the last scan: not known.', notes, href: null, linkText: '', unknown: true }];
    }
    const files = counted.reduce((n, a) => n + (a.new_files ?? 0), 0);
    const bytes = counted.reduce((n, a) => n + (parseBytes(a.logical_bytes) ?? 0n), 0n);
    const dates = counted.flatMap((a) => dateOf(a.baseline?.finished_at) ?? []).sort();
    const since = counted.length === 1
      ? (dates[0] ? `the scan on ${dates[0]}` : 'an earlier scan (date unknown)')
      : (dates[0] ? `each folder's previous scan (the oldest on ${dates[0]})` : "each folder's previous scan (dates unknown)");
    const reasons = [...new Set(counted.flatMap((a) => a.partial_reasons))];
    if (counted.some((a) => a.partial)) {
      notes.unshift(reasons.length ? `Partial, so the figure may be off: ${reasons.map((x) => REASON_WORDS[x]).join('; ')}.` : 'Partial, so the figure may be off.');
    }
    notes.push(MOVED_NOTE);
    // The largest new folder (else file) across the counted folders, for Explorer.
    // Only a known size can be "the largest": an unknown-size folder is never ranked as zero, and is a last resort.
    const pick = (items: { node_id: string; logical_bytes: string | null }[]) =>
      items.reduce<{ node_id: string; size: bigint } | null>((best, i) => {
        const size = parseBytes(i.logical_bytes);
        return size !== null && (!best || size > best.size) ? { node_id: i.node_id, size } : best;
      }, null);
    const folders = counted.flatMap((a) => a.largest_folders);
    const folder = pick(folders);
    const file = folder ? null : pick(counted.flatMap((a) => a.largest_files));
    const anyFolder = folder || file ? null : folders[0];
    const target = folder ?? file ?? anyFolder;
    return [{
      ...base, text: `New since ${since}: ${counted.length < answers.length ? 'At least ' : ''}${formatBytes(String(bytes))} in ${plural(files, 'file')}.`, notes, unknown: false,
      href: target ? `#/explorer?node=${encodeURIComponent(target.node_id)}` : null,
      linkText: folder ? 'Open the largest new folder in Explorer' : file ? 'Open the largest new file in Explorer' : 'Open a new folder in Explorer',
    }];
  });
}

/** Sources that could not be read, by name. Empty means everything Today asked for arrived. */
export function missingSources(src: Sources, failedReclaim: number, failedNewSince = 0): string[] {
  const out: string[] = [];
  if (src.volumes === null) out.push('volumes');
  if (src.roots === null) out.push('granted folders');
  if (src.alerts === null) out.push('alerts');
  if (src.jobs === null) out.push('jobs');
  if (failedReclaim) out.push(failedReclaim === 1 ? 'one reclaim plan' : `${failedReclaim} reclaim plans`);
  if (failedNewSince) out.push(failedNewSince === 1 ? 'what is new in one granted folder' : `what is new in ${failedNewSince} granted folders`);
  return out;
}
