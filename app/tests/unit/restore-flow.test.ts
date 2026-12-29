import { afterEach, describe, expect, it, vi } from 'vitest';
import checkFixture from '../../../contracts/v3/examples/commands/restore.report.result.json';
import previewFixture from '../../../contracts/v3/examples/commands/restore.preview.result.json';
import schema from '../../../contracts/v3/view-service.schema.json';
import receiptFixture from '../../../contracts/v3/examples/dtos/restore-receipt-partly.json';
import { COMMANDS, type CopyStatus, type RestoreAnswer, type RestoreCheck, type RestorePreview, type RestoreReceipt } from '../../src/lib/contracts.gen';
import { ANSWERS, outReason, refusalLines, RestoreFlow, unreadReason, whyRefused } from '../../src/lib/stores/restore.svelte';
import { Client, LoomwardError, TransportError } from '../../src/lib/transport/client';
import { createMockTransport } from '../../src/lib/transport/mock';

const codes = schema.$defs.CopyRefusalCode.enum;
const check = checkFixture as unknown as RestoreCheck;
const preview = previewFixture as unknown as RestorePreview;
const receipt = receiptFixture.value as unknown as RestoreReceipt;
const consent = { operation_id: preview.preview.operation_id, digest: preview.preview.digest };
const status = (state: CopyStatus['state'], restored?: RestoreAnswer): CopyStatus => ({
  ...consent, state, items_total: 4, items_verified: 1, staging_folder: null, leftover_staging_folders: [], unjournaled_items: [], unjournaled_item_count: 0, refusal: null,
  ...(restored ? { restored: { ...receipt, answer: restored } } : {}),
});
const failure = (code: string, reason?: string) => new LoomwardError({ code, message: `engine says ${code}`, retryable: false, detail: reason ? { reason } : null } as never);
afterEach(() => { vi.restoreAllMocks(); });

function scripted(answers: Record<string, unknown[]> = {}) {
  const usual: Record<string, unknown> = {
    'restore.check': { ...check, state: 'reading' }, 'restore.report': check, 'restore.stop': { ...check, state: 'stopped' },
    'restore.preview': preview, 'restore.last': { last: null }, 'copy.approve': { ...consent, approved_at: '2026-12-28T00:00:00Z', expires_at: '2099-01-01T00:00:00Z' },
    'copy.start': status('copying'), 'copy.status': status('committed', 'partly'), 'copy.cancel': status('cancelled', 'not_there'), 'copy.abandon': status('needs_attention', 'not_confirmed'),
  };
  const call = vi.fn(async (command: string, _payload?: unknown) => {
    const next = answers[command]?.length ? answers[command]!.shift() : usual[command];
    if (next instanceof Error) throw next;
    return { result: structuredClone(next) };
  });
  return { call, client: { call } as unknown as Client, names: () => call.mock.calls.map((c) => c[0]) };
}
function chosen(): RestoreFlow {
  const flow = new RestoreFlow();
  flow.choose('archive', { node_id: 'nd_archive', name: 'Album' });
  flow.choose('records', { node_id: 'nd_records', name: 'records' });
  flow.choose('destination', { node_id: 'nd_place', name: 'place' });
  return flow;
}
async function checked(script: ReturnType<typeof scripted>): Promise<RestoreFlow> {
  const flow = chosen();
  await flow.look(script.client);
  await flow.poll(script.client);
  return flow;
}

describe('the restore page (scripted transport only; no file effects)', () => {
  it('is refused by the app without an engine, every command of it', async () => {
    const names = Object.keys(COMMANDS).filter((name) => name.startsWith('restore.')).sort();
    expect(names).toEqual(['restore.check', 'restore.last', 'restore.preview', 'restore.report', 'restore.stop']);
    const c = new Client(createMockTransport());
    await expect(c.call('restore.report', { check_id: 'rc_1' })).rejects.toMatchObject({ code: 'capability_unavailable', detail: { reason: 'restore_lab_only' } });
  });

  it('checks before it asks, asks before it starts, and starts exactly what it asked about', async () => {
    const s = scripted();
    const flow = await checked(s);
    expect(flow.check?.state).toBe('some');
    await flow.yes(s.client);
    expect(s.names()).toEqual(['restore.check', 'restore.report']); // nothing was asked yet
    await flow.ask(s.client, 'still_good');
    expect(s.call).toHaveBeenLastCalledWith('restore.preview', { check_id: check.check_id, destination_node_id: 'nd_place', what: 'still_good' }, { deadlineMs: 60_000 });
    expect(flow.asking).toBe(true);
    await flow.yes(s.client);
    expect(s.call.mock.calls.slice(-2).map((c) => [c[0], c[1]])).toEqual([['copy.approve', consent], ['copy.start', consent]]);
    expect([flow.asking, flow.running]).toEqual([false, true]);
    await flow.poll(s.client);
    expect([flow.running, flow.status?.restored?.answer]).toEqual([false, 'partly']);
    await flow.yes(s.client); // the yes was used
    expect(s.names().filter((n) => n === 'copy.start')).toHaveLength(1);
  });

  it('a no writes nothing and forgets the question', async () => {
    const s = scripted();
    const flow = await checked(s);
    await flow.ask(s.client, 'still_good');
    flow.no();
    await flow.yes(s.client);
    expect(flow.asking).toBe(false);
    expect(flow.notice).toContain('Nothing was written');
    expect(s.names().filter((n) => n.startsWith('copy.'))).toEqual([]);
  });

  it('a refused preview is no question', async () => {
    const refused = { ...preview, preview: { ...preview.preview, state: 'refused', refusals: [{ code: 'destination_inside_source', node_id: null }], refusal_count: 1 } };
    const s = scripted({ 'restore.preview': [refused] });
    const flow = await checked(s);
    await flow.ask(s.client, 'still_good');
    expect(flow.asking).toBe(false);
    await flow.yes(s.client);
    expect(s.names()).not.toContain('copy.approve');
  });

  it('another archive or record drops what was found, and another place keeps it', async () => {
    const s = scripted();
    const flow = await checked(s);
    await flow.ask(s.client, 'still_good');
    flow.choose('destination', { node_id: 'nd_other', name: 'other' });
    expect([flow.asking, flow.check?.state]).toEqual([false, 'some']);
    flow.choose('records', { node_id: 'nd_other', name: 'other' });
    expect(flow.check).toBeNull();
  });

  it('nothing else can be chosen or asked while one is read or written', async () => {
    const s = scripted();
    const flow = chosen();
    await flow.look(s.client);
    expect(flow.locked).toBe(true);
    expect(flow.choose('archive', { node_id: 'nd_x', name: 'x' })).toBe(false);
    await flow.look(s.client);
    await flow.ask(s.client, 'whole');
    expect(s.names()).toEqual(['restore.check']);
    await flow.stop(s.client);
    expect([flow.locked, flow.check?.state]).toEqual([false, 'stopped']);
  });

  it('a start without an answer is unknown until the engine says more, and is never sent twice', async () => {
    const s = scripted({ 'copy.start': [failure('deadline_exceeded')] });
    const flow = await checked(s);
    await flow.ask(s.client, 'still_good');
    await flow.yes(s.client);
    expect([flow.uncertain, flow.locked, flow.canCancel]).toEqual([true, true, false]);
    await flow.look(s.client);
    await flow.ask(s.client, 'still_good');
    await flow.poll(s.client);
    expect([flow.uncertain, flow.status?.restored?.answer]).toEqual([false, 'partly']);
    await flow.yes(s.client);
    expect(s.names().filter((n) => n === 'copy.start')).toHaveLength(1);
  });

  it('a start that the engine refused did not start, and the reason is said in words', async () => {
    const s = scripted({ 'copy.start': [failure('permission_denied', 'copy_paths_changed')] });
    const flow = await checked(s);
    await flow.ask(s.client, 'still_good');
    await flow.yes(s.client);
    expect([flow.running, flow.begun]).toEqual([false, null]);
    expect(flow.problem).toBe('A folder was renamed or moved after the question. Nothing was written.');
  });

  it('an approval that failed starts nothing', async () => {
    const s = scripted({ 'copy.approve': [failure('permission_denied', 'preview_expired')] });
    const flow = await checked(s);
    await flow.ask(s.client, 'still_good');
    await flow.yes(s.client);
    expect(s.names()).not.toContain('copy.start');
    expect(flow.begun).toBeNull();
  });

  it('an answer about another restore is not believed', async () => {
    const s = scripted({ 'copy.status': [{ ...status('committed', 'whole'), digest: `sha256:${'b'.repeat(64)}` }] });
    const flow = await checked(s);
    await flow.ask(s.client, 'still_good');
    await flow.yes(s.client);
    await flow.poll(s.client);
    expect(flow.status?.restored).toBeUndefined();
    expect(flow.problem).toContain('something else');
  });

  it('a restore that stopped can be closed once, and that removes nothing', async () => {
    const s = scripted({ 'copy.status': [status('needs_attention', 'not_confirmed')] });
    const flow = await checked(s);
    await flow.ask(s.client, 'still_good');
    await flow.yes(s.client);
    await flow.poll(s.client);
    expect([flow.running, flow.canEnd]).toEqual([false, true]);
    await flow.end(s.client);
    expect([s.names().at(-1), flow.canEnd]).toEqual(['copy.abandon', false]);
    expect(s.names()).not.toContain('copy.tidy');
  });

  /** An answer that comes when the test says so. */
  function held<T>(value: T) {
    let go!: () => void;
    const later = new Promise<T>((resolve) => { go = () => resolve(value); });
    return { later, go };
  }
  async function begun(s: ReturnType<typeof scripted>): Promise<RestoreFlow> {
    const flow = await checked(s);
    await flow.ask(s.client, 'still_good');
    await flow.yes(s.client);
    return flow;
  }

  it('a start that is on its way is no lost answer', async () => {
    const s = scripted();
    const flow = await checked(s);
    await flow.ask(s.client, 'still_good');
    const start = held(status('copying'));
    const usual = s.call.getMockImplementation()!;
    s.call.mockImplementation(async (command, payload) => command === 'copy.start' ? { result: await start.later } : usual(command, payload));
    const yes = flow.yes(s.client);
    await vi.waitFor(() => expect(s.names()).toContain('copy.start'));
    expect([flow.starting, flow.uncertain, flow.locked, flow.asking]).toEqual([true, false, true, false]);
    await flow.poll(s.client); // no look overlaps the start
    expect(s.names()).not.toContain('copy.status');
    start.go(); await yes;
    expect([flow.starting, flow.canCancel]).toEqual([false, true]);
  });

  it('an end without its receipt is waited for, and only then not known', async () => {
    const s = scripted({ 'copy.status': [status('committed'), status('committed', 'partly')] });
    const flow = await begun(s);
    await flow.poll(s.client);
    expect([flow.settling, flow.running]).toEqual([true, true]);
    await flow.poll(s.client);
    expect([flow.running, flow.status?.restored?.answer]).toEqual([false, 'partly']);

    const never = scripted({ 'copy.status': Array.from({ length: 21 }, () => status('committed')) });
    const other = await begun(never);
    for (let i = 0; i < 40; i++) await other.poll(never.client);
    expect([other.running, other.status?.restored]).toEqual([false, undefined]);
    expect(never.names().filter((n) => n === 'copy.status')).toHaveLength(20);
    await other.again(never.client);
    expect(other.running).toBe(false);
    await other.again(never.client);
    expect(other.status?.restored?.answer).toBe('partly');
  });

  it('a start that the engine knows nothing of does not lock the page, and nothing is claimed', async () => {
    const s = scripted({ 'copy.start': [new Error('the connection ended')], 'copy.status': [failure('not_found')] });
    const flow = await begun(s);
    expect(flow.uncertain).toBe(true);
    await flow.poll(s.client);
    expect([flow.lost, flow.locked, flow.canEnd, flow.notice]).toEqual([true, false, false, '']);
    await flow.again(s.client);
    expect([flow.lost, flow.status?.restored?.answer]).toEqual([false, 'partly']);
  });

  it('a yes that still waits for its turn is not called a restore that did not start', async () => {
    vi.useFakeTimers();
    try {
      const s = scripted({ 'copy.start': [new Error('the connection ended')], 'copy.status': [status('approved'), status('approved')] });
      const flow = await begun(s);
      await flow.poll(s.client);
      expect([flow.uncertain, flow.locked, flow.notice]).toEqual([true, true, '']);
      vi.setSystemTime(Date.now() + 71_000);
      await flow.poll(s.client);
      expect([flow.begun, flow.locked]).toEqual([null, false]);
      expect(flow.notice).toContain('did not start');
    } finally { vi.useRealTimers(); }
  });

  it('a press during a look is not lost', async () => {
    const s = scripted();
    const flow = chosen();
    await flow.look(s.client);
    const report = held({ ...check, state: 'reading' });
    const usual = s.call.getMockImplementation()!;
    s.call.mockImplementationOnce(async () => ({ result: await report.later }) as never);
    const look = flow.poll(s.client);
    expect(flow.busy).toBe(false);
    const stop = flow.stop(s.client);
    report.go(); await look; await stop;
    expect(s.names().at(-1)).toBe('restore.stop');
    expect(flow.check?.state).toBe('stopped');

    s.call.mockImplementation(usual);
    const other = await begun(s);
    const now = held(status('copying'));
    s.call.mockImplementationOnce(async () => ({ result: await now.later }) as never);
    const second = other.poll(s.client);
    const cancel = other.cancel(s.client);
    now.go(); await second; await cancel;
    expect([s.names().at(-1), other.status?.restored?.answer]).toEqual(['copy.cancel', 'not_there']);
  });

  it('one that is stopping can be closed, and is looked at until it has stopped', async () => {
    const s = scripted({ 'copy.cancel': [failure('busy', 'pending_in_flight_step')], 'copy.status': [status('cancelling'), status('cancelled', 'not_there')] });
    const flow = await begun(s);
    await flow.cancel(s.client);
    expect(flow.problem).toContain('stops after that');
    await flow.poll(s.client);
    expect([flow.stopping, flow.running, flow.canCancel, flow.canEnd]).toEqual([true, true, false, true]);
    await flow.poll(s.client);
    expect([flow.running, flow.status?.restored?.answer]).toEqual([false, 'not_there']);
  });

  it('a start that was refused later keeps its reason', async () => {
    const refused = { ...status('refused'), refusal: { code: 'insufficient_space', node_id: null } } as CopyStatus;
    const s = scripted({ 'copy.status': [refused] });
    const flow = await begun(s);
    await flow.poll(s.client);
    expect([flow.running, flow.status?.refusal?.code]).toEqual([false, 'insufficient_space']);
  });

  it('a reading from before the page was loaded again can be followed and stopped', async () => {
    const running = new LoomwardError({ code: 'busy', message: 'an archive is being read', retryable: false, detail: { reason: 'restore_check_running', check_id: 'rc_other' } } as never);
    const s = scripted({ 'restore.check': [running], 'restore.report': [{ ...check, check_id: 'rc_other', state: 'reading' }] });
    const flow = chosen();
    await flow.look(s.client);
    expect(s.call).toHaveBeenLastCalledWith('restore.report', { check_id: 'rc_other' });
    expect([flow.reading, flow.archive, flow.records, flow.problem]).toEqual([true, null, null, '']);
    expect(flow.notice).toContain('already reading');
    await flow.stop(s.client);
    expect(s.call).toHaveBeenLastCalledWith('restore.stop', { check_id: 'rc_other' });
  });

  it('a check that no longer holds is not left on the page', async () => {
    for (const error of [failure('not_found'), failure('permission_denied', 'grant_revoked'), failure('stale_precondition', 'record_does_not_fit')]) {
      const s = scripted({ 'restore.preview': [error], 'restore.report': [check, failure('not_found')] });
      const flow = await checked(s);
      await flow.ask(s.client, 'still_good');
      expect([flow.check, flow.asking, flow.problem]).toEqual([null, false, '']);
      expect(flow.notice).toMatch(/check|access/i);
    }
    const s = scripted();
    const flow = await checked(s);
    s.call.mockImplementationOnce(async () => { throw failure('permission_denied', 'grant_revoked'); });
    await flow.look(s.client);
    expect(flow.check).toBeNull();
    expect(flow.problem).toContain('no longer has access');
  });

  it('a place that is gone does not throw a long reading away', async () => {
    const s = scripted({ 'restore.preview': [failure('not_found'), failure('not_found')], 'restore.report': [check, check, failure('not_found')] });
    const flow = await checked(s);
    await flow.ask(s.client, 'still_good');
    expect([flow.check?.state, flow.destination, flow.problem]).toEqual(['some', null, '']);
    expect(flow.notice).toContain('Choose it again');
    flow.choose('destination', { node_id: 'nd_place', name: 'place' });
    await flow.ask(s.client, 'still_good');
    expect([flow.check, flow.destination?.name]).toEqual([null, 'place']);
  });

  it('a connection that ended is told once, and forgotten when a look succeeds', async () => {
    const s = scripted({ 'copy.start': [new TransportError('gone')], 'copy.status': [status('copying')] });
    const flow = await begun(s);
    expect([flow.uncertain, flow.error instanceof TransportError]).toEqual([true, true]);
    await flow.poll(s.client);
    expect([flow.uncertain, flow.error]).toEqual([false, null]);
  });

  it('an engine that failed inside a start may have begun it', async () => {
    const s = scripted({ 'copy.start': [failure('internal_error')] });
    const flow = await begun(s);
    expect([flow.uncertain, flow.locked, flow.begun === null]).toEqual([true, true, false]);
    await flow.ask(s.client, 'still_good');
    expect(s.names().filter((n) => n === 'restore.preview')).toHaveLength(1);
  });

  it('what was said of a press does not stand beside the end', async () => {
    const s = scripted({ 'copy.cancel': [failure('busy', 'pending_in_flight_step')], 'copy.status': [status('publishing'), status('committed', 'whole')] });
    const flow = await begun(s);
    await flow.cancel(s.client);
    await flow.poll(s.client);
    expect(flow.problem).toContain('stops after that');
    await flow.poll(s.client);
    expect([flow.problem, flow.status?.restored?.answer]).toEqual(['', 'whole']);
  });

  it('one that was cancelled before it was written down is not called lost', async () => {
    const s = scripted({ 'copy.cancel': [status('cancelled')], 'copy.status': [failure('not_found')] });
    const flow = await begun(s);
    await flow.cancel(s.client);
    await flow.poll(s.client);
    expect([flow.lost, flow.begun, flow.notice]).toEqual([false, null, 'It was cancelled before it began. Nothing was written.']);
  });

  it('a press is dropped when the look before it says that there is nothing left to press', async () => {
    const during = async (s: ReturnType<typeof scripted>, flow: RestoreFlow, answer: unknown, press: () => Promise<void>) => {
      const now = held(answer);
      s.call.mockImplementationOnce(async () => { const said = await now.later; if (said instanceof Error) throw said; return { result: said } as never; });
      const look = flow.poll(s.client);
      const pressed = press();
      now.go(); await look; await pressed;
    };
    const reading = scripted();
    const first = chosen();
    await first.look(reading.client);
    await during(reading, first, check, () => first.stop(reading.client));
    expect([reading.names().at(-1), first.check?.state]).toEqual(['restore.report', 'some']);

    const copying = scripted();
    const second = await begun(copying);
    await during(copying, second, status('committed', 'whole'), () => second.cancel(copying.client));
    expect([copying.names().at(-1), second.status?.restored?.answer]).toEqual(['copy.status', 'whole']);

    const stopping = scripted({ 'copy.status': [status('cancelling')] });
    const third = await begun(stopping);
    await third.poll(stopping.client);
    await during(stopping, third, failure('not_found'), () => third.end(stopping.client));
    expect([stopping.names().includes('copy.abandon'), third.lost, third.uncertain, third.starting]).toEqual([false, true, false, false]);
  });

  it('an answer that comes after the page moved on is not taken', async () => {
    const s = scripted();
    const flow = await begun(s);
    const now = held(status('committed', 'whole'));
    s.call.mockImplementationOnce(async () => ({ result: await now.later }) as never);
    const look = flow.poll(s.client);
    (flow as unknown as { forget(): void }).forget();
    now.go(); await look;
    expect(flow.status).toBeNull();

    await flow.look(s.client);
    const report = held(check);
    s.call.mockImplementationOnce(async () => ({ result: await report.later }) as never);
    const other = flow.poll(s.client);
    flow.leave(); // counts as moving on
    report.go(); await other;
    expect(flow.check?.state).toBe('reading');
  });

  it('leaving the page keeps a restore that runs, and a blocked one can be closed', async () => {
    const s = scripted({ 'copy.status': [status('blocked', 'not_there')] });
    const flow = await begun(s);
    const look = flow.poll(s.client);
    flow.leave();
    await look;
    expect([flow.status?.state, flow.canEnd]).toEqual(['blocked', true]);
  });

  it('a question does not come up by itself after the page was left', async () => {
    const s = scripted();
    const flow = await checked(s);
    await flow.ask(s.client, 'still_good');
    flow.leave();
    expect([flow.asking, flow.notice]).toEqual([false, '']);
    const late = held(preview);
    s.call.mockImplementationOnce(async () => ({ result: await late.later }) as never);
    const ask = flow.ask(s.client, 'still_good');
    flow.leave(); late.go(); await ask;
    expect(flow.asking).toBe(false);
  });

  it('a look that fails is said once, and the page asks before it looks again', async () => {
    const s = scripted({ 'copy.status': [new Error('Loomward does not answer.')] });
    const flow = await begun(s);
    await flow.poll(s.client);
    expect([flow.blind, flow.problem, flow.locked]).toEqual([true, 'Loomward does not answer.', true]);
    await flow.again(s.client);
    expect([flow.blind, flow.problem, flow.running]).toEqual([false, '', false]);
  });

  it('refusals are said once each, in words for a restore', () => {
    const many = [...Array(3).fill({ code: 'path_too_long', node_id: null }), { code: 'insufficient_space', node_id: null }] as never;
    expect(refusalLines(many, 9).map((l) => l.count)).toEqual([3, 1, 5]);
    expect(codes.length).toBeGreaterThan(20);
    for (const code of codes) expect(whyRefused(code as never), code).not.toMatch(/preview|abandon|\bcopy|copying|staging|staged/i);
  });

  it('a reading that a restarted engine no longer knows is over', async () => {
    const s = scripted({ 'restore.report': [failure('not_found')] });
    const flow = chosen();
    await flow.look(s.client);
    await flow.poll(s.client);
    expect([flow.check, flow.problem, flow.locked]).toEqual([null, '', false]);
    expect(flow.notice).toContain('Check the archive again');
  });

  it('only one answer says that everything is back, and no word of the engine shows raw', () => {
    expect(Object.entries(ANSWERS).filter(([, a]) => a.tone === 'ok').map(([k]) => k)).toEqual(['whole']);
    for (const why of ['missing', 'changed', 'sharing_violation']) expect(outReason(why)).toMatch(/^[A-Z][^_]*\.$/);
    for (const why of ['time_budget', 'some_new_word', null]) expect(unreadReason(why)).toMatch(/^[A-Z][^_]*\.$/);
  });

  const last = { ...consent, what: 'whole', archive_name: 'Album', destination_name: 'New disk', folder_name: 'Album' };

  it('finds the restore that began before the page was loaded, follows it, and starts nothing', async () => {
    const s = scripted({ 'restore.last': [{ last }], 'copy.status': [status('copying'), status('committed', 'whole')] });
    const flow = new RestoreFlow();
    await flow.recall(s.client);
    expect([flow.running, flow.locked, flow.begun?.archive_name, flow.begun?.place.name, flow.begun?.record_named]).toEqual([true, true, 'Album', 'New disk', null]);
    await flow.recall(s.client); // once for each page load
    await flow.poll(s.client);
    expect([flow.running, flow.status?.restored?.answer]).toEqual([false, 'whole']);
    expect(s.names()).toEqual(['restore.last', 'copy.status', 'copy.status']);
    flow.choose('archive', { node_id: 'nd_archive', name: 'Album' });
    expect(flow.begun).toBeNull();
    await flow.recall(s.client); // what the owner put away does not come back by itself
    expect(s.names()).toHaveLength(3);
  });

  it('says so when an earlier restore cannot be read, and asks again the next time', async () => {
    const s = scripted({ 'restore.last': [failure('internal_error'), { last: null }] });
    const flow = new RestoreFlow();
    await flow.recall(s.client);
    expect(flow.problem).toContain('Whether an earlier restore is still open could not be read.');
    expect([flow.begun, flow.locked]).toEqual([null, false]);
    await flow.recall(s.client);
    expect(s.names()).toEqual(['restore.last', 'restore.last']);
    expect(flow.begun).toBeNull();
  });

  it('nothing is chosen while an earlier restore is looked up, and leaving the view does not lose it', async () => {
    let answer!: (v: unknown) => void;
    const s = scripted({ 'copy.status': [status('copying')] });
    const flow = new RestoreFlow();
    const looking = flow.recall({ call: async (c: string) => ({ result: await (c === 'restore.last' ? new Promise((r) => { answer = r; }) : s.call(c).then((r) => r.result)) }) } as unknown as Client);
    expect(flow.choose('archive', { node_id: 'nd_archive', name: 'Other' })).toBe(false);
    await flow.poll(s.client); // there is nothing to look at yet
    flow.leave();
    answer({ last });
    await looking;
    expect([flow.running, flow.begun?.archive_name, flow.archive]).toEqual([true, 'Album', null]);
    expect(s.names()).toEqual(['copy.status']);
  });

  it('an earlier restore that still waits for its turn is waited for, and told only when it can no longer start', async () => {
    const s = scripted({ 'restore.last': [{ last }], 'copy.status': [status('approved'), status('approved'), status('approved')] });
    const flow = new RestoreFlow();
    await flow.recall(s.client);
    expect([flow.uncertain, flow.locked, flow.notice]).toEqual([true, true, '']);
    await flow.poll(s.client);
    expect([flow.uncertain, flow.locked]).toEqual([true, true]);
    vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 71_000);
    await flow.poll(s.client);
    expect([flow.begun, flow.locked, flow.notice]).toEqual([null, false, 'The restore did not start. Nothing was written.']);
    expect(s.names()).not.toContain('copy.start');
  });

  it('an earlier restore that cannot be looked at is not said to run, and does not keep the owner from another', async () => {
    const s = scripted({ 'restore.last': [{ last }], 'copy.status': [failure('internal_error'), status('committed', 'whole')] });
    const flow = new RestoreFlow();
    await flow.recall(s.client);
    expect([flow.running, flow.locked, flow.blind, flow.status]).toEqual([false, false, true, null]);
    await flow.again(s.client);
    expect([flow.status?.restored?.answer, flow.blind, flow.problem]).toEqual(['whole', false, '']);
    expect(flow.choose('archive', { node_id: 'nd_archive', name: 'Other' })).toBe(true);
    expect(flow.begun).toBeNull();
  });

  it('a start that is refused because the archive changed drops what the check had said', async () => {
    const s = scripted({ 'copy.start': [failure('invalid_request', 'record_does_not_fit')] });
    const flow = await checked(s);
    await flow.ask(s.client, 'still_good');
    await flow.yes(s.client);
    expect([flow.check, flow.begun, flow.problem]).toEqual([null, null, '']);
    expect(flow.notice).toBe('The archive changed after it was checked. Check it again.');
  });
});
