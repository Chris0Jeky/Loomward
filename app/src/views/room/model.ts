import type { Breakdown, CoverageState, NodeId, Root, SliceNode, TreeSlice } from '../../lib/contracts.gen';
import { formatBytes, parseBytes } from '../../lib/format/bytes';
import { escapedName } from '../../lib/format/names';
import { percentFull, usedFraction } from '../today/model';

/** A folder that could go to another drive as a whole. */
export interface Piece {
  id: NodeId;
  name: string;
  /** Where it is, for the plan. */
  path: string;
  /** Room it takes on the drive; null: Loomward could not look inside. */
  bytes: bigint | null;
  files: number | null;
  /** Why it has no size. */
  unread: 'denied' | 'rule' | 'later' | null;
  /** Something inside was not read, so it may be larger. */
  atLeast: boolean;
  /** The room on the drive is not known, only how much the files hold: it can take less. */
  about: boolean;
  /** Windows or installed programs are looked for here or inside: it does not move by hand. */
  stays: boolean;
  /** Another program may keep it, or a folder inside, in step with the internet. */
  synced: boolean;
  /** Every folder inside is in view, so nothing of the two above can be hidden in it. */
  seen: boolean;
  kids: Piece[];
}
export interface Filling {
  /** The largest first; what could not be read stands last. */
  pieces: Piece[];
  /** Files beside these folders, and folders that are not listed. */
  loose: bigint;
  unlisted: boolean;
  /** All that was read. */
  read: bigint;
  /** Every included root has a known allocated-byte subtotal, not just logical bytes. */
  readAllocated: boolean;
  /** Some files have, or may have, a second name, so a folder can take less room than its files add up to. */
  linked: boolean;
}

const GAPS: CoverageState[] = ['denied', 'excluded', 'unscanned'];
const unread = (n: SliceNode): Piece['unread'] => (n.coverage === 'denied' ? 'denied' : n.coverage === 'excluded' ? 'rule' : n.files === null ? 'later' : null);
const size = (n: SliceNode) => (unread(n) ? null : parseBytes(n.allocated_bytes) ?? parseBytes(n.logical_bytes));
const bare = (r: Root) => r.display_path.text.replace(/\\+$/, '');
/** A folder granted inside another one is a part of it, and counted there. */
export const within = (r: Root, others: Root[]): boolean => others.some((o) => o !== r && !o.display_path.truncated && `${bare(r)}\\`.toLowerCase().startsWith(`${bare(o)}\\`.toLowerCase()) && (bare(o).length < bare(r).length || others.indexOf(o) < others.indexOf(r)));

type Answer = { root: Root; slice: TreeSlice };

/** Only an actual outer grant can hide a nested one. Build its unread prefixes once per snapshot,
 * not a complete set of display paths for every pair of roots on the drive. */
function countedAnswers(answers: Answer[]): Answer[] {
  if (answers.length < 2) return answers;
  const keyed = answers.map((answer) => ({ answer, key: (bare(answer.root) + '\\').toLowerCase() }));
  const gaps = new Map<Answer, string[]>();
  const leftOut = (outer: Answer, key: string): boolean => {
    let prefixes = gaps.get(outer);
    if (!prefixes) {
      prefixes = [];
      const nodes = outer.slice.nodes;
      if (nodes.some((n) => n.kind === 'dir' && unread(n) !== null)) {
        const at: string[] = [], base = bare(outer.root);
        for (const [i, n] of nodes.entries()) {
          at[i] = n.parent === null ? base : `${at[n.parent]}\\${n.name}`;
          if (n.kind === 'dir' && unread(n) !== null) prefixes.push((at[i] + '\\').toLowerCase());
        }
      }
      gaps.set(outer, prefixes);
    }
    return prefixes.some((prefix) => key.startsWith(prefix));
  };
  return keyed.filter(({ answer, key }) => {
    // Keep encounter order and the original Root objects for within's equal-path tie break.
    const possible = keyed.filter((o) => o.answer === answer || (
      (o.answer.root === answer.root || (!o.answer.root.display_path.truncated && key.startsWith(o.key)))
      && !leftOut(o.answer, key)
    ));
    return !within(answer.root, possible.map((o) => o.answer.root));
  }).map((o) => o.answer);
}

/**
 * The granted folders of one drive, cut into what could move: the folders inside a single granted one, or the granted ones themselves.
 * The engine calls every folder partial as soon as one was refused. Where each refusal is in view, only the folders around it are.
 */
export function filling(answers: Answer[]): Filling {
  const read = countedAnswers(answers);
  const tops: Piece[] = [], one = read.length === 1;
  let all = 0n, linked = false, unlisted = false, readAllocated = true;
  for (const { root, slice: { nodes, live } } of read) {
    if (!nodes.length) { readAllocated = false; continue; }
    const kids = nodes.map(() => [] as number[]), holed = new Set<number>();
    nodes.forEach((n, i) => { if (n.parent !== null && n.kind === 'dir') kids[n.parent]!.push(i); });
    linked ||= root.totals?.multi_link_entries !== 0;
    const base = bare(root) + (root.display_path.truncated ? '…' : ''), paths: string[] = [], system = new Set<number>(), synced = new Set<number>();
    const mark = (i: number, on: Set<number>) => { for (let p: number | null = i; p !== null; p = nodes[p]!.parent) on.add(p); };
    const below = nodes.map(() => 0);
    for (let i = nodes.length - 1; i > 0; i--) if (nodes[i]!.kind === 'dir') below[nodes[i]!.parent!]! += 1 + below[i]!;
    unlisted ||= one && nodes.some((n) => n.kind === 'other' && n.parent === 0 && !!n.dirs);
    let gaps = 0, others = 0;
    nodes.forEach((n, i) => {
      paths[i] = n.parent === null ? base : `${paths[n.parent]}\\${n.name}`;
      if (n.kind !== 'dir' && n.parent !== null) return;
      if (programsLiveHere(paths[i])) mark(i, system);
      if (SYNCED.test(paths[i])) mark(i, synced);
      if (n.kind !== 'dir' || !(GAPS.includes(n.coverage) || n.files === null)) return;
      if (n.coverage === 'denied') gaps++; else others++;
      mark(i, holed);
    });
    const placed = root.scan.state === 'partial' && !!root.totals && gaps > 0 && !others && root.totals.failed === gaps && !root.totals.skipped;
    const piece = (i: number, deep: number): Piece => {
      const n = nodes[i]!;
      return {
        id: n.node_id, name: n.name, path: paths[i]!, bytes: size(n), files: n.files, unread: unread(n),
        atLeast: live || n.size_unknown_files > 0 || (n.coverage !== 'complete' && (!placed || holed.has(i))),
        about: n.allocated_bytes === null,
        stays: system.has(i),
        synced: synced.has(i),
        seen: n.dirs !== null && below[i]! >= n.dirs,
        kids: deep ? kids[i]!.map((k) => piece(k, deep - 1)).sort(large) : [],
      };
    };
    const anchor = nodes[0]!;
    readAllocated &&= !live && unread(anchor) === null && parseBytes(anchor.allocated_bytes) !== null && anchor.size_unknown_files === 0;
    all += size(anchor) ?? 0n;
    if (one) tops.push(...kids[0]!.map((k) => piece(k, 1)));
    else tops.push(piece(0, 1));
  }
  tops.sort(large);
  const loose = one ? all - tops.reduce((n, p) => n + (p.bytes ?? 0n), 0n) : 0n;
  return { pieces: tops, loose: loose > 0n ? loose : 0n, unlisted, read: all, linked, readAllocated };
}
const large = (a: Piece, b: Piece): number => {
  const x = a.bytes ?? -1n, y = b.bytes ?? -1n;
  return x === y ? a.name.localeCompare(b.name) : x > y ? -1 : 1;
};

export interface Kind {
  /** easy: such files open from any drive. ask: something may stop working. yours: only the owner knows. */
  move: 'easy' | 'ask' | 'yours';
  text: string;
}
const MEDIA: Record<string, string> = { image: 'pictures', video: 'video', audio: 'music and sound' };
const PROGRAMS = ['executable', 'system', 'code', 'model'], PAPERS = ['document', 'spreadsheet', 'presentation'];
const SYNCED = /\b(onedrive|dropbox|icloud ?drive|icloud|google drive|my drive|nextcloud)\b/i;
const MIXED: Kind = { move: 'yours', text: 'Different kinds of files.' };

export const IN_STEP = 'Another program may keep files in it in step with the internet: what you delete here can go there too. Make room in that program.';
/** What is known about moving a folder, from where it is and the kinds of file in it. Never that it is safe. */
export function kindOf({ synced, seen }: Pick<Piece, 'synced' | 'seen'>, b: Breakdown | undefined): Kind {
  if (synced) return { move: 'ask', text: IN_STEP };
  if (!b) return { move: 'yours', text: '' };
  const all = [...b.buckets, { key: 'other', ...b.other }, { key: 'unknown', ...b.unknown }].map((x) => ({ key: x.key, bytes: Number(x.bytes), files: x.files }));
  const share = (keys: string[], of: 'bytes' | 'files') => { const total = all.reduce((n, x) => n + x[of], 0); return total ? all.reduce((n, x) => n + (keys.includes(x.key) ? x[of] : 0), 0) / total : 0; };
  if (!all.some((x) => x.files)) return { move: 'yours', text: 'No files.' };
  if (share(PROGRAMS, 'bytes') >= 0.05 || share(PROGRAMS, 'files') >= 0.2) return { move: 'ask', text: 'Has program files in it. A program can stop working when its folder moves.' };
  if (share(Object.keys(MEDIA), 'bytes') >= 0.9) {
    const most = Object.keys(MEDIA).sort((a, z) => share([z], 'bytes') - share([a], 'bytes'))[0]!;
    if (!seen) return { move: 'yours', text: `Mostly ${MEDIA[most]}. Not every folder inside was looked through: see that no program needs one.` };
    return { move: 'easy', text: `Mostly ${MEDIA[most]}. They usually open from any drive.` };
  }
  if (share(PAPERS, 'bytes') >= 0.9) return { move: 'yours', text: 'Mostly documents.' };
  return MIXED;
}

/** Folders Windows and installed programs are looked for in: they do not move by hand. */
export const programsLiveHere = (path: string): boolean => /^[a-z]:\\(windows|windows\.old|program files|program files \(x86\)|programdata|\$recycle\.bin|system volume information|recovery)(\\|$)/i.test(path) || /\\appdata(\\|$)/i.test(path);

export interface Space { capacity_bytes: string | null; free_bytes: string | null }

/** At most 80% full once `moved` is gone, to the byte. */
export const roomy = (space: Space, moved: bigint): boolean =>
  usedAfter(space, moved) !== null && (parseBytes(space.free_bytes)! + moved) * 5n >= parseBytes(space.capacity_bytes)!;
/** Not to be moved by hand as a whole. */
export const locked = (p: Piece): boolean => p.bytes === null || p.stays || p.synced;

/** The large folders of pictures, video and sound, until the drive is at most 80% full. Nothing where the drive has room. */
export function suggest(pieces: Piece[], kinds: ReadonlyMap<NodeId, Kind>, space: Space | null): NodeId[] {
  const out: NodeId[] = [];
  let moved = 0n;
  for (const p of pieces) {
    if (!space || usedAfter(space, moved) === null || roomy(space, moved)) break;
    if (!p.bytes || p.atLeast || p.about || locked(p) || kinds.get(p.id)?.move !== 'easy' || usedAfter(space, moved + p.bytes) === null) continue;
    out.push(p.id);
    moved += p.bytes;
  }
  return out;
}

/** The chosen folders, without those that go along inside another chosen one. */
export function going(pieces: Piece[], chosen: ReadonlySet<NodeId>): Piece[] {
  return pieces.flatMap((p) => (chosen.has(p.id) ? [p] : p.kids.filter((k) => chosen.has(k.id)))).filter((p) => !locked(p));
}
export const total = (of: Piece[]): bigint => of.reduce((n, p) => n + (p.bytes ?? 0n), 0n);

/** How full the drive is once `moved` is gone from it, or null when its space is not known. */
export function usedAfter(space: Space, moved: bigint): number | null {
  const free = parseBytes(space.free_bytes), all = parseBytes(space.capacity_bytes);
  // Distinguish an impossible capacity observation or projection from an empty disk.
  // In particular, an overcount (e.g. linked names or a stale size) is not 100% free.
  if (free === null || all === null || all === 0n || free > all || moved < 0n || moved > all - free) return null;
  return usedFraction({ capacity_bytes: space.capacity_bytes, free_bytes: (free + moved).toString() });
}

/** Parts of measured disk capacity only, never sums of logical or potentially linked entries. */
export function driveParts(space: Space, filling: Filling, selected: Piece[]): { all: bigint; free: bigint; moved: bigint; stays: bigint; other: bigint } | null {
  if (!filling.readAllocated || filling.linked || selected.some((p) => p.about || p.atLeast)) return null;
  const moved = total(selected);
  if (usedAfter(space, moved) === null) return null;
  const all = parseBytes(space.capacity_bytes)!, free = parseBytes(space.free_bytes)!;
  const stays = filling.read - moved, other = all - free - filling.read;
  if (stays < 0n || other < 0n) return null;
  return { all, free, moved, stays, other };
}

/** What to say before a size that is not exact. */
export const approx = (of: Pick<Piece, 'about' | 'atLeast'>[]): string => (of.some((p) => p.atLeast) ? 'at least ' : of.some((p) => p.about) ? 'about ' : '');

/** The plan as text, to keep or to work through. */
export function planText(drive: string, space: Space | null, list: Piece[], linked = false): string {
  const moved = total(list), now = space && usedAfter(space, 0n), then = space && usedAfter(space, moved);
  return [
    `Make room on ${escapedName(drive)}`,
    ...list.map((p) => `- ${escapedName(p.path)}: ${approx([p])}${formatBytes(p.bytes!.toString())}`),
    `Together ${approx(list)}${formatBytes(moved.toString())}.${now === null || then === null ? ' How full the drive would be afterwards is not known.' : ` If all that space came free, ${escapedName(drive)} would go from ${percentFull(now)} to ${percentFull(then)} full.`}`,
    ...(linked ? [TWO_NAMES] : []),
    ...(list.some((p) => p.about || p.atLeast) ? [SIZE_LIMIT] : []),
    ...STEPS(escapedName(drive)).map((s, i) => `${i + 1}. ${s}`),
  ].join('\r\n');
}
export const SIZE_LIMIT = 'These sizes are not all measured on disk or read to the end. The selected total is not a measure of the room that will come free.';
export const TWO_NAMES = 'A file can go by two names and take its room only once, so less may come free.';
export const STEPS = (drive: string): string[] => [
  'In Windows, copy these folders to another drive with enough room. Copy, do not move.',
  'Compare: right-click each folder and its copy, then Properties. The number of files and the size must be the same. Open a few files of the copy too.',
  'If a photo, music or film program uses these files, show it the new place.',
  'Keep one more copy of what you cannot lose. After the next step the other drive holds the only one.',
  `Then delete the folders on ${drive}. The room is free once the Recycle Bin is emptied. Emptying deletes everything in it for good, so look into it first.`,
];
