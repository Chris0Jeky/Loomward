import type { GoneReport, NodeId } from '../../lib/contracts.gen';
import type { Pieces, Tile } from './model';

// Invented folders for the first screen, before any folder was chosen. The page says so beside them.
const MB = 1_000_000;
/** Name, files, MB, how many files are only there, where the equal ones are. */
const FOLDERS: [string, number, number, number, string | null][] = [
  ['Old laptop', 3_482, 9_800, 214, 'Documents'],
  ['Photos 2019', 1_240, 5_200, 12, 'Photos 2019 (copy)'],
  ['Photos 2019 (copy)', 1_228, 5_150, 0, 'Photos 2019'],
  ['Music', 840, 4_100, 840, null],
  ['Downloads', 406, 2_600, 96, 'Old laptop'],
  ['Documents', 1_902, 1_300, 640, 'Old laptop'],
];
const tiles = FOLDERS.map(([name, files, mb]): Tile => ({ id: `example:${name}`, name, within: '', files, bytes: String(mb * MB) }));

export const EXAMPLE: Pieces = {
  whole: [{ id: 'example', name: 'Example', within: '', files: null, bytes: null }],
  tiles, small: [], more: 0, loose: 0, tileOf: new Map(tiles.map((t) => [t.id, t.id])),
};
export const EXAMPLE_FIRST = tiles[0]!.id;
/** The folder whose every file has an equal copy: the one that could go. */
export const EXAMPLE_COPY = tiles[2]!.id;

export function exampleAnswer(id: NodeId): GoneReport {
  const [, files, mb, lost, twin] = FOLDERS[tiles.findIndex((t) => t.id === id)]!;
  const tally = (n: number) => ({ files: n, bytes: String(Math.round((mb * MB * n) / files)) });
  const none = tally(0);
  return {
    verdict: lost ? 'some_lost' : 'nothing_lost', reasons: [], lost: [], lost_folders: 0, kept_folders: twin ? 1 : 0, looked_at: new Date(0).toISOString(),
    folders: [{ node_id: id, only_here: tally(lost), elsewhere: tally(files - lost), other_name: none, again: none, not_known: none, empty_files: 0, links: 0, folders: 1, not_listed: 0, changed_folders: 0 }],
    kept: twin ? [{ node_id: `example:${twin}`, path: { text: twin, truncated: false }, ...tally(files - lost) }] : [],
  };
}
