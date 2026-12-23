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
  /** Something inside was not read, so it may be larger. */
  atLeast: boolean;
  /** Windows or installed programs are looked for here: it does not move by hand. */
  stays: boolean;
  kids: Piece[];
}
export interface Filling {
  /** The largest first; what could not be read stands last. */
  pieces: Piece[];
  /** Files beside these folders. */
  loose: bigint;
  /** All that was read. */
  read: bigint;
  /** Some files have a second name, so a folder can take less room than its files add up to. */
  linked: boolean;
}

const GAPS: CoverageState[] = ['denied', 'excluded', 'unscanned'];
const size = (n: SliceNode) => (n.files === null || n.coverage === 'denied' ? null : parseBytes(n.allocated_bytes) ?? parseBytes(n.logical_bytes));

/**
 * The granted folders of one drive, cut into what could move: the folders inside a single granted one, or the granted ones themselves.
 * The engine calls every folder partial as soon as one was refused. Where each refusal is in view, only the folders around it are.
 */
export function filling(read: { root: Root; slice: TreeSlice }[]): Filling {
  const tops: Piece[] = [], one = read.length === 1;
  let all = 0n, linked = false;
  for (const { root, slice: { nodes } } of read) {
    if (!nodes.length) continue;
    const kids = nodes.map(() => [] as number[]), holed = new Set<number>();
    nodes.forEach((n, i) => { if (n.parent !== null && n.kind === 'dir') kids[n.parent]!.push(i); });
    linked ||= !!root.totals?.multi_link_entries;
    let gaps = 0;
    const stays = programsLiveHere(root.display_path.text);
    nodes.forEach((n, i) => {
      if (n.kind !== 'dir' || !(GAPS.includes(n.coverage) || n.files === null)) return;
      gaps++;
      for (let p: number | null = i; p !== null; p = nodes[p]!.parent) holed.add(p);
    });
    const placed = root.scan.state === 'partial' && !!root.totals && gaps > 0 && root.totals.failed + root.totals.skipped === gaps;
    const base = root.display_path.text.replace(/\\+$/, '');
    const piece = (i: number, deep: number, path: string): Piece => {
      const n = nodes[i]!;
      return {
        id: n.node_id, name: n.name, path, bytes: size(n), files: n.files,
        atLeast: n.size_unknown_files > 0 || (n.coverage !== 'complete' && (!placed || holed.has(i))),
        stays,
        kids: deep ? kids[i]!.map((k) => piece(k, deep - 1, `${path}\\${nodes[k]!.name}`)).sort(large) : [],
      };
    };
    all += size(nodes[0]!) ?? 0n;
    if (one) tops.push(...kids[0]!.map((k) => piece(k, 1, `${base}\\${nodes[k]!.name}`)));
    else tops.push(piece(0, 1, base));
  }
  tops.sort(large);
  const loose = one ? all - tops.reduce((n, p) => n + (p.bytes ?? 0n), 0n) : 0n;
  return { pieces: tops, loose: loose > 0n ? loose : 0n, read: all, linked };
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

/** What is known about moving a folder, from its name and the kinds of file in it. Never that it is safe. */
export function kindOf(name: string, b: Breakdown | undefined): Kind {
  if (SYNCED.test(name)) return { move: 'ask', text: 'Another program may keep this in step with the internet. Move it in that program.' };
  if (!b) return { move: 'yours', text: '' };
  const all = [...b.buckets, { key: 'other', ...b.other }, { key: 'unknown', ...b.unknown }].map((x) => ({ key: x.key, bytes: Number(x.bytes), files: x.files }));
  const share = (keys: string[], of: 'bytes' | 'files') => { const total = all.reduce((n, x) => n + x[of], 0); return total ? all.reduce((n, x) => n + (keys.includes(x.key) ? x[of] : 0), 0) / total : 0; };
  if (!all.some((x) => x.files)) return { move: 'yours', text: 'No files.' };
  if (share(PROGRAMS, 'bytes') >= 0.05 || share(PROGRAMS, 'files') >= 0.2) return { move: 'ask', text: 'Has program files in it. A program can stop working when its folder moves.' };
  if (share(Object.keys(MEDIA), 'bytes') >= 0.9) {
    const most = Object.keys(MEDIA).sort((a, z) => share([z], 'bytes') - share([a], 'bytes'))[0]!;
    return { move: 'easy', text: `Mostly ${MEDIA[most]}. They open just as well from another drive.` };
  }
  if (share(PAPERS, 'bytes') >= 0.9) return { move: 'yours', text: 'Mostly documents.' };
  return MIXED;
}

/** Folders Windows and installed programs are looked for in: they do not move by hand. */
export const programsLiveHere = (path: string): boolean => /^[a-z]:\\(windows|program files|program files \(x86\)|programdata)(\\|$)/i.test(path) || /\\appdata(\\|$)/i.test(path);

export const ROOMY = 0.8; // said in words on the page
export interface Space { capacity_bytes: string | null; free_bytes: string | null }

/** The large folders of pictures, video and sound, until the drive is at most 80% full. Nothing where the drive has room. */
export function suggest(pieces: Piece[], kinds: ReadonlyMap<NodeId, Kind>, space: Space | null): NodeId[] {
  const out: NodeId[] = [];
  let moved = 0n;
  for (const p of pieces) {
    const used = space && usedAfter(space, moved);
    if (used === null || used <= ROOMY) break;
    if (!p.bytes || p.atLeast || p.stays || kinds.get(p.id)?.move !== 'easy') continue;
    out.push(p.id);
    moved += p.bytes;
  }
  return out;
}

/** The chosen folders, without those that go along inside another chosen one. */
export function going(pieces: Piece[], chosen: ReadonlySet<NodeId>): Piece[] {
  return pieces.flatMap((p) => (chosen.has(p.id) ? [p] : p.kids.filter((k) => chosen.has(k.id)))).filter((p) => p.bytes !== null && !p.stays);
}
export const total = (of: Piece[]): bigint => of.reduce((n, p) => n + (p.bytes ?? 0n), 0n);

/** How full the drive is once `moved` is gone from it, or null when its space is not known. */
export function usedAfter(space: Space, moved: bigint): number | null {
  const free = parseBytes(space.free_bytes), all = parseBytes(space.capacity_bytes);
  if (free === null || all === null) return null;
  const then = free + moved;
  return usedFraction({ capacity_bytes: space.capacity_bytes, free_bytes: (then > all ? all : then).toString() });
}

/** The plan as text, to keep or to work through. */
export function planText(drive: string, space: Space | null, list: Piece[]): string {
  const moved = total(list), now = space && usedAfter(space, 0n), then = space && usedAfter(space, moved);
  return [
    `Make room on ${escapedName(drive)}`,
    ...list.map((p) => `- ${escapedName(p.path)}: ${p.atLeast ? 'at least ' : ''}${formatBytes(p.bytes!.toString())}`),
    `Together ${formatBytes(moved.toString())}.${now === null || then === null ? '' : ` ${escapedName(drive)} goes from ${percentFull(now)} to ${percentFull(then)} full.`}`,
    ...STEPS(escapedName(drive)).map((s, i) => `${i + 1}. ${s}`),
  ].join('\r\n');
}
export const STEPS = (drive: string): string[] => [
  'In Windows, copy these folders to another drive with enough room.',
  'Open a few files there to see that the copy works.',
  `Then delete the folders on ${drive} and empty the Recycle Bin. Only then is the room free.`,
];
