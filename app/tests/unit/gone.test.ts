import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CompareStatus, GoneFolder, GoneReport, Job, Root, SliceNode, TreeSlice, Volume } from '../../src/lib/contracts.gen';
import { Compare } from '../../src/lib/stores/compare.svelte';
import { session } from '../../src/lib/stores/session.svelte';
import { Client } from '../../src/lib/transport/client';
import { createMockTransport } from '../../src/lib/transport/mock';
import { EXAMPLE, exampleAnswer } from '../../src/views/gone/example';
import { atRest, boxes, comparing, driveNotes, drives, fates, fromWeb, heard, outlook, pieces, progress, timeLeft, verdict, type Outlook } from '../../src/views/gone/model';

const t = (files: number, bytes = files * 10) => ({ files, bytes: String(bytes) });
const folder = (patch: Partial<GoneFolder> = {}): GoneFolder => ({
  node_id: 'nd_dir_1', elsewhere: t(0), other_name: t(0), only_here: t(0), again: t(0), not_known: t(0), empty_files: 0, links: 0, folders: 1, not_listed: 0, changed_folders: 0, ...patch,
});
const report = (verdict: GoneReport['verdict'], folders: GoneFolder[], patch: Partial<GoneReport> = {}): GoneReport => ({
  verdict, folders, reasons: [], lost: [], lost_folders: 0, kept: [], kept_folders: 0, looked_at: '2026-12-22T10:00:00Z', ...patch,
});
const words = (r: GoneReport) => { const v = verdict(r); return `${v.before}${v.strong}. ${v.notes.join(' ')}`; };

describe('before a folder is pulled out', () => {
  const status = (patch: Partial<CompareStatus>): CompareStatus => ({ lone: t(0), compared: t(0), refused: t(0), waiting: t(0), left_out: t(0), empty_files: 0, refusals: [], listed: true, compared_at: null, ...patch });
  const tiles = ['a', 'b', 'c'].map((id) => ({ id, name: id, within: '', files: 1, bytes: '1' }));
  const own = (...tones: Outlook['tone'][]) => new Map(tones.map((tone, i) => [tiles[i]!.id, { tone, text: '' }] as const));

  it('a folder is called safe only by the word of the engine', () => {
    expect(outlook(report('nothing_lost', [folder({ elsewhere: t(3) })]))).toEqual({ tone: 'safe', text: 'nothing lost' });
    expect(outlook(report('some_lost', [folder({ only_here: t(1200) })]))).toEqual({ tone: 'lost', text: '1,200 only here' });
    expect(outlook(report('some_lost', [folder({ only_here: t(3), not_known: t(1) })])).text).toBe('3 or more only here');
    expect(outlook(report('not_known', [folder({ elsewhere: t(3) })]))).toEqual({ tone: 'unknown', text: 'not known' });
    expect(outlook(report('not_known', [folder({ not_known: t(3) })], { reasons: [{ reason: 'waiting', ...t(3) }] })).text).toBe('not known yet');
  });
  it('says at once what no comparison is needed for, and counts folders only when each has its answer', () => {
    const waits = status({ lone: t(464), waiting: t(9) });
    // The number of single files can be far below what one folder alone would lose: they never stand side by side.
    expect(atRest(waits, tiles, own('lost', 'unknown', 'lost'))!.head).toBe('At least 2 of these 3 folders hold files that are only there.');
    expect(atRest(waits, tiles, own('lost', 'lost', 'lost'))!.head).toBe('Each of these 3 folders holds files that are only there.');
    expect(atRest(waits, tiles, own('lost'))!.head).toBe('At least 1 of these 3 folders holds files that are only there.');
    expect(atRest(waits, tiles, own('lost', 'safe', 'safe'))).toEqual(atRest(status({}), tiles, own('lost', 'safe', 'safe')));
    for (const none of [own(), own('safe'), own('unknown', 'unknown', 'unknown')]) expect(atRest(waits, tiles, none)!.head).toBe('At least 464 files exist only once.');
    expect(atRest(waits, tiles.slice(0, 1), own('lost'))).toBeNull();
    expect(atRest(status({ waiting: t(9) }), tiles, own('unknown', 'unknown', 'unknown'))).toBeNull();
    for (const some of [own('safe', 'lost'), own('safe', 'lost', 'unknown')]) expect(atRest(status({}), tiles, some)).toBeNull();
    expect(atRest(status({}), tiles.slice(0, 1), own('lost'))).toBeNull();
  });
  it('names the folder nothing would be lost without, and never one that shares its name', () => {
    const rest = (names: string[], ...tones: Outlook['tone'][]) => {
      const some = names.map((x, i) => { const [name, within = ''] = x.split(' < '); return { id: `nd_${i}`, name: name!, within, files: 1, bytes: '1' }; });
      return atRest(status({}), some, new Map(tones.map((tone, i) => [`nd_${i}`, { tone, text: '' }])))!;
    };
    expect(rest(['Trips', 'Backup', 'Music'], 'lost', 'safe', 'lost')).toMatchObject({ head: 'Without Backup, you would lose nothing.', note: expect.stringMatching(/^All the other folders in the picture hold files that are only there\./) });
    expect(rest(['Trips', 'Backup'], 'lost', 'safe').note).toMatch(/^The other folder in the picture holds files/);
    expect(rest(['Photos < 2020', 'Photos < 2019', 'Music'], 'lost', 'safe', 'lost').head).toBe('Without Photos in 2019, you would lose nothing.');
    for (const two of [['Photos', 'Photos', 'Music'], ['Photos < 2019', 'photos', 'Music']]) expect(rest(two, 'lost', 'safe', 'lost')).toMatchObject({ head: '1 of these 3 folders holds nothing that is only there.', note: expect.stringMatching(/^Look for “nothing lost” in the picture\./) });
    expect(rest(['Trips', 'Old', 'Backup'], 'lost', 'safe', 'safe')).toMatchObject({ head: '2 of these 3 folders hold nothing that is only there.', note: expect.stringMatching(/^Old, Backup\. .*keep each other safe/) });
    expect(rest(['Trips', 'A', 'B', 'C', 'D', 'E'], 'lost', 'safe', 'safe', 'safe', 'safe', 'safe').note).toMatch(/^A, B, C and 2 more\./);
    expect(rest(['Trips', 'Back\u200bup'], 'lost', 'safe').head).not.toContain('\u200b');
  });
  it('a pressed folder that is no longer safe takes back what was said before', () => {
    const said = own('safe', 'lost', 'safe'), now = report('some_lost', [folder({ only_here: t(2) })]), safe = new Map([['a', outlook(report('nothing_lost', [folder({ elsewhere: t(3) })]))]]);
    expect([...heard(said, ['a'], now, false)]).toEqual([['a', { tone: 'lost', text: '2 only here' }]]);
    expect([...heard(said, ['a'], now, true)].map(([id, o]) => id + o.tone)).toEqual(['alost', 'blost', 'csafe']);
    expect(heard(safe, ['a'], report('nothing_lost', [folder({ elsewhere: t(3) })]), false)).toBe(safe);
    for (const other of [['a', 'b'], ['d']]) expect(heard(said, other, now, false)).toBe(said);
  });
  it('counts the files in the progress, and gives a time only when there is a pace', () => {
    const job = (files_done: number, bytes_done: string, patch = {}) => ({ started_at: '2026-12-22T10:00:00Z', compare_progress: { files_done, files_total: 1000, bytes_done, bytes_total: '2000000000' }, ...patch }) as unknown as Job;
    const at = (s: number) => Date.parse('2026-12-22T10:00:00Z') + s * 1000;
    expect(progress(job(0, '2000000000'))).toBe(0.5); // every large file read, every small one still to find
    expect(progress(job(1000, '2000000000'))).toBe(1);
    expect(progress({ ...job(0, '0'), compare_progress: undefined } as unknown as Job)).toBeNull();
    expect(timeLeft(job(500, '1000000000'), at(180))).toBe('About 3 minutes left.');
    expect(timeLeft(job(500, '1000000000'), at(60))).toBe('About 1 minute left.');
    expect(timeLeft(job(990, '2000000000'), at(60))).toBe('Less than a minute left.');
    for (const none of [timeLeft(job(500, '1000000000'), at(2)), timeLeft(job(0, '0'), at(60)), timeLeft(job(1000, '2000000000'), at(60)), timeLeft(null, 0), timeLeft(job(500, '1', { started_at: null }), at(60))]) expect(none).toBe('');
  });
  it('the example adds up', () => {
    for (const x of EXAMPLE.tiles) {
      const r = exampleAnswer(x.id), f = r.folders[0]!;
      expect(f.only_here.files + f.elsewhere.files).toBe(x.files);
      expect(r.verdict).toBe(f.only_here.files ? 'some_lost' : 'nothing_lost');
      for (const k of r.kept) expect(EXAMPLE.tileOf.has(k.node_id)).toBe(true);
    }
  });
});

describe('the answer in words', () => {
  it('says nothing only when the engine does', () => {
    expect(words(report('nothing_lost', [folder({ elsewhere: t(300) })]))).toBe(
      'you would lose nothing. All 300 files have an equal one elsewhere: compared byte by byte, and still there just now.');
    for (const f of [folder({ elsewhere: t(300) }), folder({ not_known: t(1) }), folder({ other_name: t(2) }), folder({ not_listed: 1 }), folder({ changed_folders: 1 }), folder()]) {
      expect(verdict(report('not_known', [f])).strong).toBe('not known what you would lose');
      expect(verdict(report('some_lost', [f])).strong).not.toContain('nothing');
    }
  });
  it('says how much was not looked at, and why', () => {
    const said = words(report('not_known', [folder({ elsewhere: t(5), not_known: t(9), not_listed: 2, changed_folders: 1 })], {
      reasons: [{ reason: 'waiting', ...t(4) }, { reason: 'refused', ...t(1) }, { reason: 'left_out', ...t(2) }, { reason: 'changed', ...t(1) }, { reason: 'not_looked', ...t(1) }],
    }));
    for (const part of ['4 files wait to be compared', '1 file could not be compared: it, or a file of the same size, could not be read', '2 files were not compared: they, or', 'never reads', '1 file changed after the comparison', '1 file could not be looked at again in time', '2 folders were not read to the end', '1 folder changed since the last reading']) expect(said).toContain(part);
    expect(said).not.toContain('All 5');
  });
  it('a loss with open questions is a lower bound', () => {
    expect(verdict(report('some_lost', [folder({ only_here: t(60) })])).before).toBe('you would lose ');
    for (const f of [{ not_known: t(1) }, { not_listed: 1 }, { changed_folders: 1 }]) expect(verdict(report('some_lost', [folder({ only_here: t(60), ...f })])).before).toBe('you would lose at least ');
  });
  it('another name of one file is not called a copy', () => {
    expect(words(report('not_known', [folder({ other_name: t(2) })]))).toContain('2 files have another name outside. That is the same file, not a copy');
  });
  it('adds up several folders', () => {
    const v = verdict(report('some_lost', [folder({ only_here: t(60), again: t(0) }), folder({ only_here: t(1), again: t(300) })]));
    expect(v.strong).toBe('61 files');
    expect(v.notes[0]).toBe('They are in none of the other folders Loomward has read; 300 more files are copies of them.');
  });
});

describe('the comparison in words', () => {
  const status = (patch: Partial<CompareStatus> = {}): CompareStatus => ({ lone: t(5), compared: t(0), refused: t(0), waiting: t(0), left_out: t(0), empty_files: 0, refusals: [], listed: true, compared_at: null, ...patch });
  it('offers a start only while something waits', () => {
    expect(comparing(status({ waiting: t(9) }), null).start).toBe('Compare them');
    expect(comparing(status({ waiting: t(9), compared: t(4) }), null).start).toBe('Go on');
    expect(comparing(status({ compared: t(13) }), null)).toEqual({ line: '13 files (130 B) of the same size were compared byte by byte.', notes: [], start: null });
    expect(comparing(status(), null).line).toBe('No two files share a size, so there is nothing to compare.');
  });
  it('names what was refused, left out and never listed', () => {
    const said = comparing(status({ compared: t(1), refused: t(3), left_out: t(2), listed: false, refusals: [{ reason: 'access_denied', files: 2 }, { reason: 'something_new', files: 1 }] }), null).notes.join(' ');
    expect(said).toContain('3 files could not be read: 2 Windows did not allow it, 1 for another reason.');
    expect(said).toContain('2 files are of a kind Loomward never reads, or share their size only with such files.');
    expect(said).toContain('Some folders were not read to the end');
  });
});

describe('the pieces', () => {
  const node = (i: number, parent: number | null, files: number | null, bytes: number, patch: Partial<SliceNode> = {}) =>
    ({ node_id: `nd_dir_${i}`, parent, kind: parent === null ? 'root' : 'dir', name: `f${i}`, depth: 0, files, logical_bytes: files === null ? null : String(bytes), coverage: 'complete', ...patch }) as SliceNode;
  const slice = (nodes: SliceNode[]) => [{ nodes } as TreeSlice];
  it('opens a folder that only holds folders, and keeps one with files of its own whole', () => {
    const p = pieces(slice([node(0, null, 100, 1000), node(1, 0, 60, 600), node(2, 0, 38, 380), node(3, 1, 30, 300), node(4, 1, 30, 300), node(5, 2, 5, 50), node(6, 2, 5, 50)]))!;
    expect(p.tiles.map((x) => [x.name, x.within])).toEqual([['f2', ''], ['f3', 'f1'], ['f4', 'f1']]);
    expect(p.loose).toBe(2);
    expect(p.tileOf.get('nd_dir_5')).toBe('nd_dir_2');
    expect(p.tileOf.has('nd_dir_1')).toBe(false);
  });
  it('gives the last drawn tile to the larger exact byte count, even one byte above 2^53', () => {
    const large = 9007199254740992n;
    const sizes = [...Array<string>(23).fill(String(large + 4n)), String(large), String(large + 1n)];
    const p = pieces(slice([node(0, null, 25, 0, { logical_bytes: String(sizes.reduce((a, b) => a + BigInt(b), 0n)) }),
      ...sizes.map((logical_bytes, i) => node(i + 1, 0, 1, 0, { logical_bytes }))]))!;
    expect(p.tiles.map(t => t.name)).toEqual([...Array.from({ length: 23 }, (_, i) => `f${i + 1}`), 'f25']);
    expect(p.small.map(t => t.name)).toEqual(['f24']);
    expect(p.tileOf.has('nd_dir_24')).toBe(false);
    expect(p.tileOf.get('nd_dir_25')).toBe('nd_dir_25');
  });
  it('sorts measured empty folders before unknown sizes, preserving ties within each group', () => {
    const sizes = [null, '0', '0', null];
    const p = pieces(slice([node(0, null, 0, 0), ...sizes.map((logical_bytes, i) => node(i + 1, 0, 0, 0, { logical_bytes }))]))!;
    expect(p.tiles.map(t => [t.name, t.bytes])).toEqual([['f2', '0'], ['f3', '0'], ['f1', null], ['f4', null]]);
  });
  it.each([
    [null, 1, '1'], ['100', null, '1'], ['100', 1, null],
    ['100', 3, '1'], ['100', 1, '11'],
  ] as const)('does not replace a folder with children whose coverage is unknown or inconsistent (%s,%s,%s)', (parentSize, count, size) => {
    const p = pieces(slice([node(0, null, 10, 100), node(1, 0, 10, 0, { logical_bytes: parentSize }),
      node(2, 1, 9, 90), node(3, 1, count, 0, { logical_bytes: size })]))!;
    expect(p.tiles.map(t => t.name)).toEqual(['f1']);
    expect(p.tileOf.get('nd_dir_2')).toBe('nd_dir_1');
  });
  it('opens at exactly 90% of known bytes, not one byte below it after rounding', () => {
    const pick = (second: bigint) => pieces(slice([node(0, null, 10, 0, { logical_bytes: '100000000000000000' }),
      node(1, 0, 10, 0, { logical_bytes: '100000000000000000' }),
      node(2, 1, 8, 0, { logical_bytes: '80000000000000000' }), node(3, 1, 1, 0, { logical_bytes: String(second) })]))!.tiles.map(t => t.name);
    expect(pick(10000000000000000n)).toEqual(['f2', 'f3']);
    expect(pick(9999999999999999n)).toEqual(['f1']);
  });
  it('reports the number outside the shown folders as unknown when their counts exceed the root', () => {
    const p = pieces(slice([node(0, null, 10, 100), node(1, 0, 8, 70), node(2, 0, 5, 30)]))!;
    expect(p.loose).toBeNull();
  });
  it('draws 24, lists 40 and counts the rest', () => {
    const p = pieces(slice([node(0, null, 300, 3000), ...Array.from({ length: 100 }, (_, i) => node(i + 1, 0, 3, 30))]))!;
    expect([p.tiles.length, p.small.length, p.more, p.loose]).toEqual([24, 40, 36, 108]);
  });
  it('several granted folders are cut together, and none of their names is lost', () => {
    const p = pieces([...slice([node(0, null, 100, 1000), node(1, 0, 60, 600), node(2, 0, 40, 400)]), ...slice([node(10, null, 9, 90), node(11, 0, 4, 40)])])!;
    expect(p.whole.map((x) => x.name)).toEqual(['f0', 'f10']);
    expect(p.tiles.map((x) => [x.name, x.within])).toEqual([['f1', 'f0'], ['f2', 'f0'], ['f10', '']]);
    expect(p.loose).toBe(0);
    expect(p.tileOf.get('nd_dir_11')).toBe('nd_dir_10');
  });
  it('an answer about a drive says what was not read', () => {
    const roots = [{ root_id: 'rt_1', volume_id: 'vo_1', grant_state: 'active', display_path: { text: 'D:\\My stuff', truncated: false } }, { root_id: 'rt_2', volume_id: 'vo_1', grant_state: 'revoked', display_path: { text: 'D:\\Old', truncated: false } }] as Root[];
    const volume = { volume_id: 'vo_1', display_name: 'My stuff', mount_points: [] as string[], online: true, capacity_bytes: '4000', free_bytes: '1000' } as Volume;
    const [d] = drives([volume, { ...volume, volume_id: 'vo_2' }], roots);
    expect([d!.name, d!.roots.length, d!.used]).toEqual(['the drive with My stuff', 1, '3000']);
    const p = pieces(slice([node(0, null, 10, 1024)]))!;
    expect(driveNotes(d!, p, report('nothing_lost', [folder({ elsewhere: t(10) })]))).toEqual([
      'Loomward has read 1 folder on it, holding 1.00 KiB. 2.93 KiB are used on the drive; what was not read is not in this answer.',
      'Another drive letter can be a part of the same disk. A copy there would go with it.',
    ]);
    const inner = { ...roots[0]!, root_id: 'rt_3', display_path: { text: 'd:\\my stuff\\Photos', truncated: false } };
    const both = pieces([...slice([node(0, null, 10, 1024)]), ...slice([node(3, null, 5, 512)])])!;
    expect(driveNotes({ ...d!, roots: [roots[0]!, inner] }, both, report('some_lost', [folder()]))[0]).toContain('has read 2 folders on it, holding 1.00 KiB.');
    const [away] = drives([{ ...volume, online: false }], roots);
    expect(driveNotes(away!, p, report('some_lost', [folder({ only_here: t(10) })]))).toEqual([expect.stringContaining('How much else is on the drive is not known')]);
  });
  it('an uncounted folder leaves the loose files unknown, not zero', () => {
    expect(pieces(slice([node(0, null, 10, 100), node(1, 0, null, 0), node(2, 0, 4, 40)]))!.loose).toBeNull();
  });
  it('every tile is large enough for a finger, and they do not overlap', () => {
    const tiles = Array.from({ length: 24 }, (_, i) => ({ id: `t${i}`, name: '', within: '', files: 1, bytes: i % 5 ? String(10 ** (i % 11)) : null }));
    const b = boxes(tiles, 0, 4, 358, 331);
    expect(b).toHaveLength(24);
    for (const x of b) expect(Math.min(x.w, x.h)).toBeGreaterThan(30);
    expect(b.reduce((a, x) => a + x.w * x.h, 0)).toBeCloseTo(358 * 331, 0);
  });
});

describe('the threads of a folder', () => {
  it('fill the tile and never hide the smallest part', () => {
    const f = fates([folder({ elsewhere: t(9999), only_here: t(1) })], 50);
    expect(f).toHaveLength(50);
    expect(f.filter((x) => x === 'lost')).toHaveLength(1);
    expect(fates([folder({ elsewhere: t(5), only_here: t(5), again: t(5), not_known: t(5), other_name: t(5) })], 3)).toHaveLength(3);
    expect(fates([folder()], 50)).toEqual([]);
  });
});

describe('on the mock', () => {
  let client: Client;
  beforeEach(() => { vi.useFakeTimers(); client = new Client(createMockTransport({ count: 1500 })); session.client = client; });
  afterEach(() => { session.client = null; vi.useRealTimers(); });
  const plan = async () => {
    const root = (await client.call('roots.list', {})).result.roots[0]!;
    return pieces([(await client.call('tree.slice', { anchor: { kind: 'root', root_id: root.root_id }, depth: 4, max_nodes: 4000, min_share: 0, basis: 'logical', include_files: false })).result])!;
  };
  const ask = async (...ids: string[]) => (await client.call('gone.answer', { node_ids: ids })).result;
  it('a comparison can be paused, goes on, and only then something is called safe', async () => {
    const p = await plan(), compare = new Compare(), all = [...p.tiles, ...p.small];
    const before = await Promise.all(all.map((x) => ask(x.id)));
    expect(before.some((r) => r.verdict === 'nothing_lost')).toBe(false);
    await compare.sync();
    const waiting = compare.status!.waiting.files;
    expect(waiting).toBeGreaterThan(0);
    await compare.start();
    expect(compare.active).toBe(true);
    await vi.advanceTimersByTimeAsync(400);
    await compare.pause();
    await vi.advanceTimersByTimeAsync(400);
    await compare.refresh();
    await vi.advanceTimersByTimeAsync(0);
    expect(compare.job!.state).toBe('cancelled');
    expect(compare.settled).toBe(1);
    expect(compare.status!.waiting.files).toBeLessThan(waiting);
    expect(comparing(compare.status!, compare.job).start).toBe('Go on');
    await compare.start();
    await vi.advanceTimersByTimeAsync(2000);
    await compare.refresh();
    await vi.advanceTimersByTimeAsync(0);
    expect(compare.job!.state).toBe('completed');
    expect(progress(compare.job)).toBe(1);
    expect(compare.status!.waiting.files).toBe(0);
    const after = await Promise.all(all.map((x) => ask(x.id)));
    expect(after.filter((r) => r.verdict === 'nothing_lost').length).toBeGreaterThan(0);
    for (const [i, r] of after.entries()) {
      const f = r.folders[0]!;
      expect(f.elsewhere.files + f.only_here.files + f.again.files + f.not_known.files + f.other_name.files + f.empty_files).toBe(all[i]!.files);
    }
  });
  it('web notes cover the files gone.answer calls only here, from two example hosts', async () => {
    const p = await plan(), ids = [...p.tiles, ...p.small].map((x) => x.id);
    const answer = await ask(...ids), notes = (await client.call('gone.web_notes', { node_ids: ids })).result;
    const alone = answer.folders.reduce((n, f) => n + f.only_here.files, 0);
    expect(alone).toBeGreaterThan(30);
    expect(notes.looked.files + notes.not_looked.files).toBe(alone);
    expect(notes.noted.files).toBeGreaterThan(alone / 4);
    expect(notes.noted.files).toBeLessThan(alone / 2);
    expect(notes.sites.map((s) => s.host).sort()).toEqual(['downloads.example.net', 'example.org']);
    expect(notes.sites.reduce((n, s) => n + s.files, 0)).toBe(notes.noted.files);
    expect(notes.more_sites).toBe(0);
    for (const f of notes.folders) expect(answer.lost.find((l) => l.node_id === f.node_id)?.files).toBeGreaterThanOrEqual(f.files);
    await expect(client.call('gone.web_notes', { node_ids: [] })).rejects.toMatchObject({ code: 'invalid_request' });
  });
  it('a web address is where a file came from, never a promise', () => {
    const t = (files: number, bytes = '0') => ({ files, bytes }), base = { sites: [], more_sites: 0, folders: [], looked_at: '2026-12-23T00:00:00Z' };
    const some = fromWeb({ ...base, looked: t(10), noted: t(4, '2048'), not_looked: t(2) });
    expect(some.line).toBe('For 4 of 10 files, 2.00 KiB, Windows noted a web address when they were saved.');
    expect(some.notes[0]).toContain('Nobody has checked that they are still there');
    expect(some.notes[1]).toContain('2 files could not be looked at');
    expect(fromWeb({ ...base, looked: t(29), noted: t(1), not_looked: t(0) })).toMatchObject({ line: expect.stringContaining('when it was saved.'), notes: [expect.stringContaining('It says where it came from.')] });
    const none = fromWeb({ ...base, looked: t(10), noted: t(0), not_looked: t(0) });
    expect(none.line).toBe('Windows noted no web address for any of the 10 files it was asked about.');
    expect(none.notes).toEqual(['That does not mean they came from elsewhere: files out of a zip, for one, have no such note.']);
    expect(fromWeb({ ...base, looked: t(0), noted: t(0), not_looked: t(7) }).line).toBe('None of these files could be looked at now.');
    for (const r of [some, none]) expect([r.line, ...r.notes].join(' ')).not.toMatch(/again|safe|download/i);
  });
  it('the counts of one connection are never shown on the next', async () => {
    const compare = new Compare();
    await compare.sync();
    expect(compare.status).not.toBeNull();
    const counts = (await client.call('compare.status', {})).result;
    let answer!: (r: unknown) => void;
    const late = new Promise((done) => { answer = done; });
    session.client = { call: async (command: string) => (command === 'compare.status' ? late : { result: { jobs: [] } }) } as unknown as Client;
    session.connectionEpoch++;
    const again = compare.sync();
    expect(compare.status).toBeNull();
    await vi.advanceTimersByTimeAsync(0);
    session.connectionEpoch++;
    answer({ result: counts });
    await again;
    expect(compare.status).toBeNull();
    session.client = client;
    await compare.sync();
    expect(compare.status).not.toBeNull();
  });
  it('a folder inside another chosen one adds nothing', async () => {
    const p = await plan(), whole = await ask(p.whole[0]!.id), both = await ask(p.whole[0]!.id, p.tiles[0]!.id);
    expect(both.folders[0]).toEqual(whole.folders[0]);
    expect(both.folders[1]!.only_here.files + both.folders[1]!.not_known.files).toBe(0);
  });
});
