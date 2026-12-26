import { describe, expect, it } from 'vitest';
import type { Breakdown, CoverageState, ExtFamily, Root, SliceNode, TreeSlice } from '../../src/lib/contracts.gen';
import { approx, driveParts, filling, going, kindOf, planText, programsLiveHere, roomy, suggest, total, usedAfter, type Kind, type Piece } from '../../src/views/room/model';

const GiB = 2 ** 30;
type Row = [name: string, parent: number | null, gib: number | null, coverage?: CoverageState];
const slice = (...rows: Row[]) => ({
  nodes: rows.map(([name, parent, gib, coverage = 'complete'], i) => ({
    node_id: `nd_${name}`, parent, kind: i ? 'dir' : 'root', name, depth: 0, files: gib === null ? null : 10, coverage, size_unknown_files: 0, dirs: rows.filter((r) => { for (let p = r[1]; p !== null; p = rows[p]![1]) if (p === i) return true; return false; }).length,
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
    const f = filling([{ root: root(), slice: slice(['A', null, 1], ['In A', 0, 1]) }, { root: root(0, { display_path: { text: 'C:\\B', truncated: false } }), slice: slice(['B', null, 2]) }]);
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
  it('of a whole drive, Windows, programs, the bin and a folder that holds program data stay', () => {
    const { pieces } = filling([{ root: root(0, { display_path: { text: 'C:\\', truncated: false } }), slice: slice(['C', null, 20], ['Windows', 0, 9], ['Users', 0, 5], ['Sam', 2, 5], ['AppData', 3, 1], ['$Recycle.Bin', 0, 3], ['Trips', 0, 2]) }]);
    expect(pieces.filter((p) => !p.stays).map((p) => p.path)).toEqual(['C:\\Trips']);
  });
  it('a folder granted inside another one is counted once', () => {
    const at = (text: string) => root(0, { display_path: { text, truncated: false } });
    const outer = { root: at('D:\\Media'), slice: slice(['Media', null, 10], ['Trips', 0, 4]) }, inner = { root: at('D:\\media\\Trips'), slice: slice(['Trips', null, 4], ['Rome', 0, 4]) };
    for (const both of [[outer, inner], [inner, outer]]) { const f = filling(both); expect([names(f.pieces), f.read]).toEqual([['Trips'], BigInt(10 * GiB)]); }
    // the outer reading left it out: then it stands for itself
    const f = filling([{ ...outer, slice: slice(['Media', null, 6, 'partial'], ['Trips', 0, 0, 'excluded']) }, inner]);
    expect([names(f.pieces), f.read]).toEqual([['Media', 'Trips'], BigInt(10 * GiB)]);
    expect(filling([outer, { ...inner, root: at('D:\\Media 2') }]).read).toBe(BigInt(14 * GiB));
    expect(filling([outer, { ...outer, root: at('D:\\Media\\') }]).read).toBe(BigInt(10 * GiB));
  });
  it('does not walk another unrelated root to find out whether it contains this one', () => {
    const counts = [0, 0, 0, 0];
    const answers = ['Labs', 'Labs2', 'Other', 'Another'].map((name, i) => {
      const rows = slice([name, null, 2], ['Inside', 0, 1]);
      const counted: TreeSlice = { ...rows, get nodes() { counts[i]!++; return rows.nodes; } };
      return { root: root(0, { display_path: { text: 'D:\\' + name, truncated: false } }), slice: counted };
    });
    expect(filling(answers).read).toBe(BigInt(8 * GiB));
    expect(counts).toEqual([1, 1, 1, 1]); // only the four final display walks
  });
  it('keeps each separate grant under an unread ancestor, but not its prefix neighbour', () => {
    const at = (text: string, rows: TreeSlice, truncated = false) => ({ root: root(0, { display_path: { text, truncated } }), slice: rows });
    const outer = at('D:\\Work', slice(['Work', null, 4], ['Hole', 0, null, 'denied']));
    const first = at('d:\\WORK\\Hole\\A', slice(['A', null, 2]));
    const second = at('D:\\Work\\Hole\\B', slice(['B', null, 3]));
    const other = at('D:\\Work\\Hole2', slice(['Hole2', null, 1]));
    const truncated = at('D:\\More', slice(['More', null, 1]), true);
    const beyond = at('D:\\More\\X', slice(['X', null, 1]));
    for (const answers of [[outer, first, second, other, truncated, beyond], [second, truncated, other, beyond, first, outer]]) {
      const result = filling(answers);
      expect(names(result.pieces)).toEqual(['Work', 'B', 'A', 'More', 'X']);
      expect(result.read).toBe(BigInt(11 * GiB));
    }
  });
  it('indexes the outer reading once, and never reuses its gaps after a refresh', () => {
    let reads = 0;
    let outer = slice(['Work', null, 3], ['Hole', 0, null, 'denied']);
    const at = (text: string) => root(0, { display_path: { text, truncated: false } });
    const answers = [
      { root: at('D:\\Work'), slice: { ...outer, get nodes() { reads++; return outer.nodes; } } },
      ...['one', 'two', 'three'].map((n) => ({ root: at('D:\\Work\\Hole\\' + n), slice: slice([n, null, 1]) })),
    ];
    expect(filling(answers).read).toBe(BigInt(6 * GiB));
    expect(reads).toBe(2); // one gap index + one display walk
    outer = slice(['Work', null, 10], ['Hole', 0, 3]);
    expect(filling(answers).read).toBe(BigInt(10 * GiB)); // nested grants are covered this time
    expect(reads).toBe(4);
  });
  it('says why a folder has no size, and never calls a size exact that is not', () => {
    const rows = slice(['My stuff', null, 9, 'partial'], ['Rule', 0, 0, 'excluded'], ['Later', 0, null, 'unscanned'], ['Shut', 0, null, 'denied'], ['Film', 0, 5]);
    const by = (s: TreeSlice) => Object.fromEntries(filling([{ root: root(1), slice: s }]).pieces.map((p) => [p.name, p]));
    expect(Object.values(by(rows)).map((p) => [p.name, p.unread, p.bytes === null])).toEqual([['Film', null, false], ['Later', 'later', true], ['Rule', 'rule', true], ['Shut', 'denied', true]]);
    expect(approx([by({ ...rows, live: true }).Film!])).toBe('at least ');
    rows.nodes[4]!.allocated_bytes = null;
    const film = by(rows).Film!;
    expect([approx([film]), film.bytes]).toEqual(['about ', BigInt(5 * GiB)]);
    expect(planText('C:', null, [film])).toMatch(/Film: about 5\.00 GiB\r\nTogether about 5\.00 GiB\./);
    expect(suggest([{ ...film, atLeast: false }], new Map([[film.id, { move: 'easy', text: '' }]]), { capacity_bytes: '10', free_bytes: '0' })).toEqual([]);
  });
  it('does not draw a physical-capacity breakdown from logical, unknown-allocation or linked-entry totals', () => {
    const rows = slice(['My stuff', null, 10], ['Film', 0, 5]);
    const space = { capacity_bytes: String(20 * GiB), free_bytes: String(5 * GiB) };
    const measured = filling([{ root: root(), slice: rows }]);
    expect(driveParts(space, measured, measured.pieces)).toMatchObject({ moved: BigInt(5 * GiB), stays: BigInt(5 * GiB), other: BigInt(5 * GiB) });
    const linked = filling([{ root: root(0, { totals: { multi_link_entries: null } }), slice: rows }]);
    expect(driveParts(space, linked, linked.pieces)).toBeNull();
    const partial = filling([{ root: root(), slice: { ...rows, nodes: [{ ...rows.nodes[0]!, size_unknown_files: 1 }, rows.nodes[1]!] } }]);
    expect(driveParts(space, partial, partial.pieces)).toBeNull();
    rows.nodes[0]!.allocated_bytes = null;
    const logical = filling([{ root: root(), slice: rows }]);
    expect(logical.read).toBe(BigInt(10 * GiB)); // the listed sizes still have use
    expect(driveParts(space, logical, logical.pieces)).toBeNull();
  });
  it('a folder that was not read has no size, never zero, and cannot be chosen', () => {
    const { pieces } = filling([{ root: root(1), slice: slice(['My stuff', null, 1, 'partial'], ['Shut', 0, null, 'denied']) }]);
    expect(pieces[0]!.bytes).toBeNull();
    expect(going(pieces, new Set(['nd_Shut']))).toEqual([]);
  });
});

describe('what is known about moving a folder', () => {
  const own = { synced: false, seen: true };
  it('goes by the kinds of file, and warns of programs by size or by number', () => {
    expect(kindOf(own, mix(['image', 95, 9], ['document', 5, 1]))).toMatchObject({ move: 'easy', text: expect.stringMatching(/^Mostly pictures/) });
    expect(kindOf(own, mix(['image', 40, 9], ['video', 60, 1]))).toMatchObject({ move: 'easy', text: expect.stringMatching(/^Mostly video/) });
    expect(kindOf(own, mix(['image', 94, 9], ['executable', 6, 1])).move).toBe('ask');
    expect(kindOf(own, mix(['image', 99, 5], ['code', 1, 95])).move).toBe('ask');
    expect(kindOf(own, mix(['document', 10, 5]))).toEqual({ move: 'yours', text: 'Mostly documents.' });
    expect(kindOf(own, mix(['document', 5, 5], ['archive', 5, 5])).move).toBe('yours');
    expect(kindOf(own, mix())).toEqual({ move: 'yours', text: 'No files.' });
    expect(kindOf(own, undefined)).toEqual({ move: 'yours', text: '' });
  });
  it('a folder another program keeps in step is for that program: itself, all in it, and what holds it', () => {
    const at = (text: string, ...rows: Row[]) => filling([{ root: root(0, { display_path: { text, truncated: false } }), slice: slice(...rows) }]).pieces;
    const kinds = (of: Piece[]) => of.map((p) => kindOf(p, mix(['image', 9, 9])).move);
    for (const n of ['OneDrive', 'OneDrive - Work', 'Dropbox', 'iCloud Drive']) expect(kinds(at('C:\\Me', ['Me', null, 2], [n, 0, 2])), n).toEqual(['ask']);
    expect(kinds(at('C:\\Me\\OneDrive\\Pictures', ['Pictures', null, 3], ['2019', 0, 2], ['2020', 0, 1]))).toEqual(['ask', 'ask']);
    expect(kinds(at('C:\\', ['C', null, 3], ['Me', 0, 2], ['OneDrive', 1, 1], ['Trips', 0, 1]))).toEqual(['ask', 'easy']);
    expect(kinds(at('C:\\Me', ['Me', null, 2], ['Dropboxing day', 0, 2]))).toEqual(['easy']);
  });
  it('is not easy while a folder inside is out of view', () => {
    const rows = slice(['My stuff', null, 9], ['Film', 0, 5], ['Old', 1, 5]), film = () => filling([{ root: root(), slice: rows }]).pieces[0]!;
    expect(kindOf(film(), mix(['video', 9, 9])).move).toBe('easy');
    rows.nodes[1]!.dirs = 7;
    expect(kindOf(film(), mix(['video', 9, 9])).move).toBe('yours');
  });
  it('knows where Windows and programs live', () => {
    for (const p of ['C:\\Windows', 'c:\\program files (x86)\\Game', 'C:\\ProgramData', 'C:\\Users\\Sam\\AppData\\Local']) expect(programsLiveHere(p), p).toBe(true);
    for (const p of ['C:\\Windows photos', 'D:\\Games', 'C:\\Users\\Sam\\Pictures']) expect(programsLiveHere(p), p).toBe(false);
  });
});

describe('the plan', () => {
  const piece = (name: string, gib: number | null, over: Partial<Piece> = {}): Piece => ({ id: `nd_${name}`, name, path: `C:\\My\\${name}`, bytes: gib === null ? null : BigInt(gib * GiB), files: 1, atLeast: false, about: false, unread: null, synced: false, seen: true, stays: false, kids: [], ...over });
  const easy: Kind = { move: 'easy', text: '' }, space = { capacity_bytes: String(100 * GiB), free_bytes: String(5 * GiB) };
  const all = [piece('Film', 12), piece('Game', 11), piece('Trip', 9), piece('Songs', 8), piece('Shut', null)];
  const kinds = new Map([['nd_Film', easy], ['nd_Game', { move: 'ask', text: '' } as Kind], ['nd_Trip', easy], ['nd_Songs', easy], ['nd_Shut', easy]]);

  it('proposes the large easy folders until the drive is at most 80% full, and no more', () => {
    expect(suggest(all, kinds, space)).toEqual(['nd_Film', 'nd_Trip']);
    expect(suggest(all, kinds, { ...space, free_bytes: String(20 * GiB) })).toEqual([]);
    expect(suggest(all, kinds, null)).toEqual([]);
    expect(suggest([piece('Film', 12, { atLeast: true })], kinds, space)).toEqual([]);
  });
  it('a folder kept in step gets no steps to delete it, ticked or not', () => {
    const sync = piece('OneDrive', 12, { synced: true });
    expect(going([sync], new Set([sync.id]))).toEqual([]);
    expect(suggest([sync], new Map([[sync.id, easy]]), space)).toEqual([]);
  });
  it('goes on until 80% to the byte', () => {
    const tight = { capacity_bytes: '1000000', free_bytes: '199991' };
    expect(suggest([{ ...piece('Film', 1), bytes: 9n }], kinds, tight)).toEqual(['nd_Film']);
    expect(suggest([{ ...piece('Film', 1), bytes: 9n }], kinds, { ...tight, free_bytes: '200000' })).toEqual([]);
  });
  it('counts a folder inside a chosen one once', () => {
    const inside = piece('Wedding', 3), film = piece('Film', 12, { kids: [inside] });
    expect(total(going([film], new Set([film.id, inside.id])))).toBe(BigInt(12 * GiB));
    expect(names(going([film], new Set([inside.id])))).toEqual(['Wedding']);
  });
  it('says how full the drive is afterwards, or that it is not known', () => {
    expect(usedAfter(space, BigInt(15 * GiB))).toBe(0.8);
    expect(usedAfter(space, BigInt(500 * GiB))).toBeNull(); // cannot free more than is used
    expect(usedAfter(space, BigInt(95 * GiB))).toBe(0); // when all used bytes really could be freed
    expect(usedAfter({ ...space, free_bytes: null }, 1n)).toBeNull();
  });
  it('never reads a contradictory capacity/free pair as an empty drive or a met target', () => {
    const contradictory = { capacity_bytes: '1000', free_bytes: '1001' };
    expect(usedAfter(contradictory, 0n)).toBeNull();
    expect(usedAfter(contradictory, 20n)).toBeNull();
    expect(roomy(contradictory, 0n)).toBe(false);
    expect(roomy({ capacity_bytes: null, free_bytes: '1000' }, 0n)).toBe(false);
    expect(planText('C:', contradictory, [all[0]!])).not.toContain('0% full');
  });
  it('skips auto-proposals bigger than the entire occupied space, but keeps eligible smaller folders', () => {
    const crowded = { capacity_bytes: String(20 * GiB), free_bytes: String(GiB) };
    const huge = piece('Film', 21), small = piece('Trip', 5);
    expect(suggest([huge, small], kinds, crowded)).toEqual([small.id]);
    expect(roomy(space, BigInt(500 * GiB))).toBe(false);
  });
  it('phrases the prediction in a copied plan as conditional on space becoming free', () => {
    const text = planText('C:', space, [piece('Film', 12, { about: true })], true);
    expect(text).toContain('If all that space came free');
    expect(text).not.toContain('C: goes from');
    expect(planText('C:', space, [piece('Film', 100)])).toContain('How full the drive would be afterwards is not known.');
  });
  it('as text names every folder by its path and says when the room is free', () => {
    const text = planText('C:', space, [all[0]!, all[2]!]);
    expect(text).toContain('- C:\\My\\Film: 12.0 GiB');
    expect(text).toContain('- C:\\My\\Trip: 9.00 GiB');
    expect(text).toContain('Together 21.0 GiB. If all that space came free, C: would go from 95% to 74% full.');
    // the check, and a word about the last copy, come before anything is deleted; and the bin holds more than these folders
    expect(text).toMatch(/2\. Compare[\s\S]*4\. Keep one more copy[\s\S]*5\. Then delete the folders on C:[\s\S]*look into it first/);
    expect(text.match(/delete/g)).toHaveLength(2);
    expect(text).not.toContain('two names');
    expect(planText('C:', space, [all[0]!], true)).toContain('A file can go by two names');
    expect(planText('C:', { capacity_bytes: null, free_bytes: null }, [all[0]!])).not.toContain('goes from');
  });
});
