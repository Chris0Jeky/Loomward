import { describe, expect, it } from 'vitest';
import type { Breakdown, CoverageState, ExtFamily, Root, SliceNode, TreeSlice } from '../../src/lib/contracts.gen';
import { filling, going, kindOf, planText, programsLiveHere, suggest, total, usedAfter, type Kind, type Piece } from '../../src/views/room/model';

const GiB = 2 ** 30;
type Row = [name: string, parent: number | null, gib: number | null, coverage?: CoverageState];
const slice = (...rows: Row[]) => ({
  nodes: rows.map(([name, parent, gib, coverage = 'complete'], i) => ({
    node_id: `nd_${name}`, parent, kind: i ? 'dir' : 'root', name, depth: 0, files: gib === null ? null : 10, coverage, size_unknown_files: 0,
    allocated_bytes: gib === null ? null : String(gib * GiB), logical_bytes: gib === null ? null : String(gib * GiB),
  }) as unknown as SliceNode),
}) as TreeSlice;
const root = (failed = 0, over: object = {}) => ({ root_id: 'rt_1', display_path: { text: 'C:\\Users\\Sam\\My stuff', truncated: false }, scan: { state: failed ? 'partial' : 'complete' }, totals: { failed, skipped: 0, multi_link_entries: 0 }, ...over }) as unknown as Root;
const names = (p: Piece[]) => p.map((x) => x.name);
const mix = (...rows: [ExtFamily, number, number][]) => ({ buckets: rows.map(([key, bytes, files]) => ({ key, label: key, bytes: String(bytes), files })), other: { bytes: '0', files: 0 }, unknown: { bytes: '0', files: 0 } }) as unknown as Breakdown;

describe('what fills the drive', () => {
  it('lists the folders of a single granted one, the largest first, and what lies beside them', () => {
    const f = filling([{ root: root(), slice: slice(['My stuff', null, 10], ['Small', 0, 1], ['Large', 0, 6], ['In large', 2, 5]) }]);
    expect(names(f.pieces)).toEqual(['Large', 'Small']);
    expect(names(f.pieces[0]!.kids)).toEqual(['In large']);
    expect(f.pieces[0]!.kids[0]!.path).toBe('C:\\Users\\Sam\\My stuff\\Large\\In large');
    expect([f.read, f.loose]).toEqual([BigInt(10 * GiB), BigInt(3 * GiB)]);
  });
  it('lists several granted folders themselves', () => {
    const f = filling([{ root: root(), slice: slice(['A', null, 1], ['In A', 0, 1]) }, { root: root(), slice: slice(['B', null, 2]) }]);
    expect([names(f.pieces), f.loose, f.read]).toEqual([['B', 'A'], 0n, BigInt(3 * GiB)]);
  });
  it('a refused folder makes only the folders around it "at least", when every refusal is in view', () => {
    const rows: Row[] = [['My stuff', null, 9, 'partial'], ['Photos', 0, 5, 'partial'], ['Work', 0, 4, 'partial'], ['Shut', 2, null, 'denied']];
    const at = (r: Root) => Object.fromEntries(filling([{ root: r, slice: slice(...rows) }]).pieces.map((p) => [p.name, p.atLeast]));
    expect(at(root(1))).toEqual({ Photos: false, Work: true });
    expect(at(root(2))).toEqual({ Photos: true, Work: true }); // one refusal is not in view: it can be anywhere
    expect(at(root(1, { scan: { state: 'cancelled' } }))).toEqual({ Photos: true, Work: true });
  });
  it('what Windows and programs need stays, beside other folders too', () => {
    const { pieces } = filling([{ root: root(0, { display_path: { text: 'C:\\Program Files\\Game', truncated: false } }), slice: slice(['Game', null, 9]) }, { root: root(), slice: slice(['My stuff', null, 1]) }]);
    expect(names(going(pieces, new Set(['nd_Game', 'nd_My stuff'])))).toEqual(['My stuff']);
    expect(suggest(pieces, new Map([['nd_Game', { move: 'easy', text: '' }]]), { capacity_bytes: String(10 * GiB), free_bytes: '0' })).toEqual([]);
  });
  it('a folder that was not read has no size, never zero, and cannot be chosen', () => {
    const { pieces } = filling([{ root: root(1), slice: slice(['My stuff', null, 1, 'partial'], ['Shut', 0, null, 'denied']) }]);
    expect(pieces[0]!.bytes).toBeNull();
    expect(going(pieces, new Set(['nd_Shut']))).toEqual([]);
  });
});

describe('what is known about moving a folder', () => {
  it('goes by the kinds of file, and warns of programs by size or by number', () => {
    expect(kindOf('Trip', mix(['image', 95, 9], ['document', 5, 1]))).toMatchObject({ move: 'easy', text: expect.stringMatching(/^Mostly pictures/) });
    expect(kindOf('Trip', mix(['image', 40, 9], ['video', 60, 1]))).toMatchObject({ move: 'easy', text: expect.stringMatching(/^Mostly video/) });
    expect(kindOf('Trip', mix(['image', 94, 9], ['executable', 6, 1])).move).toBe('ask');
    expect(kindOf('Site', mix(['image', 99, 5], ['code', 1, 95])).move).toBe('ask');
    expect(kindOf('Letters', mix(['document', 10, 5]))).toEqual({ move: 'yours', text: 'Mostly documents.' });
    expect(kindOf('All sorts', mix(['document', 5, 5], ['archive', 5, 5])).move).toBe('yours');
    expect(kindOf('Nothing', mix())).toEqual({ move: 'yours', text: 'No files.' });
    expect(kindOf('Not told', undefined)).toEqual({ move: 'yours', text: '' });
  });
  it('a folder another program keeps in step is for that program', () => {
    for (const n of ['OneDrive', 'OneDrive - Work', 'Dropbox', 'iCloud Drive']) expect(kindOf(n, mix(['image', 9, 9])).move, n).toBe('ask');
    expect(kindOf('Dropboxing day', mix(['image', 9, 9])).move).toBe('easy');
  });
  it('knows where Windows and programs live', () => {
    for (const p of ['C:\\Windows', 'c:\\program files (x86)\\Game', 'C:\\ProgramData', 'C:\\Users\\Sam\\AppData\\Local']) expect(programsLiveHere(p), p).toBe(true);
    for (const p of ['C:\\Windows photos', 'D:\\Games', 'C:\\Users\\Sam\\Pictures']) expect(programsLiveHere(p), p).toBe(false);
  });
});

describe('the plan', () => {
  const piece = (name: string, gib: number | null, over: Partial<Piece> = {}): Piece => ({ id: `nd_${name}`, name, path: `C:\\My\\${name}`, bytes: gib === null ? null : BigInt(gib * GiB), files: 1, atLeast: false, stays: false, kids: [], ...over });
  const easy: Kind = { move: 'easy', text: '' }, space = { capacity_bytes: String(100 * GiB), free_bytes: String(5 * GiB) };
  const all = [piece('Film', 12), piece('Game', 11), piece('Trip', 9), piece('Songs', 8), piece('Shut', null)];
  const kinds = new Map([['nd_Film', easy], ['nd_Game', { move: 'ask', text: '' } as Kind], ['nd_Trip', easy], ['nd_Songs', easy], ['nd_Shut', easy]]);

  it('proposes the large easy folders until the drive is at most 80% full, and no more', () => {
    expect(suggest(all, kinds, space)).toEqual(['nd_Film', 'nd_Trip']);
    expect(suggest(all, kinds, { ...space, free_bytes: String(20 * GiB) })).toEqual([]);
    expect(suggest(all, kinds, null)).toEqual([]);
    expect(suggest([piece('Film', 12, { atLeast: true })], kinds, space)).toEqual([]);
  });
  it('counts a folder inside a chosen one once', () => {
    const inside = piece('Wedding', 3), film = piece('Film', 12, { kids: [inside] });
    expect(total(going([film], new Set([film.id, inside.id])))).toBe(BigInt(12 * GiB));
    expect(names(going([film], new Set([inside.id])))).toEqual(['Wedding']);
  });
  it('says how full the drive is afterwards, or that it is not known', () => {
    expect(usedAfter(space, BigInt(15 * GiB))).toBe(0.8);
    expect(usedAfter(space, BigInt(500 * GiB))).toBe(0);
    expect(usedAfter({ ...space, free_bytes: null }, 1n)).toBeNull();
  });
  it('as text names every folder by its path and says when the room is free', () => {
    const text = planText('C:', space, [all[0]!, all[2]!]);
    expect(text).toContain('- C:\\My\\Film: 12.0 GiB');
    expect(text).toContain('- C:\\My\\Trip: 9.00 GiB');
    expect(text).toContain('Together 21.0 GiB. C: goes from 95% to 74% full.');
    expect(text).toMatch(/3\. Then delete the folders on C: and empty the Recycle Bin\./);
    expect(planText('C:', { capacity_bytes: null, free_bytes: null }, [all[0]!])).not.toContain('goes from');
  });
});
