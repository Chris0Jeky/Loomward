import receiptFixture from '../../../contracts/v3/examples/dtos/copy-receipt.json';
import publishedFixture from '../../../contracts/v3/examples/dtos/copy-receipt-published-unverified.json';
import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { CopyFlow, refusalReason, receiptText } from '../../src/lib/stores/copy.svelte';
import { Client, LoomwardError } from '../../src/lib/transport/client';
import { createMockTransport } from '../../src/lib/transport/mock';
import type { CopyPreview, CopyStatus } from '../../src/lib/contracts.gen';
import { session } from '../../src/lib/stores/session.svelte';
import type { EventEnvelope } from '../../src/lib/contracts.gen';

const engine = (epoch: string) => (session as unknown as { onEvent(e: EventEnvelope): void }).onEvent({ protocol: 'loomward/3', event: 'stream.hello', epoch, seq: 0, at: '2026-10-01T00:00:00Z', catalog_rev: null, state_rev: null, data: { epoch } });
afterEach(() => { (session as unknown as { streamEpoch: string | null }).streamEpoch = null; });

const digest = `sha256:${'a'.repeat(64)}`;
const manifest: CopyPreview = {
  operation_id: 'cp_demo', state: 'draft', digest, folder_name: 'Synthetic copy',
  files: 2, folders: 1, bytes: '2048', space_needed: '4096', space_reserve: '1073741824',
  same_volume: true, explicit_acl_items: 1, hard_link_names: 0, refusals: [], refusal_count: 0,
};
const status = (state: CopyStatus['state']): CopyStatus => ({
  operation_id: manifest.operation_id, digest, state, items_total: 3,
  items_verified: state === 'committed' ? 3 : 0, staging_folder: null, leftover_staging_folders: [], refusal: null,
  unjournaled_items: [], unjournaled_item_count: 0,
});
function scripted() {
  const call = vi.fn(async (command: string) => {
    if (command === 'copy.preview') return { result: structuredClone(manifest) };
    if (command === 'copy.approve') return { result: {
      operation_id: manifest.operation_id, digest, approved_at: '2026-10-17T00:00:00Z',
      expires_at: '2099-10-17T00:30:00Z',
    } };
    return { result: status(command === 'copy.start' ? 'copying' : command === 'copy.status' ? 'committed' : 'cancelled') };
  });
  return { call, client: { call } as unknown as Client };
}
function selected() {
  const flow = new CopyFlow();
  flow.select([{ node_id: 'nd_source', name: '<source>\u202e' }]);
  flow.destination({ node_id: 'nd_parent', name: 'Synthetic destination' });
  return flow;
}

describe('copy UI lifecycle (scripted transport only; no file effects)', () => {
  it('requires a preview, explicit approval, then a separate start bound to the same digest', async () => {
    const f = selected(), { call, client } = scripted();
    await f.start(client);
    expect(call).not.toHaveBeenCalled();
    await f.review(client);
    expect(call).toHaveBeenLastCalledWith('copy.preview', { sources: ['nd_source'], destination_node_id: 'nd_parent' }, { deadlineMs: 60_000 });
    expect(f.canApprove).toBe(true);
    await f.start(client);
    expect(call).toHaveBeenCalledTimes(1);
    await f.approve(client);
    expect(call).toHaveBeenLastCalledWith('copy.approve', { operation_id: 'cp_demo', digest }, { deadlineMs: 60_000 });
    expect(f.canStart).toBe(true);
    await f.start(client);
    expect(call).toHaveBeenLastCalledWith('copy.start', { operation_id: 'cp_demo', digest }, { deadlineMs: 60_000 });
    expect(f.approval).toBeNull();
    expect(f.status?.state).toBe('copying');
    expect(f.canCancel).toBe(true);
    await f.refresh(client);
    expect(f.status?.state).toBe('committed');
    expect(f.canCancel).toBe(false);
  });

  it('visibly invalidates approval when destination or sources change, and rebuilds the manifest', async () => {
    const f = selected(), { client } = scripted();
    await f.review(client); await f.approve(client);
    f.destination({ node_id: 'nd_other', name: 'Other destination' });
    expect(f.preview).toBeNull(); expect(f.approval).toBeNull();
    expect(f.notice).toContain('Approval invalidated');
    await f.review(client); await f.approve(client);
    f.select([{ node_id: 'nd_other_source', name: 'Other source' }]);
    expect(f.canStart).toBe(false); expect(f.notice).toContain('Approval invalidated');
  });

  it('drops a delayed preview after selection changes', async () => {
    const f = selected();
    let reply!: (r: { result: CopyPreview }) => void;
    const client = { call: () => new Promise(resolve => { reply = resolve; }) } as unknown as Client;
    const pending = f.review(client);
    f.select([{ node_id: 'nd_new', name: 'New source' }]);
    reply({ result: manifest }); await pending;
    expect(f.preview).toBeNull(); expect(f.busy).toBe(false);
  });

  it('keeps the existing mock gate honest and exposes its code and reason', async () => {
    const f = selected();
    await f.review(new Client(createMockTransport()));
    expect(f.gated).toBe(true);
    expect(f.problem).toContain('copy_effect_gated');
    expect(f.preview).toBeNull(); expect(f.canApprove).toBe(false);
  });

  it('never approves a refused or incompletely reported manifest', async () => {
    const f = selected(), { client, call } = scripted();
    call.mockResolvedValueOnce({ result: { ...manifest, refusal_count: 2, refusals: [{ code: 'cloud_placeholder', node_id: 'nd_source' }] } });
    await f.review(client); await f.approve(client);
    expect(call).toHaveBeenCalledTimes(1); expect(f.canApprove).toBe(false);
    expect(refusalReason('cloud_placeholder')).toContain('download');
    expect(refusalReason('source_changed')).toContain('new preview');
    expect(refusalReason('destination_changed')).toContain('Nothing was written');
  });

  it('rejects approval for a different digest or operation and expired approval', async () => {
    for (const extra of [{ digest: 'sha256:other' }, { operation_id: 'cp_other' }, { expires_at: '2000-01-01T00:00:00Z' }]) {
      const f = selected(), { client, call } = scripted();
      await f.review(client);
      call.mockResolvedValueOnce({ result: { operation_id: 'cp_demo', digest, approved_at: '2000-01-01T00:00:00Z', expires_at: '2099-01-01T00:00:00Z', ...extra } } as never);
      await f.approve(client);
      expect(f.canStart).toBe(false); expect(f.problem).not.toBe('');
    }
  });

  it('explains a destination ACL refusal without offering resume or claiming no writes', async () => {
    const f = selected(), { client, call } = scripted();
    await f.review(client); await f.approve(client);
    call.mockResolvedValueOnce({ result: {
      ...status('needs_attention'),
      refusal: { code: 'destination_acl_not_inherited', node_id: null },
    } } as never);
    await f.start(client);
    expect(f.status?.state).toBe('needs_attention');
    expect(f.canApprove).toBe(false);
    expect(f.canStart).toBe(false);
    expect(f.canCancel).toBe(false);
    expect(f.canAbandon).toBe(true);
    const explanation = refusalReason(f.status!.refusal!.code);
    expect(explanation).toMatch(/inherited/i);
    expect(explanation).toMatch(/staging.*kept/i);
    expect(explanation).toMatch(/new preview/i);
    expect(explanation).not.toMatch(/nothing was written/i);
  });

  it('stops offering cancellation during publish and never calls cancel then', async () => {
    const f = selected(), { client, call } = scripted();
    await f.review(client); await f.approve(client);
    call.mockResolvedValueOnce({ result: status('publishing') } as never);
    await f.start(client); await f.cancel(client);
    expect(f.canCancel).toBe(false); expect(call).toHaveBeenCalledTimes(3);
    expect(f.select([])).toBe(false);
  });

  it('keeps a destination ACL refusal historical after abandonment removes staging', async () => {
    const f = selected(), { client, call } = scripted();
    await f.review(client); await f.approve(client);
    const refusal = { code: 'destination_acl_not_inherited', node_id: null };
    call.mockResolvedValueOnce({ result: { ...status('needs_attention'), refusal } } as never);
    await f.start(client);
    call.mockResolvedValueOnce({ result: { ...status('cancelled'), refusal, staging_folder: null } } as never);
    await f.abandon(client);
    expect(call).toHaveBeenLastCalledWith('copy.abandon', { operation_id: 'cp_demo' }, { deadlineMs: 60_000 });
    expect(f.status?.state).toBe('cancelled');
    expect(f.status?.staging_folder).toBeNull();
    expect(f.canAbandon).toBe(false);
    const explanation = refusalReason(f.status!.refusal!.code);
    expect(explanation).toMatch(/was kept when/i);
    expect(explanation).toMatch(/new preview/i);
    expect(explanation).not.toMatch(/staging is kept|abandon this operation/i);
  });

  it('cancels or abandons only the current operation, retaining the returned outcome', async () => {
    const f = selected(), { client, call } = scripted();
    await f.review(client); await f.approve(client); await f.start(client);
    await f.cancel(client);
    expect(call).toHaveBeenLastCalledWith('copy.cancel', { operation_id: 'cp_demo' }, { deadlineMs: 60_000 });
    expect(f.status?.state).toBe('cancelled');
    await f.review(client); await f.abandon(client);
    expect(call).toHaveBeenLastCalledWith('copy.abandon', { operation_id: 'cp_demo' }, { deadlineMs: 60_000 });
  });

  const refusedBy = (code: string, reason: string | null = null) =>
    new LoomwardError({ code, message: code, retryable: false, detail: reason ? { reason } : null } as never);

  it('frees the page after a refused start: the engine says nothing started', async () => {
    const f = selected(), { client, call } = scripted();
    await f.review(client); await f.approve(client);
    call.mockRejectedValueOnce(refusedBy('permission_denied', 'source_changed')).mockResolvedValueOnce({ result: status('draft') } as never);
    await f.start(client);
    expect(call).toHaveBeenLastCalledWith('copy.status', { operation_id: 'cp_demo' });
    expect(f.locked).toBe(false); expect(f.uncertain).toBe(false); expect(f.canStart).toBe(false);
    expect(f.problem).toContain('source_changed');
    expect(f.notice).toMatch(/did not start and nothing was written/);
    expect(f.select([{ node_id: 'nd_new', name: 'New choice' }])).toBe(true);
  });

  it('never says that nothing was written after a start without an answer in time', async () => {
    for (const state of ['approved', 'draft'] as const) {
      const f = selected(), { client, call } = scripted();
      await f.review(client); await f.approve(client);
      call.mockRejectedValueOnce(refusedBy('deadline_exceeded')).mockResolvedValueOnce({ result: status(state) } as never);
      await f.start(client);
      expect(f.uncertain).toBe(true); expect(f.locked).toBe(true); expect(f.canApprove).toBe(false);
      expect(f.notice).not.toMatch(/nothing was written/); expect(f.notice).toMatch(/Refresh status/);
      call.mockResolvedValueOnce({ result: status('committed') } as never);
      await f.refresh(client);
      expect(f.status?.state).toBe('committed'); expect(f.uncertain).toBe(false);
    }
  });

  it('says that nothing was copied when the yes came too late', async () => {
    const f = selected(), { client, call } = scripted();
    await f.review(client);
    call.mockRejectedValueOnce(refusedBy('deadline_exceeded'));
    await f.approve(client);
    expect(f.problem).toMatch(/Nothing was copied/); expect(f.problem).not.toMatch(/deadline|outcome unknown/);
    expect(f.canStart).toBe(false);
  });

  it('shows what a copy came to when only the answer to its start was late', async () => {
    const f = selected(), { client, call } = scripted();
    await f.review(client); await f.approve(client);
    call.mockRejectedValueOnce(refusedBy('deadline_exceeded')).mockResolvedValueOnce({ result: status('committed') } as never);
    await f.start(client);
    expect(f.status?.state).toBe('committed'); expect(f.problem).toBe('');
    expect(f.notice).not.toMatch(/nothing was written|did not start/);
  });

  it('never tells the owner to delete something Loomward did not create', () => {
    expect(refusalReason('staging_name_taken')).toMatch(/keep it/);
    expect(refusalReason('staging_name_taken')).not.toMatch(/remove|delete/i);
  });

  it('keeps a refused start unknown when its status cannot be read', async () => {
    const f = selected(), { client, call } = scripted();
    await f.review(client); await f.approve(client);
    call.mockRejectedValueOnce(refusedBy('internal_error')).mockRejectedValueOnce(new Error('no reply'));
    await f.start(client);
    expect(f.locked).toBe(true); expect(f.uncertain).toBe(true); expect(f.problem).toContain('internal_error');
  });

  it('abandons a copy that never started, even one the engine has already dropped', async () => {
    const f = selected(), { client, call } = scripted();
    await f.review(client);
    call.mockRejectedValueOnce(refusedBy('permission_denied', 'copy_not_confirmed'));
    await f.approve(client);
    expect(f.canApprove).toBe(true); expect(f.canAbandon).toBe(true);
    call.mockRejectedValueOnce(refusedBy('not_found'));
    await f.abandon(client);
    expect(f.locked).toBe(false); expect(f.uncertain).toBe(false); expect(f.problem).toBe('');
    expect(f.preview).toBeNull(); expect(f.items).toHaveLength(1);
    expect(f.notice).toMatch(/never started; nothing was written/);
  });

  it('frees the page once an abandoned copy that was published is kept', async () => {
    const f = selected(), { client, call } = scripted();
    await f.review(client); await f.approve(client);
    call.mockResolvedValueOnce({ result: status('needs_attention') } as never);
    await f.start(client);
    expect(f.locked).toBe(true);
    call.mockResolvedValueOnce({ result: status('needs_attention') } as never);
    await f.abandon(client);
    expect(f.locked).toBe(false); expect(f.canAbandon).toBe(false);
    expect(f.notice).toMatch(/has not confirmed it/);
    await f.review(client);
    expect(f.canApprove).toBe(true);
  });

  it('lets a cancellation that did not finish be asked again', async () => {
    const f = selected(), { client, call } = scripted();
    await f.review(client); await f.approve(client); await f.start(client);
    call.mockResolvedValueOnce({ result: status('cancelling') } as never);
    await f.cancel(client);
    expect(f.locked).toBe(true); expect(f.canAbandon).toBe(true);
    await f.abandon(client);
    expect(f.status?.state).toBe('cancelled');
  });

  it('retains an uncertain start for status lookup without silently starting again', async () => {
    const f = selected(), { client, call } = scripted();
    await f.review(client); await f.approve(client);
    call.mockRejectedValueOnce(new Error('response lost'));
    await f.start(client); await f.start(client);
    expect(f.locked).toBe(true); expect(f.canStart).toBe(false);
    expect(f.canApprove).toBe(false);
    expect(call).toHaveBeenCalledTimes(3);
    await f.refresh(client);
    expect(f.status?.state).toBe('committed');
  });

  it('never continues a stopped copy: only abandonment and a new preview are offered (#526)', async () => {
    const f = selected(), { client, call } = scripted();
    await f.review(client); await f.approve(client);
    call.mockResolvedValueOnce({ result: { ...status('blocked'), refusal: { code: 'source_in_use', node_id: 'nd_source' } } } as never);
    await f.start(client);
    expect(f.canApprove).toBe(false); expect(f.canStart).toBe(false); expect(f.canAbandon).toBe(true);
    await f.approve(client); await f.start(client);
    expect(call).toHaveBeenCalledTimes(3); // preview, approve, start: nothing was asked again
    expect((call.mock.calls as unknown[][]).every(c => (c[2] as { deadlineMs?: number })?.deadlineMs === 60_000)).toBe(true);
    for (const code of ['staging_in_use', 'source_in_use', 'access_denied', 'insufficient_space', 'publish_in_use', 'staging_name_taken'] as const) {
      expect(refusalReason(code)).toContain('new preview'); expect(refusalReason(code)).not.toMatch(/resum/i);
    }
    call.mockResolvedValueOnce({ result: { ...status('needs_attention'), refusal: { code: 'source_changed', node_id: 'nd_source' } } } as never);
    await f.refresh(client);
    expect(f.canApprove).toBe(false); expect(f.canAbandon).toBe(true); expect(f.canCancel).toBe(false);
  });
  it.each([false, true])('allows local abandonment of a missing uncertain operation only after engine restart: %s', async (restarted) => {
    engine('engine_one');
    const f = selected(), { client, call } = scripted();
    f.observe(session.epoch);
    await f.review(client); await f.approve(client);
    call.mockRejectedValueOnce(new Error('start response lost'));
    await f.start(client);
    if (restarted) engine('engine_two');
    else engine('engine_one'); // a heartbeat is not a restart
    f.observe(session.epoch + (restarted ? 0 : 1)); // an unrelated invalidation is not a restart either
    call.mockRejectedValueOnce(new LoomwardError({ code: 'not_found', message: 'unknown copy operation', retryable: false, detail: null }));
    await f.refresh(client);
    expect(f.locked).toBe(true);
    expect(f.canAbandon).toBe(restarted);
    expect(f.canApprove).toBe(false);
    expect(f.canStart).toBe(false);
    expect(f.canCancel).toBe(false);
    await f.abandon(client);
    expect(call).toHaveBeenCalledTimes(4); // resetting a missing operation sends no mutation
    if (restarted) {
      expect(f.locked).toBe(false);
      expect(f.preview).toBeNull(); expect(f.status).toBeNull(); expect(f.approval).toBeNull();
      expect(f.items).toEqual([]); expect(f.parent).toBeNull();
      expect(f.notice).toContain('not verified');
      expect(f.select([{ node_id: 'nd_new', name: 'New selection' }])).toBe(true);
    } else {
      expect(f.uncertain).toBe(true);
      expect(f.problem).toContain('not_found');
    }
  });
  it('recovers after a confirmed restart even when the preview preceded the first stream hello', async () => {
    const f = selected(), { client, call } = scripted();
    await f.review(client); await f.approve(client);
    call.mockRejectedValueOnce(new Error('start response lost'));
    await f.start(client);
    engine('engine_one');
    engine('engine_two');
    call.mockRejectedValueOnce(new LoomwardError({ code: 'not_found', message: 'unknown copy operation', retryable: false, detail: null }));
    await f.refresh(client);
    expect(f.canAbandon).toBe(true);
    await f.abandon(client);
    expect(f.locked).toBe(false);
    expect(call).toHaveBeenCalledTimes(4);
  });

  it('invalidates consent after an engine refusal and reports unknown status honestly', async () => {
    const f = selected(), { client, call } = scripted();
    await f.review(client); await f.approve(client);
    call.mockRejectedValueOnce(new LoomwardError({ code: 'capability_unavailable', message: 'closed', retryable: false, detail: { reason: 'copy_effect_gated' } }));
    await f.start(client);
    expect(f.approval).toBeNull(); expect(f.gated).toBe(true);
    expect(f.status).toBeNull();
  });

  it('invalidates approval when observations change while the copy view is unmounted', async () => {
    const f = selected(), { client } = scripted();
    f.observe(1);
    await f.review(client); await f.approve(client);
    f.observe(2);
    expect(f.approval).toBeNull(); expect(f.preview).toBeNull();
    expect(f.notice).toContain('Observations changed');
  });

  it.each(['committed', 'cancelled'] as const)('keeps what a %s copy came to when its own new folder changes the observations', async (state) => {
    const f = selected(), { client, call } = scripted();
    f.observe(1);
    await f.review(client); await f.approve(client); await f.start(client);
    call.mockResolvedValueOnce({ result: status(state) });
    await f.refresh(client);
    const said = f.notice;
    f.observe(2);
    expect(f.status?.state).toBe(state); expect(f.preview?.operation_id).toBe('cp_demo');
    expect(f.notice).toBe(said); expect(f.canApprove).toBe(false); expect(f.canStart).toBe(false);
    f.select([{ node_id: 'nd_other', name: 'next' }]);
    expect(f.status).toBeNull();
  });

  it('drops an approval response after observations invalidate its preview', async () => {
    const f = selected(), { client, call } = scripted();
    await f.review(client);
    let reply!: (r: unknown) => void;
    call.mockImplementationOnce(() => new Promise(resolve => { reply = resolve as never; }) as never);
    const pending = f.approve(client);
    f.invalidateObservations();
    reply({ result: { operation_id: 'cp_demo', digest, expires_at: '2099-10-17T00:30:00Z' } });
    await pending;
    expect(f.approval).toBeNull(); expect(f.canStart).toBe(false);
  });

  it('rejects status for another operation and keeps the outcome unknown', async () => {
    const f = selected(), { client, call } = scripted();
    await f.review(client); await f.approve(client);
    call.mockResolvedValueOnce({ result: { ...status('committed'), operation_id: 'cp_other' } } as never);
    await f.start(client);
    expect(f.status).toBeNull(); expect(f.uncertain).toBe(true);
    expect(f.problem).toContain('does not match');
  });

  it('keeps a draft editable after a read-only status refresh', async () => {
    const f = selected(), { client, call } = scripted();
    await f.review(client);
    call.mockResolvedValueOnce({ result: status('draft') } as never);
    await f.refresh(client);
    expect(f.locked).toBe(false); expect(f.canApprove).toBe(true);
    expect(f.select([{ node_id: 'nd_new', name: 'New choice' }])).toBe(true);
    expect(f.preview).toBeNull();
  });

  it('drops a status reply that arrives after an observation change, without a mismatch error', async () => {
    const f = selected(), { client, call } = scripted();
    f.observe(1);
    await f.review(client);
    let reply!: (r: unknown) => void;
    call.mockImplementationOnce(() => new Promise(resolve => { reply = resolve as never; }) as never);
    const pending = f.refresh(client);
    f.observe(2);
    reply({ result: status('committed') });
    await pending;
    expect(f.preview).toBeNull(); expect(f.status).toBeNull();
    expect(f.problem).toBe(''); expect(f.uncertain).toBe(false); expect(f.busy).toBe(false);
  });

  it('drops a start reply that arrives after an observation change and keeps the outcome unknown', async () => {
    const f = selected(), { client, call } = scripted();
    f.observe(1);
    await f.review(client); await f.approve(client);
    let reply!: (r: unknown) => void;
    call.mockImplementationOnce(() => new Promise(resolve => { reply = resolve as never; }) as never);
    const pending = f.start(client);
    f.observe(2);
    reply({ result: status('copying') });
    await pending;
    expect(f.status).toBeNull(); expect(f.uncertain).toBe(true);
    expect(f.preview?.operation_id).toBe('cp_demo'); expect(f.problem).toBe('');
  });

  it('drops a cancel reply that arrives after an observation change, so no state is applied', async () => {
    const f = selected(), { client, call } = scripted();
    f.observe(1);
    await f.review(client); await f.approve(client); await f.start(client);
    let reply!: (r: unknown) => void;
    call.mockImplementationOnce(() => new Promise(resolve => { reply = resolve as never; }) as never);
    const pending = f.cancel(client);
    f.observe(2);
    reply({ result: status('cancelled') });
    await pending;
    expect(f.status?.state).toBe('copying'); expect(f.uncertain).toBe(true);
    expect(f.problem).toBe('');
  });

  it('drops a refused cancel that arrives after an observation change, error and problem text included', async () => {
    const f = selected(), { client, call } = scripted();
    f.observe(1);
    await f.review(client); await f.approve(client); await f.start(client);
    let fail!: (e: unknown) => void;
    call.mockImplementationOnce(() => new Promise((_, reject) => { fail = reject; }) as never);
    const pending = f.cancel(client);
    f.observe(2);
    fail(new LoomwardError({ code: 'capability_unavailable', message: 'closed', retryable: false, detail: { reason: 'copy_effect_gated' } }));
    await pending;
    expect(f.problem).toBe(''); expect(f.gated).toBe(false); expect(f.uncertain).toBe(true);
  });

  it('clears the last status when the engine refuses a cancel, instead of showing it as current', async () => {
    const f = selected(), { client, call } = scripted();
    await f.review(client); await f.approve(client); await f.start(client);
    expect(f.status?.state).toBe('copying');
    call.mockRejectedValueOnce(new LoomwardError({ code: 'capability_unavailable', message: 'closed', retryable: false, detail: { reason: 'copy_effect_gated' } }));
    await f.cancel(client);
    expect(f.status).toBeNull(); expect(f.gated).toBe(true); expect(f.uncertain).toBe(false);
    expect(f.canCancel).toBe(false); expect(f.notice).toContain('refused');
    expect(f.problem).toContain('copy_effect_gated');
  });

  it('clears a blocked status when the engine refuses an abandon', async () => {
    const f = selected(), { client, call } = scripted();
    await f.review(client); await f.approve(client);
    call.mockResolvedValueOnce({ result: { ...status('blocked'), refusal: { code: 'source_in_use', node_id: 'nd_source' } } } as never);
    await f.start(client);
    expect(f.canAbandon).toBe(true);
    call.mockRejectedValueOnce(new LoomwardError({ code: 'capability_unavailable', message: 'closed', retryable: false, detail: { reason: 'copy_effect_gated' } }));
    await f.abandon(client);
    expect(f.status).toBeNull(); expect(f.gated).toBe(true);
  });

  it('keeps the left-in-place staging folder and the leftover staging names a cancel reports, for the receipt', async () => {
    const f = selected(), { client, call } = scripted();
    await f.review(client); await f.approve(client); await f.start(client);
    call.mockResolvedValueOnce({ result: { ...status('cancelled'), staging_folder: '~lw-staging-cp_demo', leftover_staging_folders: ['~lw-staging-cp_old'] } } as never);
    await f.cancel(client);
    expect(f.status?.state).toBe('cancelled');
    expect(f.status?.staging_folder).toBe('~lw-staging-cp_demo');
    expect(f.status?.leftover_staging_folders).toEqual(['~lw-staging-cp_old']);
    expect(f.canCancel).toBe(false);
  });
});


describe('a start whose reply is dropped as stale stays recoverable', () => {
  async function staleStart(settle: (reply: (r: unknown) => void, fail: (e: unknown) => void) => void) {
    const f = selected(), { client, call } = scripted();
    f.observe(1);
    await f.review(client); await f.approve(client);
    let reply!: (r: unknown) => void, fail!: (e: unknown) => void;
    call.mockImplementationOnce(() => new Promise((resolve, reject) => { reply = resolve; fail = reject; }) as never);
    const pending = f.start(client);
    f.observe(2);
    settle(reply, fail);
    await pending;
    return { f, client };
  }
  it.each([
    ['replies', (reply: (r: unknown) => void) => reply({ result: status('copying') })],
    ['fails', (_: unknown, fail: (e: unknown) => void) => fail(new Error('connection lost'))],
  ])('Refresh status resolves the unknown outcome after the start %s', async (_, settle) => {
    const { f, client } = await staleStart(settle);
    expect(f.uncertain).toBe(true); // the outcome really is unknown until the engine is asked
    await f.refresh(client);
    expect(f.uncertain).toBe(false); expect(f.locked).toBe(false); expect(f.status?.state).toBe('committed');
  });
});

it('renders the same receipt fixture as service, CLI and agent JSON without promoting legacy counts', () => {
  for (const fixture of [receiptFixture, publishedFixture]) {
    const observed = { ...status('committed'), receipt: fixture.value as NonNullable<CopyStatus['receipt']> };
    expect(receiptText(observed)).toBe(fixture.value.explanation);
    expect(receiptText(observed)).not.toMatch(/durable/i);
    expect(receiptText(observed)).toContain('not power-loss tested on this disk');
  }
  expect(receiptText(status('committed'))).toMatch(/^Unverified:/);

});

it('the copy view displays the receipt rather than promoting the deprecated count', () => {
  const view = readFileSync(new URL('../../src/views/copy/View.svelte', import.meta.url), 'utf8');
  expect(view).toContain('{receiptText(copy.status)}');
  expect(view).not.toContain('copy.status.items_verified');
});
