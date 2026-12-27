import { describe, expect, it, vi } from 'vitest';
import { LeftoverFlow, whatHappened } from '../../src/lib/stores/copy.svelte';
import { Client, LoomwardError } from '../../src/lib/transport/client';
import type { CopyLeftover, CopyStatus } from '../../src/lib/contracts.gen';

const digest = `sha256:${'b'.repeat(64)}`;
const report: CopyLeftover = {
  operation_id: 'cp_demo', folder_name: '~lw-staging-demo', blocked: null, files: 2, folders: 1, bytes: '12',
  kept: [], kept_count: 0, may_go: true, digest,
};
const stopped: CopyStatus = {
  operation_id: 'cp_demo', digest: `sha256:${'a'.repeat(64)}`, state: 'cancelled', items_total: 3, items_verified: 1,
  staging_folder: '~lw-staging-demo', leftover_staging_folders: [], refusal: { code: 'source_in_use', node_id: null },
  unjournaled_items: [], unjournaled_item_count: 0,
};
const refused = (code: 'permission_denied' | 'not_found' | 'deadline_exceeded', reason?: string) =>
  new LoomwardError({ code, message: 'refused', retryable: false, detail: reason ? { reason } : null } as ConstructorParameters<typeof LoomwardError>[0]);
function scripted(answers: Record<string, unknown>) {
  const call = vi.fn(async (command: string) => {
    const answer = answers[command];
    if (answer instanceof Error) throw answer;
    return { result: structuredClone(answer) };
  });
  return { call, client: { call } as unknown as Client };
}

describe('the folder a stopped copy left (scripted transport only; no file effects)', () => {
  it('asks to remove only after a look, with the digest of that look, and once', async () => {
    const f = new LeftoverFlow();
    const { call, client } = scripted({ 'copy.leftover': report, 'copy.status': stopped, 'copy.tidy': { operation_id: 'cp_demo', outcome: 'removed' } });
    await f.tidy(client);
    expect(call).not.toHaveBeenCalled();
    await f.look(client);
    expect(call.mock.calls).toEqual([['copy.leftover', { operation_id: null }, { deadlineMs: 60_000 }], ['copy.status', { operation_id: 'cp_demo' }]]);
    await f.tidy(client);
    expect(call).toHaveBeenLastCalledWith('copy.tidy', { operation_id: 'cp_demo', digest }, { deadlineMs: 60_000 });
    expect(f.notice).toContain('was removed');
    await f.tidy(client);
    expect(call).toHaveBeenCalledTimes(3);
  });

  it('never asks about a folder with an entry in doubt', async () => {
    const f = new LeftoverFlow();
    const { call, client } = scripted({ 'copy.leftover': { ...report, may_go: false, kept: [{ name: 'x', bytes: '1', why: 'not_ours' }], kept_count: 1 }, 'copy.status': stopped });
    await f.look(client); await f.tidy(client);
    expect(call).toHaveBeenCalledTimes(2);
  });

  it.each([
    [refused('permission_denied', 'copy_not_confirmed'), 'notice', 'Nothing was removed'],
    [refused('deadline_exceeded'), 'problem', 'may still be going on'],
    [{ operation_id: 'cp_demo', outcome: 'nothing' }, 'notice', 'Nothing was removed'],
    [{ operation_id: 'cp_demo', outcome: 'part' }, 'notice', 'stopped'],
  ] as const)('says what an answer means and needs a new look (%#)', async (answer, where, text) => {
    const f = new LeftoverFlow();
    const { client } = scripted({ 'copy.leftover': report, 'copy.status': stopped, 'copy.tidy': answer });
    await f.look(client); await f.tidy(client);
    expect(f[where]).toContain(text);
    expect(f.seen).toBeNull();
  });

  it('ends an interrupted copy first, and says so when there is no folder', async () => {
    const f = new LeftoverFlow();
    const { call, client } = scripted({ 'copy.leftover': { ...report, blocked: 'not_stopped', may_go: false }, 'copy.status': stopped, 'copy.abandon': stopped });
    await f.look(client); await f.end(client);
    expect(call).toHaveBeenCalledWith('copy.abandon', { operation_id: 'cp_demo' }, { deadlineMs: 60_000 });
    await f.look(scripted({ 'copy.leftover': refused('not_found', 'copy_no_leftover') }).client);
    expect([f.problem, f.seen]).toEqual(['', null]);
    expect(f.notice).toContain('No stopped copy');
  });

  it('says first how far the copy came and why it stopped', () => {
    expect(whatHappened(stopped)).toMatch(/1 of 3 items.*Another program is writing to the source/);
    expect(whatHappened({ ...stopped, refusal: null })).not.toContain('reason');
  });
});
