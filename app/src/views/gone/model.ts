import { escapedName } from '../../lib/format/names';
import type { CompareStatus, CompareTally, GoneReport, GoneUnknown, Job, NodeId, NullableBytes, Root, SliceNode, TreeSlice, Volume, WebNotesReport } from '../../lib/contracts.gen';
import { bytesToNumber, formatBytes, parseBytes } from '../../lib/format/bytes';
import { formatCount } from '../../lib/format/time';
import { driveName } from '../today/model';
import { squarify } from '../../../viz/layout.js';

/** What gone.answer takes at once. */
export const MOST_CHOSEN = 64;
const WANTED = 16, DRAWN = 24, LISTED = 40;

export interface Tile {
  id: NodeId;
  name: string;
  /** Its folder below the granted one, for two tiles of one name; '' at the top. */
  within: string;
  /** null: never counted. */
  files: number | null;
  bytes: string | null;
}
export interface Pieces {
  /** The granted folder, or every one read on a drive: out together, all of it is out. */
  whole: Tile[];
  tiles: Tile[];
  /** Folders too small, or too many, to draw: they are pressed in a list. */
  small: Tile[];
  /** Folders neither drawn nor listed. */
  more: number;
  /** Files in no tile and in no listed folder; null when a total is unknown. */
  loose: number | null;
  /** Every folder of the slice, to the drawn folder it is in. */
  tileOf: Map<NodeId, NodeId>;
}

/**
 * Cuts a granted folder into pieces to pull out: its folders, the largest of them opened until there are enough to choose from.
 * Several granted folders are cut together, starting from the folders themselves.
 */
export function pieces(slices: TreeSlice[]): Pieces | null {
  const nodes: SliceNode[] = [], roots: number[] = [];
  for (const { nodes: part } of slices) {
    const at = nodes.length;
    if (part.length) roots.push(at);
    for (const n of part) nodes.push(at === 0 || n.parent === null ? n : { ...n, parent: n.parent + at });
  }
  if (!roots.length) return null;
  const kids = nodes.map(() => [] as number[]);
  nodes.forEach((n, i) => { if (n.kind === 'dir' && n.parent !== null) kids[n.parent]?.push(i); });
  // Ranking decides which folders are selectable, not just their drawn geometry. Keep exact bytes;
  // parse each candidate once even when sort compares it many times. -1n ranks unknown after zero.
  const sizes = new Array<bigint | undefined>(nodes.length);
  const size = (i: number) => sizes[i] ??= parseBytes(nodes[i]!.logical_bytes) ?? -1n;
  const bySize = (a: number, b: number) => {
    const x = size(a), y = size(b);
    return x === y ? 0 : x > y ? -1 : 1;
  };
  const files = (i: number) => nodes[i]!.files;
  // A folder is opened only when nearly all it holds is in its folders: loose files could no longer be pulled out.
  const opens = (i: number) => {
    const own = files(i), inside = kids[i]!;
    if (own === null || inside.length < 2) return false;
    const bytes = size(i);
    if (bytes < 0n) return false;
    let below = 0, covered = 0n;
    for (const child of inside) {
      const count = files(child), amount = size(child);
      if (count === null || amount < 0n) return false;
      below += count;
      covered += amount;
    }
    // Missing or contradictory observations cannot establish that opening keeps at least 90%.
    return below <= own && own - below <= Math.floor(own / 10)
      && covered <= bytes && (bytes - covered) * 10n <= bytes;
  };
  let open = roots.length > 1 ? [...roots] : [...kids[roots[0]!]!];
  const shut = new Set<number>();
  while (open.length < WANTED) {
    const at = open.filter((i) => !shut.has(i) && opens(i)).sort(bySize)[0];
    if (at === undefined) break;
    if (open.length - 1 + kids[at]!.length > DRAWN) shut.add(at);
    else open = open.flatMap((i) => (i === at ? kids[at]! : [i]));
  }
  open.sort((a, b) => bySize(a, b) || a - b);
  const within = (n: SliceNode) => {
    const path: string[] = [];
    for (let p = n.parent; p !== null && (roots.length > 1 || p !== roots[0]); p = nodes[p]!.parent) path.unshift(nodes[p]!.name);
    return path.join(' / ');
  };
  const tile = (i: number): Tile => ({ id: nodes[i]!.node_id, name: nodes[i]!.name, within: within(nodes[i]!), files: files(i), bytes: nodes[i]!.logical_bytes });
  const shown = open.slice(0, DRAWN + LISTED), sum = (list: number[]) => list.reduce<number | null>((n, i) => (n === null || files(i) === null ? null : n + files(i)!), 0);
  const total = sum(roots), counted = sum(shown);
  const tileOf = new Map<NodeId, NodeId>(), drawn = new Set(open.slice(0, DRAWN));
  nodes.forEach((n, i) => { // parents come before their children
    const up = n.parent === null ? undefined : tileOf.get(nodes[n.parent]!.node_id);
    if (drawn.has(i)) tileOf.set(n.node_id, n.node_id); else if (up) tileOf.set(n.node_id, up);
  });
  return {
    whole: roots.map(tile), tiles: open.slice(0, DRAWN).map(tile), small: open.slice(DRAWN, DRAWN + LISTED).map(tile), more: open.length - shown.length, tileOf,
    loose: total === null || counted === null || counted > total ? null : total - counted,
  };
}

export interface Box { x: number; y: number; w: number; h: number }
/** Where each tile stands. Small folders are drawn larger than their share, so that a finger can reach them. */
export function boxes(tiles: Tile[], x: number, y: number, w: number, h: number): Box[] {
  if (!tiles.length || w <= 0 || h <= 0) return [];
  const raw = tiles.map((t) => Math.max(1, bytesToNumber(t.bytes) ?? 1) ** 0.34), top = Math.max(...raw);
  const weight = raw.map((v) => Math.max(v, top * 0.22)), k = (w * h) / weight.reduce((a, b) => a + b, 0);
  const out: [number, number, number, number, number][] = [];
  squarify(weight.map((v, item) => ({ v: v * k, item })).sort((a, b) => b.v - a.v || a.item - b.item), x, y, w, h, out);
  const placed: Box[] = [];
  for (const [i, bx, by, bw, bh] of out) placed[i] = { x: bx, y: by, w: bw, h: bh };
  return placed;
}

/** What a thread of a chosen folder stands for. */
export type Fate = 'lost' | 'again' | 'safe' | 'other' | 'unknown';
/** How `n` threads share out over a folder's files; anything that is there at all gets at least one. */
export function fates(f: Pick<GoneReport['folders'][number], 'only_here' | 'again' | 'elsewhere' | 'other_name' | 'not_known'>[], n: number): Fate[] {
  const sum = (k: 'only_here' | 'again' | 'elsewhere' | 'other_name' | 'not_known') => f.reduce((a, x) => a + x[k].files, 0);
  const parts: [Fate, number][] = [['safe', sum('elsewhere')], ['other', sum('other_name')], ['again', sum('again')], ['unknown', sum('not_known')], ['lost', sum('only_here')]];
  const total = parts.reduce((a, p) => a + p[1], 0);
  if (!total || n <= 0) return [];
  const some = parts.filter((p) => p[1] > 0);
  const share = some.map((p) => Math.max(1, Math.floor((p[1] / total) * n)));
  const most = share.indexOf(Math.max(...share));
  share[most] = Math.max(0, share[most]! + n - share.reduce((a, b) => a + b, 0));
  return some.flatMap(([fate], i) => Array<Fate>(share[i]!).fill(fate)).slice(0, n);
}

const files = (n: number) => `${formatCount(n)} ${n === 1 ? 'file' : 'files'}`;
const folders = (n: number) => `${formatCount(n)} ${n === 1 ? 'folder' : 'folders'}`;
const is = (n: number, one: string, many: string) => (n === 1 ? one : many);
export const sizeText = (t: CompareTally) => formatBytes(t.bytes);

export interface Verdict {
  /** After "Without X, ". */
  before: string;
  strong: string;
  tone: 'lost' | 'safe' | 'unknown';
  notes: string[];
}
const WHY: Record<GoneUnknown, (n: number) => string> = {
  waiting: (n) => `${files(n)} ${is(n, 'waits', 'wait')} to be compared.`,
  refused: (n) => `${files(n)} could not be compared: ${is(n, 'it', 'they')}, or a file of the same size, could not be read.`,
  left_out: (n) => `${files(n)} ${is(n, 'was', 'were')} not compared: ${is(n, 'it', 'they')}, or a file of the same size, ${is(n, 'is', 'are')} of a kind Loomward never reads.`,
  changed: (n) => `${files(n)} changed after the comparison, or the equal file did. Read the folder again, then compare.`,
  not_looked: (n) => `${files(n)} could not be looked at again in time.`,
};

/** The answer in words. "Nothing" is said only for the engine's own nothing_lost. */
export function verdict(r: GoneReport): Verdict {
  const sum = (k: 'only_here' | 'again' | 'elsewhere' | 'other_name' | 'not_known'): number => r.folders.reduce((a, f) => a + f[k].files, 0);
  const count = (k: 'empty_files' | 'links' | 'not_listed' | 'changed_folders') => r.folders.reduce((a, f) => a + f[k], 0);
  const lost = sum('only_here'), other = sum('other_name'), elsewhere = sum('elsewhere'), again = sum('again');
  const open = sum('not_known') > 0 || count('not_listed') > 0 || count('changed_folders') > 0;
  const notes: string[] = [];
  if (r.verdict === 'some_lost') notes.push(`${is(lost, 'It is', 'They are')} in none of the other folders Loomward has read${again ? `; ${formatCount(again)} more ${is(again, 'file is a copy', 'files are copies')} of ${is(lost, 'it', 'them')}` : ''}.`);
  if (elsewhere) notes.push(`${r.verdict === 'nothing_lost' && elsewhere > 1 ? 'All ' : ''}${files(elsewhere)} ${is(elsewhere, 'has', 'have')} an equal one elsewhere: compared byte by byte, and still there just now.`);
  if (other) notes.push(`${files(other)} ${is(other, 'has', 'have')} another name outside. That is the same file, not a copy: it outlives this folder, not the disk.`);
  for (const w of r.reasons) if (w.files) notes.push(WHY[w.reason](w.files));
  if (count('not_listed')) notes.push(`${folders(count('not_listed'))} ${is(count('not_listed'), 'was', 'were')} not read to the end, so there may be files nobody has counted.`);
  if (count('changed_folders')) notes.push(`${folders(count('changed_folders'))} changed since the last reading. Read the folder again to be sure.`);
  if (count('empty_files')) notes.push(`${formatCount(count('empty_files'))} empty ${is(count('empty_files'), 'file', 'files')} would go too.`);
  if (count('links')) notes.push(`${formatCount(count('links'))} ${is(count('links'), 'link', 'links')} would go; what ${is(count('links'), 'it points', 'they point')} to stays.`);
  if (r.verdict === 'some_lost') return { before: `you would lose ${open ? 'at least ' : ''}`, strong: files(lost), tone: 'lost', notes };
  if (r.verdict === 'nothing_lost') return { before: 'you would lose ', strong: 'nothing', tone: 'safe', notes };
  return { before: 'it is ', strong: 'not known what you would lose', tone: 'unknown', notes };
}

const REFUSED: Record<string, string> = {
  access_denied: 'Windows did not allow it', sharing_violation: 'in use by another program', changed_during_read: 'changed while it was read',
  others_not_read: 'the other files of its size could not be read', offline: 'not on this PC', placeholder: 'only in the cloud', reparse_point: 'a link',
  io: 'the disk gave an error', identity_unverified: 'it was no longer the same file',
};
export interface Comparing {
  line: string;
  notes: string[];
  /** What the button does, or null when there is nothing left to compare. */
  start: 'Compare them' | 'Go on' | null;
}
/** How far the comparison is, from the counts and the last job. */
export function comparing(s: CompareStatus, job: Job | null): Comparing {
  const notes: string[] = [], w = s.waiting.files, done = s.compared.files;
  if (s.refused.files) notes.push(`${files(s.refused.files)} could not be read: ${s.refusals.map((r) => `${formatCount(r.files)} ${REFUSED[r.reason] ?? 'for another reason'}`).join(', ')}.`);
  if (s.left_out.files) notes.push(`${files(s.left_out.files)} ${is(s.left_out.files, 'is', 'are')} of a kind Loomward never reads, or ${is(s.left_out.files, 'shares its', 'share their')} size only with such files.`);
  if (!s.listed) notes.push('Some folders were not read to the end, or hold a link: there may be files nobody has counted.');
  const paused = job?.kind === 'compare' && (job.state === 'cancelled' || job.state === 'failed');
  const line = w ? `${files(w)} (${sizeText(s.waiting)}) ${is(w, 'shares its', 'share their')} size with another and ${is(w, 'was', 'were')} not compared yet.`
    : done ? `${files(done)} (${sizeText(s.compared)}) of the same size were compared byte by byte.`
    : s.refused.files || s.left_out.files ? 'No files of the same size could be compared.' : 'No two files share a size, so there is nothing to compare.';
  if (w && done) notes.unshift(`${files(done)} compared so far.`);
  return { line, notes, start: w ? (paused || done ? 'Go on' : 'Compare them') : null };
}

/** Finding a file on a hard disk takes about as long as reading this much of it. Without it many small files are "99%" for minutes. */
const FINDING = 2_000_000;
/** 0..1, by the bytes and the files together. Null: not started. */
export function progress(job: Job | null): number | null {
  const p = job?.compare_progress;
  if (!p) return null;
  const all = (bytesToNumber(p.bytes_total) ?? 0) + p.files_total * FINDING;
  return all > 0 ? Math.min(1, ((bytesToNumber(p.bytes_done) ?? 0) + p.files_done * FINDING) / all) : null;
}
/** "About 4 minutes left", from the pace so far; '' until there is a pace to go by. */
export function timeLeft(job: Job | null, now: number): string {
  const at = progress(job), since = now - Date.parse(job?.started_at ?? '');
  if (at === null || at < 0.02 || at >= 1 || !(since >= 5000)) return '';
  const minutes = Math.round((since / at) * (1 - at) / 60_000);
  return minutes < 1 ? 'Less than a minute left.' : `About ${formatCount(minutes)} ${is(minutes, 'minute', 'minutes')} left.`;
}

/** What one folder comes to by itself, for its place in the picture. */
export interface Outlook { text: string; tone: Verdict['tone'] }
export function outlook(r: GoneReport): Outlook {
  const v = verdict(r);
  if (v.tone === 'lost') return { tone: 'lost', text: `${formatCount(r.folders.reduce((a, f) => a + f.only_here.files, 0))}${v.before.includes('at least') ? ' or more' : ''} only here` };
  return v.tone === 'safe' ? { tone: 'safe', text: 'nothing lost' } : { tone: 'unknown', text: r.reasons.some((x) => x.reason === 'waiting') ? 'not known yet' : 'not known' };
}
/** A pressed folder's fresh answer beside what was said of it before. When they differ the disk changed, so the others are asked again too; while a comparison runs that is no sign, and all are asked again at its end. */
export function heard(own: ReadonlyMap<NodeId, Outlook>, asked: NodeId[], r: GoneReport, comparing: boolean): ReadonlyMap<NodeId, Outlook> {
  const before = asked.length === 1 ? own.get(asked[0]!) : undefined, fresh = outlook(r);
  return !before || (before.tone === fresh.tone && before.text === fresh.text) ? own : new Map([...(comparing ? own : []), [asked[0]!, fresh]]);
}
/** Before a folder is chosen: what is already certain, or null when nothing is. */
export function atRest(s: CompareStatus | null, tiles: Tile[], own: ReadonlyMap<NodeId, Outlook>): { head: string; note: string } | null {
  if (!s || !tiles.length) return null;
  const all = tiles.map((t) => own.get(t.id)), n = tiles.length, waits = s.waiting.files > 0;
  const lose = all.filter((o) => o?.tone === 'lost').length, open = all.some((o) => !o || o.tone === 'unknown');
  if (waits && !lose) {
    const lone = s.lone.files; // said only while no folder has a number of its own: the two count different things
    return lone ? { head: `At least ${files(lone)} ${is(lone, 'exists', 'exist')} only once.`, note: `No other file Loomward has read has the same size, so ${is(lone, 'it has', 'they have')} no copy there.` } : null;
  }
  if (n < 2 || (open && !waits)) return null;
  if (open) return { head: `At least ${formatCount(lose)} of these ${formatCount(n)} folders ${is(lose, 'holds', 'hold')} files that are only there.`, note: 'More is known once the files that share a size are compared.' };
  // The good news first: somebody short of space looks for the folder that nothing would be lost without.
  // By name only when no other folder in the picture answers to it: a "Photos" that is safe is not the other "Photos".
  const called = (t: Tile) => `${escapedName(t.name)}${t.within ? ` in ${escapedName(t.within)}` : ''}`;
  const same = (a: string, b: string) => a.toLowerCase() === b.toLowerCase(), good = tiles.filter((t) => own.get(t.id)?.tone === 'safe'), safe = good.map(called);
  const clear = good.every((t) => !tiles.some((x) => x !== t && (same(called(x), called(t)) || (!t.within && same(x.name, t.name)))));
  if (lose && safe.length === 1 && clear) return {
    head: `Without ${safe[0]}, you would lose nothing.`,
    note: `${n === 2 ? 'The other folder in the picture holds' : 'All the other folders in the picture hold'} files that are only there. Each was looked at alone, among what Loomward has read. Press one to pull it out.`,
  };
  if (lose && safe.length) return {
    head: `${formatCount(safe.length)} of these ${formatCount(n)} folders ${is(safe.length, 'holds', 'hold')} nothing that is only there.`,
    note: `${clear ? `${safe.slice(0, 3).join(', ')}${safe.length > 3 ? ` and ${formatCount(safe.length - 3)} more` : ''}` : 'Look for “nothing lost” in the picture'}. Each was looked at alone, among what Loomward has read. ${safe.length > 1 ? 'Two that hold the same files keep each other safe, so pull them out together to see.' : 'Press one to pull it out.'}`,
  };
  return {
    head: lose === n ? `Each of these ${formatCount(n)} folders holds files that are only there.` : 'None of these folders holds a file that is only there.',
    note: `Each was looked at alone, among what Loomward has read. ${n - lose > 1 ? 'Two that hold the same files keep each other safe, so pull them out together to see.' : 'Press one to pull it out.'}`,
  };
}

export const addBytes = (of: { bytes: string }[]): string => of.reduce((a, x) => a + (parseBytes(x.bytes) ?? 0n), 0n).toString();

export interface Drive { id: string; name: string; roots: Root[]; used: NullableBytes }
/** Every drive with an active granted folder that has been read; its name as it stands inside a sentence. */
export function drives(volumes: Volume[] | null, roots: Root[]): Drive[] {
  return (volumes ?? []).flatMap((v) => {
    const own = roots.filter((r) => r.grant_state === 'active' && r.volume_id === v.volume_id);
    const all = parseBytes(v.capacity_bytes), free = parseBytes(v.free_bytes);
    const used = v.online && all !== null && free !== null && all >= free ? (all - free).toString() : null;
    return own.length ? [{ id: v.volume_id, name: driveName(v.display_name, v.volume_id, roots, volumes).replace(/^The drive with /, 'the drive with '), roots: own, used }] : [];
  });
}
/** What an answer about a drive leaves out. Said every time: only granted folders were read. */
export function driveNotes(d: Drive, plan: Pieces, r: GoneReport): string[] {
  // A folder granted inside another is counted in the outer one.
  const under = (r: Root) => d.roots.some((o) => o !== r && !o.display_path.truncated && r.display_path.text.toLowerCase().startsWith(`${o.display_path.text.replace(/\\+$/, '').toLowerCase()}\\`));
  const sizes = plan.whole.filter((_, i) => d.roots[i] && !under(d.roots[i]!)).map((t) => t.bytes);
  const known = !sizes.includes(null), read = formatBytes(addBytes(sizes.flatMap((bytes) => (bytes === null ? [] : [{ bytes }]))));
  return [
    `Loomward has read ${folders(plan.whole.length)} on it, holding ${known ? read : `at least ${read}`}. ${d.used === null ? 'How much else is on the drive is not known' : `${formatBytes(d.used)} are used on the drive`}; what was not read is not in this answer.`,
    ...(r.folders.some((f) => f.elsewhere.files) ? ['Another drive letter can be a part of the same disk. A copy there would go with it.'] : []),
  ];
}

/** Which of the files that are only here came from the web, by the note Windows keeps beside them. Never that they could be had again. */
export function fromWeb(r: WebNotesReport): { line: string; notes: string[] } {
  const files = (n: number) => `${formatCount(n)} ${n === 1 ? 'file' : 'files'}`;
  const missed = r.not_looked.files ? [`${files(r.not_looked.files)} could not be looked at: changed since the last reading, kept online only, out of reach, or too many at once.`] : [];
  if (!r.looked.files) return { line: 'None of these files could be looked at now.', notes: [] };
  if (!r.noted.files) return { line: `Windows noted no web address for ${r.looked.files === 1 ? 'the one file' : `any of the ${files(r.looked.files)}`} it was asked about.`, notes: ['That does not mean they came from elsewhere: files out of a zip, for one, have no such note.', ...missed] };
  return {
    line: `For ${formatCount(r.noted.files)} of ${files(r.looked.files)}, ${formatBytes(r.noted.bytes)}, Windows noted a web address when ${is(r.noted.files, 'it was', 'they were')} saved.`,
    notes: [`It says where ${is(r.noted.files, 'it', 'they')} came from. Nobody has checked that ${is(r.noted.files, 'it is', 'they are')} still there, and you may have changed ${is(r.noted.files, 'it', 'them')} since.`, ...missed],
  };
}
