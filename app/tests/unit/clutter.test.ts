import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { ScriptTarget, transpileModule } from 'typescript';
import { Client, LoomwardError } from '../../src/lib/transport/client';
import { createMockTransport } from '../../src/lib/transport/mock';
import type { DeveloperClutterReport } from '../../src/lib/contracts.gen';
import { allocatedText, countText, KIND_WORDS, outcome, PROVIDER_WORDS, sizeText, TOPIC_WORDS } from '../../src/views/clutter/model';
import { evidence, placeText, totalsText, VERDICT_WORDS, worktreeOutcome } from '../../src/views/clutter/worktrees';
import type { WorktreeEntry, WorktreeReport } from '../../src/lib/contracts.gen';

const now = () => new Date('2026-10-17T12:00:00Z');
const client = () => new Client(createMockTransport({ now }));

async function rootIds(c: Client): Promise<string[]> {
  return (await c.call('roots.list', {})).result.roots.filter((r) => r.grant_state === 'active').map((r) => r.root_id);
}

describe('developer clutter model', () => {
  it('shows an unknown size as unknown, never zero, and says why there is no on-disk size', async () => {
    const c = client();
    const [first] = await rootIds(c);
    const { result } = await c.call('clutter.developer', { root_id: first!, limit: 50 });
    const [known, unknown] = result.candidates;
    expect(sizeText(known!)).toBe('2.00 GiB');
    expect(allocatedText(known!)).toBe('2.00 GiB on disk');
    expect(sizeText(unknown!)).toBe('unknown');
    expect(allocatedText(unknown!)).toBe('on-disk size unknown');
  });

  it('has a word for every kind, provider and not-assessed topic in the contract', () => {
    expect(Object.keys(KIND_WORDS).sort()).toEqual(['build_cache', 'build_output', 'bytecode_cache', 'dependency_install', 'environment']);
    expect(Object.keys(PROVIDER_WORDS).sort()).toEqual(['cargo', 'dotnet', 'gradle', 'npm', 'python']);
    expect(Object.keys(TOPIC_WORDS).sort()).toEqual(['model_host_lifecycle', 'regeneration_cost', 'stale_worktrees']);
  });

  it('never reads an empty answer as clean when the search ran out of budget or the scan was partial', () => {
    const base = { candidates: [], partial: false, truncated: false, budget_hit: false } as unknown as DeveloperClutterReport;
    expect(outcome(base)).toBe('none');
    expect(outcome({ ...base, partial: true })).toBe('none-partial');
    expect(outcome({ ...base, partial: true, budget_hit: true })).toBe('budget');
    expect(countText({ ...base, candidates: [1] as never })).toBe('1 folder');
    expect(countText({ ...base, candidates: [1, 2] as never, truncated: true })).toBe('2+ folders');
  });
});

describe('mock clutter transport', () => {
  it('lists candidates largest known size first, anchors each and names what is not assessed', async () => {
    const c = client();
    const [first] = await rootIds(c);
    const { result } = await c.call('clutter.developer', { root_id: first!, limit: 50 });
    expect(result.root_id).toBe(first);
    expect(result.candidates.map((x) => x.name)).toEqual(['target', 'node_modules']);
    expect(result.candidates.every((x) => x.anchor_name && x.regeneration_cost === 'unknown')).toBe(true);
    expect(result.not_assessed.map((n) => n.topic)).toEqual(['regeneration_cost', 'model_host_lifecycle', 'stale_worktrees']);
    const one = (await c.call('clutter.developer', { root_id: first!, limit: 1 })).result;
    expect(one.candidates).toHaveLength(1);
    expect(one.truncated).toBe(true);
  });

  it('answers a partial empty list for a root with no evidence and budget_hit for the hostile root, never a clean empty', async () => {
    const c = client();
    const ids = await rootIds(c);
    const other = (await c.call('clutter.developer', { root_id: ids[1]!, limit: 50 })).result;
    expect(other.candidates).toEqual([]);
    expect(other.partial).toBe(true);
    expect(other.budget_hit).toBe(false);
    const budget = (await c.call('clutter.developer', { root_id: 'rt_mock_9', limit: 50 })).result;
    expect(budget.budget_hit).toBe(true);
    expect(budget.candidates).toEqual([]);
    expect(budget.budget_note).toContain('says nothing');
  });

  it('refuses an unknown root and out-of-range or extra fields', async () => {
    const c = client();
    const [first] = await rootIds(c);
    await expect(c.call('clutter.developer', { root_id: 'rt_nope', limit: 5 })).rejects.toMatchObject({ code: 'not_found' });
    for (const bad of [{ root_id: first!, limit: 0 }, { root_id: first!, limit: 201 }, { root_id: first!, limit: 5, extra: 1 }]) {
      await expect(c.call('clutter.developer', bad as never)).rejects.toBeInstanceOf(LoomwardError);
    }
  });
});

// Request state runs directly here; the browser leg covers the rendered view.
describe('developer clutter view', () => {
  const source = readFileSync(new URL('../../src/views/clutter/View.svelte', import.meta.url), 'utf8');

  // Execute the view's actual read function without adding a DOM dependency to the Node test suite.
  function reader(call: (command: string, payload: unknown) => Promise<unknown>) {
    const read = source.slice(source.indexOf('  async function read('), source.indexOf('\n  /** The roots, then the report.'));
    return new Function('session', `
      let report = null, loading = true, error = '', generation = 0;
      ${transpileModule(read, { compilerOptions: { target: ScriptTarget.ES2022 } }).outputText}
      return { read, state: () => ({ report, loading, error }) };
    `)({ client: { call }, handle: String }) as {
      read: (id: string) => Promise<void>;
      state: () => { report: DeveloperClutterReport | null; loading: boolean; error: string };
    };
  }

  it('clears the previous root report while the next root read is pending', async () => {
    const first = { root_id: 'rt_first' } as DeveloperClutterReport;
    const second = { root_id: 'rt_second' } as DeveloperClutterReport;
    let finish!: (reply: { result: DeveloperClutterReport }) => void;
    const pending = new Promise<{ result: DeveloperClutterReport }>((resolve) => { finish = resolve; });
    const view = reader(async (_command, payload) =>
      (payload as { root_id: string }).root_id === 'rt_first' ? { result: first } : pending);
    await view.read('rt_first');
    expect(view.state().report).toEqual(first);
    const reading = view.read('rt_second');
    try {
      expect(view.state().loading).toBe(true);
      expect(view.state().report).toBeNull();
    } finally {
      finish({ result: second });
      await reading;
    }
    expect(view.state().report).toEqual(second);
    expect(view.state().loading).toBe(false);
  });

  it('ends the initial loading state when no usable root was selected', async () => {
    let calls = 0;
    const view = reader(async () => { calls++; throw new Error('no root should be read'); });
    await view.read('');
    expect(view.state()).toEqual({ report: null, loading: false, error: '' });
    expect(calls).toBe(0);
  });

  it('offers no action on a folder: only a root choice and a read-again button', () => {
    expect(source.match(/<button/g)).toHaveLength(1);
    expect(source).toContain('Look again');
    expect(source).not.toMatch(/delete|remove now|clean up|free up|reclaim/i);
    expect(source).toContain('You could remove these; Loomward will not.');
  });

  it('drops a reply superseded by a newer read, and treats a budget hit as its own state', () => {
    expect(source).toContain('const mine = ++generation;');
    expect(source).toContain("if (mine === generation) { report = result; error = ''; }");
    expect(source).toContain("shape === 'budget'");
  });

  it('shows rebuild cost as not assessed rather than a value', () => {
    expect(source).toContain('Rebuild cost: not assessed yet.');
    expect(source).toContain('Not assessed yet');
  });

  it('distinguishes mid-scan ordering from retained ordering when watcher data is stale', () => {
    expect(source).toContain('Candidate folders; current sizes may be unknown.');
    expect(source).toContain('While a scan is running, sizes are unknown and folders have no size ranking.');
    expect(source).toContain('When watcher data is stale, sizes are unknown and the recorded order is retained.');
    expect(source).not.toContain('in recorded size order');
    expect(source).not.toContain('Only the largest');
  });

  it('renders sizes per candidate without computing or displaying a cross-provider total', async () => {
    const c = client();
    const [first] = await rootIds(c);
    const { result } = await c.call('clutter.developer', { root_id: first!, limit: 50 });
    expect(Object.keys(result).sort()).toEqual([
      'budget_hit', 'budget_note', 'candidates', 'generation', 'not_assessed',
      'partial', 'root_id', 'rules_version', 'truncated',
    ]);
    expect(source).toContain('{sizeText(c)}');
    expect(source).toContain('{allocatedText(c)}');
    expect(source).not.toMatch(/<tfoot|\.reduce\s*\(|\b(?:grand_total|total_bytes|total_logical_bytes|total_allocated_bytes)\b/i);
    expect(source).not.toMatch(/\b(?:grand|combined) total\s*[:{]/i);
  });
});

describe('worktrees (LW-160)', () => {
  it('has a word for every verdict and says unknown, never "no", for what was not read', async () => {
    expect(Object.keys(VERDICT_WORDS).sort()).toEqual(['keep', 'retire_candidate', 'review', 'unknown']);
    const c = client();
    const [first] = await rootIds(c);
    const { result } = await c.call('worktrees.report', { root_id: first! });
    const [primary, finished, busy, outside] = result.repos[0]!.worktrees as [WorktreeEntry, WorktreeEntry, WorktreeEntry, WorktreeEntry];
    expect(evidence(primary)).toEqual(['the main checkout']);
    expect(evidence(finished)).toEqual(['idle 12 days', 'pushed', 'merged', 'no changes']);
    expect(evidence(busy)).toEqual(['changed today', 'not pushed', 'not merged', 'has changes']);
    expect(evidence(outside)).toEqual(['outside the granted folder: not read']);
    expect(placeText(outside)).toBe('Outside this folder');
    const unread = { ...finished, idle_days: null, pushed: null, merged_into_default: null, dirty: null };
    expect(evidence(unread)).toEqual(['idle time unknown', 'push state unknown', 'merge state unknown', 'changes unknown']);
    expect(totalsText(result)).toBe('4 worktrees, 1 looking finished, 1 unknown');
    expect(finished.owner_step).toContain('worktree remove');
    expect(finished.owner_step).not.toContain('--force');
  });

  it('never reads an empty or failed report as clean', async () => {
    const c = client();
    const ids = await rootIds(c);
    const empty = (await c.call('worktrees.report', { root_id: ids[1]! })).result;
    expect(worktreeOutcome(empty)).toBe('none');
    const spent = (await c.call('worktrees.report', { root_id: 'rt_mock_9' })).result;
    expect(spent.budget_hit).toBe(true);
    expect(worktreeOutcome(spent)).toBe('errors-only');
    expect(worktreeOutcome({ ...empty, budget_hit: true, repos_truncated: true })).toBe('errors-only');
    const mixed = { repos: [{ error: 'x' }, { error: null }] } as unknown as WorktreeReport;
    expect(worktreeOutcome(mixed)).toBe('list');
  });

  it('refuses an unknown root and a payload with more than root_id', async () => {
    const c = client();
    await expect(c.call('worktrees.report', { root_id: 'rt_nowhere' })).rejects.toMatchObject({ code: 'not_found' });
    await expect(c.call('worktrees.report', { root_id: 'rt_nowhere', limit: 5 } as never)).rejects.toMatchObject({ code: 'invalid_request' });
  });
});
