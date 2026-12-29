import { readFileSync } from 'node:fs';
import ts from 'typescript';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Client, LoomwardError } from '../../src/lib/transport/client';
import { createTauriTransport } from '../../src/lib/transport/tauri';
import { Turns } from '../../src/lib/turns';
import { ReviewQueue } from '../../src/views/review/queue.svelte';
import { fallbackStep, onRefetchError, resolveTrail, STARTS_SLICE, startsOf } from '../../src/views/explorer/refetch';
import searchExample from '../../../contracts/v3/examples/commands/search.query.result.json';
import learningStatus from '../../../contracts/v3/examples/commands/learning.status.result.json';
import learningQueue from '../../../contracts/v3/examples/commands/learning.queue.result.json';
import alertReport from '../../../contracts/v3/examples/commands/alerts.list.result.json';
import proposal from '../../../contracts/v3/examples/commands/proposals.get.result.json';
import { Follow } from '../../src/lib/stores/follow';
import { formFrom, settingsFrom } from '../../src/views/alerts/model';
import { formatBytes, parseBytes } from '../../src/lib/format/bytes';
import { formatCount } from '../../src/lib/format/time';
import { isSound } from '../../src/views/tiers/plan';
import { collectionCoverage, searchableCollections, type CollectionCoverage } from '../../src/views/explorer/collection-search';
import type { Collection } from '../../src/lib/contracts.gen';
import { planFind } from '../../src/lib/search/find';
import { contextToSave } from '../../src/views/explorer/context';
import { reserveBytes, reserveDraft } from '../../src/views/tiers/reserve';
import rootList from '../../../contracts/v3/examples/commands/roots.list.result.json';
import type { Root } from '../../src/lib/contracts.gen';
import type { BackupEvidence } from '../../src/lib/contracts.gen';
import * as backupModel from '../../src/views/backups/model';
import backupList from '../../../contracts/v3/examples/commands/backups.list.result.json';

/** Run the real instance-script functions/effect without a DOM or canvas. State is supplied by
 * the test; imports and rendering are excluded, so deferred replies control the interleaving. */
function viewScript(view: string, state: Record<string, unknown>, effectContaining: string) {
  const source = readFileSync(new URL(`../../src/views/${view}/View.svelte`, import.meta.url), 'utf8');
  const script = source.match(/<script lang="ts">([\s\S]*?)<\/script>/)![1]!;
  const file = ts.createSourceFile('view.ts', script, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS);
  const functions: string[] = [], names: string[] = [], effects: string[] = [], follows: [string, string][] = [];
  for (const node of file.statements) {
    if (ts.isFunctionDeclaration(node) && node.name) {
      functions.push(node.getText(file));
      names.push(node.name.text);
    } else if (ts.isVariableStatement(node)) {
      for (const decl of node.declarationList.declarations) {
        if (ts.isIdentifier(decl.name) && !(decl.name.text in state)) {
          state[decl.name.text] = undefined;
          if (decl.initializer?.getText(file).startsWith('new Follow(')) follows.push([decl.name.text, decl.initializer.getText(file)]);
        }
      }
    } else if (ts.isExpressionStatement(node) && ts.isCallExpression(node.expression)
      && node.expression.expression.getText(file) === '$effect') {
      effects.push(node.expression.arguments[0]!.getText(file));
    }
  }
  const effect = effects.find(e => e.includes(effectContaining));
  if (!effect) throw new Error(`Missing ${view} effect containing ${effectContaining}`);
  const code = ts.transpileModule(`${functions.join('\n')}\nreturn { ${names.join(',')}, effect: (${effect}), evaluate: expression => eval(expression) };`, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.None },
  }).outputText;
  state.Follow = Follow;
  const made = new Function('state', `with (state) { return (() => { ${code} })(); }`)(state);
  for (const [name, text] of follows) state[name] = made.evaluate(ts.transpile(text, { target: ts.ScriptTarget.ES2022 }).replace(/;\s*$/, ''));
  return made as {
    show(append?: boolean): Promise<void>;
    commit(): boolean;
    clearSearch(): void;
    preset(text: string): void;
    loadStarts(recovery?: unknown, refreshOnly?: boolean): Promise<boolean>;
    effect(): void;
    reload(): Promise<void>;
    refresh(): Promise<void>;
    load(cursor?: string | null, restarted?: boolean): Promise<void>;
    loadSaved(id: string): Promise<void>;
    save(): Promise<void>;
    confirm(): Promise<void>;
    ask(pending: unknown): Promise<void>;
    cancel(): Promise<void>;
    reset(): void;
    stop(): void;
    refit(): Promise<void>;
    evaluate(expression: string): unknown;
  };
}

const untrack = <T>(fn: () => T) => fn();
const deferred = <T>() => {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((r, fail) => { resolve = r; reject = fail; });
  return { promise, resolve, reject };
};

function backups(call: ReturnType<typeof vi.fn>) {
  const state = {
    ...backupModel, untrack, tick: async () => {},
    session: { client: { call }, epoch: 0, connectionEpoch: 0, info: { adapter: 'tauri' }, datasetClass: 'personal', handle: vi.fn((e: Error) => e.message) },
    alive: true, generation: 0, knownConnection: -1, knownClient: null as unknown,
    evidence: structuredClone(backupList.evidence) as BackupEvidence[], volumes: [] as unknown[],
    loading: false, error: '', notice: '', label: 'synthetic-nas', snapshot: '1'.repeat(64),
    source: '', target: '', wanted: `fixture/ledger.ods sha256:${'a'.repeat(64)}`, integrity: true,
    importing: false, forgetting: '', updating: '', invalidField: '', heading: { focus: vi.fn() }, importHeading: { focus: vi.fn() },
    get desktop(): boolean { return this.session.info.adapter === 'tauri'; },
    get personal(): boolean { return this.session.datasetClass === 'personal'; },
    get busy(): boolean { return this.loading || this.importing || !!this.forgetting; },
    get parsed(): ReturnType<typeof backupModel.parseRequired> { return backupModel.parseRequired(this.wanted); },
    get formError(): string { return !backupModel.LABEL.test(this.label) ? 'Invalid label' : !backupModel.SNAPSHOT.test(this.snapshot) ? 'Invalid snapshot' : this.parsed.errors[0] ?? ''; },
  };
  const code = viewScript('backups', state, 'session.epoch') as ReturnType<typeof viewScript> & {
    importReceipt(): Promise<void>;
    forget(e: BackupEvidence): Promise<void>;
    beginUpdate(e: BackupEvidence): Promise<void>;
    newImport(): Promise<void>;
  };
  return { state, code };
}

describe('Backups session boundaries', () => {
  it('prefills exact stored values without a call, clears volume choices, and exits to a blank new import', async () => {
    const call = vi.fn();
    const { state, code } = backups(call);
    const record = state.evidence[0]!;
    const original = structuredClone(state.evidence);
    state.source = 'vo_previous_source'; state.target = 'vo_previous_target'; state.integrity = false;
    await code.beginUpdate(record);
    expect(state.label).toBe(record.repository_label);
    expect(state.updating).toBe(record.repository_label);
    expect(state.snapshot).toBe(record.snapshot_id);
    expect(state.parsed).toEqual({ required: record.required_versions, errors: [] });
    expect([state.source, state.target]).toEqual(['', '']);
    expect(state.integrity).toBe(true);
    expect(state.importHeading.focus).toHaveBeenCalledOnce();
    expect(state.evidence).toEqual(original);
    expect(call).not.toHaveBeenCalled();
    await code.newImport();
    expect([state.updating, state.label, state.snapshot, state.wanted, state.source, state.target]).toEqual(['', '', '', '', '', '']);
    expect(state.evidence).toEqual(original);
  });

  it('refuses a lossy prefill and preserves the existing form and evidence', async () => {
    const { state, code } = backups(vi.fn());
    const record = state.evidence[0]!;
    const before = [state.label, state.snapshot, state.wanted];
    await code.beginUpdate({ ...record, required_versions: [{ relative_name: ' leading.txt', version: `sha256:${'a'.repeat(64)}` }] });
    expect(state.error).toContain('without changing');
    expect([state.label, state.snapshot, state.wanted]).toEqual(before);
    expect(state.updating).toBe('');
    expect(state.session.client.call).not.toHaveBeenCalled();
  });

  it.each(['cancelled_by_user', 'refused', 'error'])('preserves existing evidence on %s and sends the fixed label with no path', async (outcome) => {
    const call = vi.fn(async () => {
      if (outcome === 'error') throw new Error('receipt transport failed');
      return { result: { outcome, refusal: outcome === 'refused' ? 'too_large' : null } };
    });
    const { state, code } = backups(call);
    const record = state.evidence[0]!;
    const original = structuredClone(state.evidence);
    await code.beginUpdate(record);
    state.label = 'other-valid-label'; // even a changed DOM binding must not redirect the replacement
    await code.importReceipt();
    expect(call).toHaveBeenCalledExactlyOnceWith('backups.import', {
      repository_label: record.repository_label, snapshot_id: record.snapshot_id, source_volume_id: null, target_volume_id: null,
      required: record.required_versions, integrity_check: true,
    }, { deadlineMs: 60000 });
    expect(state.evidence).toEqual(original);
    expect(state.importing).toBe(false);
    expect(state.updating).toBe(record.repository_label);
    if (outcome === 'cancelled_by_user') expect(state.notice).toContain('Nothing was stored');
    else expect(state.error).not.toBe('');
  });

  it.each(['loading', 'importing', 'forgetting'] as const)('blocks overlapping form and mutation actions while %s', async (pending) => {
    const { state, code } = backups(vi.fn());
    const before = [state.label, state.snapshot, state.wanted, state.updating];
    if (pending === 'forgetting') state.forgetting = 'be_pending'; else state[pending] = true;
    await code.beginUpdate(state.evidence[0]!);
    await code.newImport();
    await code.importReceipt();
    await code.forget(state.evidence[0]!);
    expect(state.session.client.call).not.toHaveBeenCalled();
    expect([state.label, state.snapshot, state.wanted, state.updating]).toEqual(before);
  });

  it.each(['http', 'synthetic'])('does not enter update or import in a %s session', async (mode) => {
    const { state, code } = backups(vi.fn());
    if (mode === 'http') state.session.info.adapter = 'http'; else state.session.datasetClass = 'synthetic';
    await code.beginUpdate(state.evidence[0]!);
    await code.importReceipt();
    expect(state.updating).toBe('');
    expect(state.session.client.call).not.toHaveBeenCalled();
  });

  it('keeps a draft on ordinary refresh but clears personal state when the connection changes', async () => {
    const never = deferred<unknown>();
    const { state, code } = backups(vi.fn(() => never.promise));
    state.knownClient = state.session.client; state.knownConnection = 0;
    await code.beginUpdate(state.evidence[0]!);
    const before = [state.label, state.snapshot, state.wanted, state.updating];
    state.session.epoch++;
    code.effect();
    expect([state.label, state.snapshot, state.wanted, state.updating]).toEqual(before);
    state.session.connectionEpoch++; state.session.epoch++;
    state.importing = true; state.forgetting = 'be_pending';
    code.effect();
    expect([state.label, state.snapshot, state.wanted, state.updating]).toEqual(['', '', '', '']);
    expect(state.evidence).toEqual([]);
    expect(state.volumes).toEqual([]);
    expect(state.importing).toBe(false);
    expect(state.forgetting).toBe('');
  });

  it('does not populate volumes from the previous connection', async () => {
    const reply = deferred<unknown>();
    const call = vi.fn(async (command: string) => command === 'volumes.list' ? reply.promise : { result: backupList });
    const { state, code } = backups(call);
    const loading = code.load();
    await Promise.resolve();
    expect(call).toHaveBeenCalledWith('volumes.list', {});
    state.session.connectionEpoch++;
    reply.resolve({ result: { volumes: [{ volume_id: 'vo_old' }] } });
    await loading;
    expect(state.volumes).toEqual([]);
  });

  it('ignores an import reply after the connection changes, even when the client object is reused', async () => {
    const reply = deferred<unknown>();
    const call = vi.fn(async (command: string) => command === 'backups.import' ? reply.promise : { result: command === 'backups.list' ? backupList : { volumes: [] } });
    const { state, code } = backups(call);
    const importing = code.importReceipt();
    expect(call).toHaveBeenCalledTimes(1);
    state.session.connectionEpoch++;
    reply.resolve({ result: { outcome: 'imported', evidence: backupList.evidence[0], refusal: null } });
    await importing;
    expect(call).toHaveBeenCalledTimes(1);
    expect(state.notice).toBe('');
    expect(state.session.handle).not.toHaveBeenCalled();
  });

  it.each(['backups.list', 'backups.import', 'backups.forget'])('ignores late %s errors after unmount or reconnect', async (command) => {
    const reply = deferred<unknown>();
    const { state, code } = backups(vi.fn(() => reply.promise));
    const pending = command === 'backups.list' ? code.load() : command === 'backups.import' ? code.importReceipt() : code.forget(state.evidence[0]!);
    state.session.connectionEpoch++; state.alive = false;
    reply.reject(new Error('old connection failed'));
    await pending;
    expect(state.error).toBe('');
    expect(state.notice).toBe('');
    expect(state.session.handle).not.toHaveBeenCalled();
    expect(state.session.client.call).toHaveBeenCalledTimes(1);
  });

  it('does not refetch or announce a late forget in a new connection', async () => {
    const reply = deferred<unknown>();
    const { state, code } = backups(vi.fn(() => reply.promise));
    const forgetting = code.forget(state.evidence[0]!);
    state.session.connectionEpoch++;
    reply.resolve({ result: {} });
    await forgetting;
    expect(state.session.client.call).toHaveBeenCalledTimes(1);
    expect(state.notice).toBe('');
    expect(state.heading.focus).not.toHaveBeenCalled();
  });
});

function review(call: (command: string, payload: unknown) => Promise<{ result: unknown }>) {
  const state = {
    session: { client: { call: async (command: string, payload: unknown) => ({ ...await call(command, payload), meta: { state_rev: '1' } }) }, epoch: 0, handle: (e: Error) => e.message },
    untrack, LoomwardError, alive: true, generation: 0,
    status: learningStatus as typeof learningStatus | null,
    review: new ReviewQueue(), handle: (e: Error) => e.message,
    error: '', pending: null, selected: 'nd_old', working: false, active: false, gated: false, job: null,
  };
  return { state, code: viewScript('review', state, 'session.epoch') };
}

const staleReview = () => new LoomwardError({ code: 'stale_generation', message: 'Catalogue or feedback changed during review.', retryable: true, detail: null });

describe('Learning review refresh after concurrent feedback', () => {
  it('restarts status and queue once from the top when feedback invalidates the queue', async () => {
    const fresh = { ...learningStatus, human_events: 2, model_id: null, calibrated: false, autonomy_allowed: false };
    let queues = 0;
    const call = vi.fn(async (command: string) => {
      if (command === 'learning.queue' && ++queues === 1) throw staleReview();
      return { result: command === 'learning.status' ? fresh : learningQueue };
    });
    const { state, code } = review(call);
    await code.load('old_cursor');
    expect(state.status).toEqual(fresh);
    expect(state.review.page).toEqual(learningQueue);
    expect(state.error).toBe('');
    expect(state.selected).toBe('');
    expect(call.mock.calls.map(args => args[0])).toEqual(['learning.status', 'learning.queue', 'learning.queue', 'learning.status']);
    expect((call.mock.calls.at(-2) as unknown as [string, { cursor: string | null }])[1].cursor).toBeNull();
  });

  it.each(['stale_generation', 'internal_error'] as const)('keeps %s failures honest and bounds retries', async code => {
    const failure = new LoomwardError({ code, message: 'Learning unavailable.', retryable: false, detail: null });
    const call = vi.fn(async (command: string) => {
      if (command === 'learning.queue') throw failure;
      return { result: learningStatus };
    });
    const { state, code: view } = review(call);
    await view.load();
    expect(state.status).toEqual(learningStatus);
    expect(state.review.page).toBeNull();
    expect(state.review.problem).toBe('Learning unavailable.');
    expect(call).toHaveBeenCalledTimes(code === 'stale_generation' ? 4 : 2);
  });

  it.each(['superseded', 'unmounted'])('does not retry a stale reply after the request is %s', async mode => {
    let reject!: (error: Error) => void;
    const response = new Promise<never>((_, fail) => { reject = fail; });
    const call = vi.fn(async (command: string) => command === 'learning.queue' ? response : { result: learningStatus });
    const { state, code } = review(call);
    const loading = code.load();
    if (mode === 'unmounted') state.alive = false;
    else state.generation++;
    state.review.clear();
    reject(staleReview());
    await loading;
    expect(call).toHaveBeenCalledTimes(2);
    expect(state.status).toBe(learningStatus);
    expect(state.error).toBe('');
  });
});

describe('Learning resources fail independently', () => {
  it('keeps current status and refit availability when the queue exceeds its file budget', async () => {
    const fresh = { ...learningStatus, gate: null, human_events: 10001 };
    const call = vi.fn(async (command: string) => {
      if (command === 'learning.queue') throw new LoomwardError({ code: 'resource_budget', message: 'Queue exceeds 10000 files.', retryable: false, detail: null });
      if (command === 'learning.refit' || command === 'jobs.get') return { result: { job: { job_id: 'job_refit', state: 'completed' } } };
      return { result: fresh };
    });
    const { state, code } = review(call);
    await code.load();
    expect(state.status).toEqual(fresh);
    expect(state.review.page).toBeNull();
    expect(state.review.problem).toContain('Queue exceeds');
    expect(call).toHaveBeenCalledTimes(2);
    await code.refit();
    expect(call).toHaveBeenCalledWith('learning.refit', {});
    expect(call).toHaveBeenCalledWith('jobs.get', { job_id: 'job_refit' });
  });

  it('invalidates status when its own read fails', async () => {
    const { state, code } = review(vi.fn(async (command: string) => {
      if (command === 'learning.status') throw new Error('Status unavailable');
      return { result: learningQueue };
    }));
    await code.load();
    expect(state.status).toBeNull();
    expect(code.evaluate('unread')).toBe('Status unavailable');
  });
});

describe('Saved tier scenario source', () => {
  it('opens a historical scenario while a tier change waits for candidates', async () => {
    const candidates = deferred<{ result: { groups: never[] } }>();
    const historical = { ...proposal, summary: { ...proposal.summary, source_volume_id: 'vol_a', status: 'stale' } };
    const volumes = [
      { volume_id: 'vol_a', source_eligible: false, declared_reserve_bytes: null },
      { volume_id: 'vol_b', source_eligible: true, declared_reserve_bytes: null },
    ];
    const call = vi.fn(async (command: string) => {
      if (command === 'volumes.declare_tier') return { result: {} };
      if (command === 'tiers.model') return { result: { volumes }, meta: { state_rev: '8' } };
      if (command === 'placement.candidates') return candidates.promise;
      if (command === 'proposals.get') return { result: historical };
      if (command === 'proposals.list') return { result: { proposals: [historical.summary] } };
      throw new Error(`Unexpected command: ${command}`);
    });
    const state = {
      session: { client: { call }, handle: (e: Error) => e.message }, untrack, reserveDraft,
      model: { volumes }, source: 'vol_b', src: volumes[1], volume: (id: string) => volumes.find(v => v.volume_id === id),
      reserves: {},
      modelStateRev: '7', modelTicket: 0, savedTicket: 0, proposalsTicket: 0, candTicket: 0, simTicket: 0,
      loading: false, declaring: false, reserving: false, simulating: false,
      savedDetail: null, savedError: '', saved: [historical.summary], outcomes: null,
      assume: {}, error: '', say: { say: vi.fn() },
    };
    const code = viewScript('tiers', state, 'session.epoch');
    const changing = code.evaluate("declareTier('vol_b', '2')");
    await vi.waitFor(() => expect(call).toHaveBeenCalledWith('placement.candidates', expect.anything()));
    expect(state.loading).toBe(true);
    expect(state.declaring).toBe(true);
    await code.loadSaved(historical.summary.proposal_id);
    expect(state.savedDetail).toEqual(historical);
    candidates.resolve({ result: { groups: [] } });
    await changing;
    expect(state.loading).toBe(false);
    expect(state.declaring).toBe(false);
    expect(state.savedDetail).toEqual(historical);
  });

  it('blocks saved reads throughout an uncertain reserve write and recovery', async () => {
    const reply = deferred<never>();
    const recovery = deferred<never>();
    const call = vi.fn((command: string) => {
      if (command === 'volumes.declare_reserve') return reply.promise;
      if (command === 'tiers.model') return recovery.promise;
      return Promise.resolve({ result: proposal });
    });
    const state = {
      session: { client: { call }, handle: (e: Error) => e.message }, untrack, reserveBytes, reserveDraft,
      modelStateRev: '7', reserves: { vo_target: { value: '60', unit: 'GiB' } },
      model: {}, modelTicket: 0, savedTicket: 0, proposalsTicket: 0, loading: false, declaring: false, reserving: false, simulating: false,
      outcomes: { old: true }, savedDetail: proposal, saved: [proposal.summary],
      error: '', say: { say: vi.fn() },
    };
    const code = viewScript('tiers', state, 'session.epoch');
    const changing = code.evaluate("declareReserve('vo_target')");
    await code.loadSaved(proposal.summary.proposal_id);
    expect(call).toHaveBeenCalledTimes(1);
    expect(state.savedDetail).toBeNull();
    reply.reject(new Error('Reply lost'));
    await vi.waitFor(() => expect(call).toHaveBeenCalledWith('tiers.model', {}));
    await code.loadSaved(proposal.summary.proposal_id);
    expect(call).toHaveBeenCalledTimes(2);
    recovery.reject(new Error('Recovery unavailable'));
    await changing;
    expect(state.reserving).toBe(false);
    expect(state.savedDetail).toBeNull();
  });

  it.each(['during submission', 'after failed recovery'])('drops a pre-reserve scenario list arriving %s', async arrival => {
    const list = deferred<{ result: { proposals: typeof proposal.summary[] } }>();
    const reply = deferred<never>();
    const call = vi.fn((command: string) => {
      if (command === 'proposals.list') return list.promise;
      if (command === 'volumes.declare_reserve') return reply.promise;
      return Promise.reject(new Error('Current preferences unavailable'));
    });
    const state = {
      session: { client: { call }, handle: (e: Error) => e.message }, untrack, reserveBytes, reserveDraft,
      modelStateRev: '7', reserves: { vo_target: { value: '60', unit: 'GiB' } },
      model: {}, modelTicket: 0, savedTicket: 0, proposalsTicket: 0, loading: false, declaring: false, reserving: false, simulating: false,
      outcomes: { old: true }, savedDetail: proposal, saved: [proposal.summary], savedError: '',
      error: '', say: { say: vi.fn() },
    };
    const code = viewScript('tiers', state, 'session.epoch');
    const listing = code.evaluate('loadProposals()');
    const changing = code.evaluate("declareReserve('vo_target')");
    if (arrival === 'after failed recovery') {
      reply.reject(new Error('Reply lost'));
      await changing;
    }
    list.resolve({ result: { proposals: [proposal.summary] } });
    await listing;
    expect(state.saved).toEqual([]);
    if (arrival === 'during submission') {
      reply.reject(new Error('Reply lost'));
      await changing;
    }
    expect(state.saved).toEqual([]);
    expect(state.modelStateRev).toBeNull();
  });

  it.each(['committed', 'deadline_exceeded', 'stale_generation'] as const)('hides old plans after a %s reserve outcome when the model refresh fails', async outcome => {
    const call = vi.fn(async (command: string) => {
      if (command === 'volumes.declare_reserve') {
        if (outcome !== 'committed') throw new LoomwardError({ code: outcome, message: outcome, retryable: false, detail: null });
        return { result: { reserve_bytes: '64424509440' } };
      }
      throw new Error('Current preferences unavailable');
    });
    const state = {
      session: { client: { call }, handle: (e: Error) => e.message }, untrack, reserveBytes, reserveDraft,
      modelStateRev: '7', reserves: { vo_target: { value: '60', unit: 'GiB' } },
      model: {}, modelTicket: 0, savedTicket: 0, proposalsTicket: 0, loading: false, declaring: false, reserving: false, simulating: false,
      outcomes: { old: true }, savedDetail: proposal, saved: [proposal.summary],
      error: '', say: { say: vi.fn() },
    };
    const code = viewScript('tiers', state, 'session.epoch');
    await code.evaluate("declareReserve('vo_target')");
    expect(state.savedDetail).toBeNull();
    expect(state.outcomes).toBeNull();
    expect(state.saved).toEqual([]);
    expect(state.modelStateRev).toBeNull();
    expect(state.error).toBe(outcome === 'committed' ? 'Current preferences unavailable' : outcome);
    expect(state.say.say).not.toHaveBeenCalledWith(expect.stringContaining('have been refreshed'));
    if (outcome === 'committed') expect(state.say.say).toHaveBeenCalledWith(expect.stringContaining('recorded'));
    else expect(state.say.say).not.toHaveBeenCalled();
  });

  it('labels a historical plan with its ineligible saved source while keeping the eligible selector', async () => {
    const historical = { ...proposal, summary: { ...proposal.summary, source_volume_id: 'vol_a', status: 'stale' } };
    const volumes = [
      { volume_id: 'vol_a', display_name: 'Synthetic A', source_eligible: false },
      { volume_id: 'vol_b', display_name: 'Synthetic B', source_eligible: true },
    ];
    const state = {
      session: { client: { call: vi.fn(async () => ({ result: historical })) }, handle: (e: Error) => e.message },
      untrack, savedTicket: 0, source: 'vol_b', savedDetail: null, savedError: '', assume: {},
      volume: (id: string) => volumes.find(v => v.volume_id === id),
      vname: (id: string) => volumes.find(v => v.volume_id === id)?.display_name ?? id,
      src: volumes[1], p: proposal.plan, formatBytes, say: { say: vi.fn() },
    };
    const code = viewScript('tiers', state, 'session.epoch');
    await code.loadSaved('saved_a');
    expect(state.source).toBe('vol_b');
    expect(state.savedDetail).toEqual(historical);
    const source = readFileSync(new URL('../../src/views/tiers/View.svelte', import.meta.url), 'utf8');
    const target = source.match(/<dt>Target free<\/dt><dd[^>]*>(.*?)<\/dd>/)![1]!;
    const label = target.replace(/\{([^{}]+)\}/g, (_, expression: string) => String(code.evaluate(expression)));
    expect(label).toBe(`${formatBytes(proposal.plan.target_free_bytes)} on Synthetic A`);
  });
});

describe('Tiers volume preference notifications', () => {
  function tiers() {
    const target = { volume_id: 'vo_target', display_name: 'Target', source_eligible: true, declared_reserve_bytes: '85899345920' };
    const historical = { ...proposal, summary: { ...proposal.summary, source_volume_id: 'vo_target', status: 'stale' } };
    const call = vi.fn(async (command: string) => ({
      result: command === 'tiers.model' ? { volumes: [{ ...target, declared_reserve_bytes: '64424509440' }] }
        : command === 'placement.candidates' ? { groups: [] }
        : command === 'proposals.list' ? { proposals: [historical.summary] } : historical,
      meta: { state_rev: '8' },
    }));
    const state = {
      session: { client: { call }, connectionEpoch: 1, handle: (e: Error) => e.message }, untrack, reserveDraft,
      model: { volumes: [target] }, modelStateRev: '7', reserves: { vo_target: reserveDraft('85899345920') },
      source: 'vo_target', src: target, assume: {}, savedDetail: proposal as typeof proposal | null, saved: [proposal.summary],
      outcomes: { old: true } as { old: boolean } | null, loading: false, declaring: false, simulating: false,
      modelTicket: 0, savedTicket: 0, proposalsTicket: 0, candTicket: 0, simTicket: 0, cands: null,
      preferenceEvent: undefined as { state_rev: string | null } | undefined,
      preferenceSavedId: null as string | null,
      preferenceNotice: '', error: '', savedError: '', say: { say: vi.fn() },
      volume: () => target,
    };
    return { state, call, historical, code: viewScript('tiers', state, 'session.epoch') };
  }

  it('refreshes another client’s reserve and open saved scenario while retaining an unsaved draft', async () => {
    const { state, call, historical, code } = tiers();
    state.reserves.vo_target.value = '75';
    code.evaluate("onVolumeEvent({ event: 'volumes.changed', state_rev: '8' })");
    await code.evaluate('refreshVolumePreferences()');
    expect(state.model.volumes[0]!.declared_reserve_bytes).toBe('64424509440');
    expect(state.modelStateRev).toBe('8');
    expect(state.reserves.vo_target).toEqual({ value: '75', unit: 'GiB' });
    expect(state.savedDetail).toEqual(historical);
    expect(state.outcomes).toBeNull();
    expect(state.preferenceNotice).toContain('unsaved');
    expect(call.mock.calls.every(([command]) => !command.startsWith('volumes.declare'))).toBe(true);
  });

  it('updates untouched drafts, defers notifications during a save, and reuses a model already covering the event', async () => {
    const { state, call, code } = tiers();
    state.declaring = true;
    code.evaluate("onVolumeEvent({ event: 'volumes.changed', state_rev: '8' })");
    await code.evaluate('refreshVolumePreferences()');
    expect(call).not.toHaveBeenCalled();
    state.declaring = false;
    await code.evaluate('refreshVolumePreferences()');
    expect(state.reserves.vo_target).toEqual({ value: '60', unit: 'GiB' });
    call.mockClear();
    code.evaluate("onVolumeEvent({ event: 'volumes.changed', state_rev: '8' })");
    await code.evaluate('refreshVolumePreferences()');
    expect(call.mock.calls.some(([command]) => command === 'tiers.model')).toBe(false);
    expect(call.mock.calls.every(([command]) => !command.startsWith('volumes.declare'))).toBe(true);
  });

  it.each(['client', 'connection'] as const)('hides stale results immediately and drops a refresh from a replaced %s', async changed => {
    const { state, call, code } = tiers();
    const pending = deferred<Awaited<ReturnType<typeof call>>>();
    call.mockImplementationOnce(() => pending.promise);
    code.evaluate("onVolumeEvent({ event: 'volumes.changed', state_rev: '8' })");
    expect(state.savedDetail).toBeNull();
    expect(state.outcomes).toBeNull();
    expect(state.saved).toEqual([]);
    const refresh = code.evaluate('refreshVolumePreferences()');
    if (changed === 'client') state.session.client = { call: vi.fn() };
    else state.session.connectionEpoch++;
    pending.resolve({ result: { volumes: [] }, meta: { state_rev: '8' } } as never);
    await refresh;
    expect(state.model.volumes).toHaveLength(1);
    expect(state.modelStateRev).toBe('7');
    expect(call).toHaveBeenCalledTimes(1);
    expect(state.savedDetail).toBeNull();
  });

  it('does not reopen the old scenario when the reader chooses a source during refresh', async () => {
    const { state, call, code } = tiers();
    const pending = deferred<Awaited<ReturnType<typeof call>>>();
    call.mockImplementationOnce(() => pending.promise);
    code.evaluate("onVolumeEvent({ event: 'volumes.changed', state_rev: '8' })");
    const refresh = code.evaluate('refreshVolumePreferences()');
    code.evaluate("choose('vo_target')");
    pending.resolve({ result: state.model, meta: { state_rev: '8' } } as never);
    await refresh;
    expect(state.savedDetail).toBeNull();
    expect(call.mock.calls.some(([command]) => command === 'proposals.get')).toBe(false);
  });

  it('withholds an old saved list after a preference event', async () => {
    const { state, call, code } = tiers();
    const pending = deferred<Awaited<ReturnType<typeof call>>>();
    call.mockImplementationOnce(() => pending.promise);
    const read = code.evaluate('loadProposals()');
    code.evaluate("onVolumeEvent({ event: 'volumes.changed', state_rev: '8' })");
    pending.resolve({ result: { proposals: [proposal.summary] }, meta: { state_rev: '7' } } as never);
    await read;
    expect(state.saved).toEqual([]);
  });

  it('invalidates outcomes republished by a pending simulation even when its later model read covered the event', async () => {
    const { state, code } = tiers();
    state.savedDetail = null;
    state.simulating = true;
    code.evaluate("onVolumeEvent({ event: 'volumes.changed', state_rev: '8' })");
    state.modelStateRev = '8'; // simulation refreshes the model after its earlier plans finish
    state.outcomes = { old: true };
    state.simulating = false;
    await code.evaluate('refreshVolumePreferences()');
    expect(state.outcomes).toBeNull();
  });

  it.each(['plan', 'list'] as const)('invalidates an older displayed %s when its event arrives after a newer model read', async displayed => {
    const { state, code } = tiers();
    state.savedDetail = null;
    if (displayed === 'list') state.outcomes = null;
    state.modelStateRev = '8';
    code.evaluate("onVolumeEvent({ event: 'volumes.changed', state_rev: '8' })");
    expect(state.outcomes).toBeNull();
    await code.evaluate('refreshVolumePreferences()');
    expect(state.saved[0]?.status).toBe('stale');
  });

  it('keeps the dirty reserve draft when a saved simulation rereads another client’s changed preference', async () => {
    const { state, call, code } = tiers();
    const pending = deferred<Awaited<ReturnType<typeof call>>>();
    const read = call.getMockImplementation()!;
    call.mockImplementation(command => command === 'placement.simulate' ? pending.promise : read(command));
    Object.assign(state.src, { capacity_bytes: '214748364800' });
    Object.assign(state, {
      parseBytes, formatBytes, formatCount, isSound, pct: 20, transferGiB: 60,
      relief: 'entry_allocation_whatif', save: true,
      HEAT: ['unknown_is_ineligible', 'mtime_proxy_whatif', 'assumed_only'].map(id => ({ id, label: id })),
    });
    state.savedDetail = null;
    state.reserves.vo_target.value = '75';
    const simulation = code.evaluate('simulate()');
    code.evaluate("onVolumeEvent({ event: 'volumes.changed', state_rev: '8' })");
    pending.resolve({ result: proposal.plan, meta: { state_rev: '7' } } as never);
    await simulation;
    await code.evaluate('refreshVolumePreferences()');
    expect(state.model.volumes[0]!.declared_reserve_bytes).toBe('64424509440');
    expect(state.modelStateRev).toBe('8');
    expect(state.reserves.vo_target).toEqual({ value: '75', unit: 'GiB' });
    expect(state.preferenceNotice).toContain('unsaved');
    expect(state.outcomes).toBeNull();
  });
});

function alerts() {
  const report = { ...alertReport, settings: { ...alertReport.settings, growth_bytes: String(10 * 1024 ** 3) }, defaults: { ...alertReport.defaults, growth_bytes: String(10 * 1024 ** 3) } };
  const call = vi.fn(async (command: string, settings?: unknown) => ({ result: command === 'alerts.configure' ? { ...report, settings } : report }));
  const refreshResult = {
    text: '',
    say: vi.fn((text: string) => { refreshResult.text = text; }),
    clear: vi.fn(() => { refreshResult.text = ''; }),
  };
  const state = {
    session: { client: { call }, epoch: 0, connectionEpoch: 0, state: 'connected', handle: vi.fn((e: Error) => e.message) },
    untrack, formFrom, settingsFrom, report: null as typeof alertReport | null,
    form: null as ReturnType<typeof formFrom> | null, generation: 0,
    loading: false, saving: false, error: '', unread: '', notice: '', invalidField: '', refreshResult,
    request: null as AbortController | null,
  };
  return { state, call, code: viewScript('alerts', state, 'session.epoch') };
}

describe('Alert threshold edits survive refresh', () => {
  it('offers a refresh control that reads checks without saving the draft', async () => {
    const { state, call, code } = alerts();
    await code.load();
    state.form!.growthGib = '20';
    state.form!.notifications = true;
    const draft = { ...state.form };
    call.mockClear();
    const source = readFileSync(new URL('../../src/views/alerts/View.svelte', import.meta.url), 'utf8');
    const handler = source.match(/onclick=\{([^}]+)\}>Refresh checks<\/button>/)?.[1];
    expect(handler, 'Alerts needs an explicit keyboard button to refresh the report').toBeDefined();
    (code.evaluate(`(${handler})`) as () => void)();
    await vi.waitFor(() => expect(call).toHaveBeenCalledTimes(1));
    await vi.waitFor(() => expect(state.loading).toBe(false));
    expect(call.mock.calls.map(args => args[0])).toEqual(['alerts.list']);
    expect(state.form).toEqual(draft);
    expect(state.report?.settings.notifications_enabled).toBe(false);
    expect(state.notice).not.toContain('Thresholds saved');
    expect(state.refreshResult.text).toContain('recorded observations');
  });

  it('keeps the full draft separate from fresh persisted settings on repeated reads', async () => {
    const { state, call, code } = alerts();
    await code.load();
    state.form = { percent: '17', freeGib: '2.5', days: '14', growthGib: '20', notifications: true };
    const draft = { ...state.form };
    const fresh = { ...state.report!, evaluated_at: '2026-10-31T10:00:00Z', settings: { ...state.report!.settings, low_space_free_percent: 12 } };
    call.mockResolvedValue({ result: fresh });
    await code.refresh();
    await code.refresh();
    expect(state.report).toEqual(fresh);
    expect(state.form).toEqual(draft);
    expect(state.refreshResult.say).toHaveBeenCalledTimes(2);
    expect(state.refreshResult.clear).toHaveBeenCalledTimes(2);
    expect(call.mock.calls.map(args => args[0])).toEqual(['alerts.list', 'alerts.list', 'alerts.list']);
  });

  it('coalesces duplicate activation and refuses a save while a manual read is pending', async () => {
    const { state, call, code } = alerts();
    await code.load();
    const held = deferred<unknown>();
    call.mockImplementationOnce(() => held.promise as never);
    call.mockClear();
    const reading = code.refresh();
    await code.refresh();
    await code.save();
    expect(state.loading).toBe(true);
    expect(call.mock.calls.map(args => args[0])).toEqual(['alerts.list']);
    held.resolve({ result: state.report });
    await reading;
    expect(state.loading).toBe(false);
  });

  it('does not refresh while saving and permits a read once the save finishes', async () => {
    const { state, call, code } = alerts();
    await code.load();
    const held = deferred<unknown>();
    call.mockImplementationOnce(() => held.promise as never);
    call.mockClear();
    const saving = code.save();
    await code.refresh();
    expect(call.mock.calls.map(args => args[0])).toEqual(['alerts.configure']);
    held.resolve({ result: state.report });
    await saving;
    await code.refresh();
    expect(call.mock.calls.map(args => args[0])).toEqual(['alerts.configure', 'alerts.list']);
  });

  it('clears a failed report, retains the draft and only retries on explicit activation', async () => {
    const { state, call, code } = alerts();
    await code.load();
    state.form!.percent = '17';
    call.mockClear();
    call.mockRejectedValueOnce(new Error('Synthetic read failed'));
    await code.refresh();
    expect(state.report).toBeNull();
    expect(state.form!.percent).toBe('17');
    expect(state.unread).toBe('Synthetic read failed');
    expect(state.refreshResult.text).toBe('');
    expect(state.loading).toBe(false);
    expect(call).toHaveBeenCalledTimes(1);
    await code.refresh();
    expect(call).toHaveBeenCalledTimes(2);
    expect(state.report).not.toBeNull();
    expect(state.form!.percent).toBe('17');
    expect(state.unread).toBe('');
  });

  it.each(['connection', 'client', 'disconnect', 'unmount'] as const)('drops late refresh success/error/finally after %s', async invalidation => {
    for (const reject of [false, true]) {
      const { state, call, code } = alerts();
      code.effect();
      await vi.waitFor(() => expect(state.loading).toBe(false));
      const held = deferred<unknown>();
      call.mockImplementationOnce(() => held.promise as never);
      const reading = code.refresh();
      const request = state.request!;
      if (invalidation === 'connection') state.session.connectionEpoch++;
      if (invalidation === 'client') state.session.client = { call: vi.fn() };
      if (invalidation === 'disconnect') state.session.state = 'unavailable';
      if (invalidation === 'unmount') { code.stop(); expect(request.signal.aborted).toBe(true); }
      const current = { ...state.report!, evaluated_at: '2026-10-31T11:00:00Z' };
      state.report = current;
      state.error = 'Current error'; state.unread = 'Current state';
      state.loading = true;
      state.refreshResult.say.mockClear();
      if (reject) held.reject(new Error('Old failure'));
      else held.resolve({ result: alertReport });
      await reading;
      expect(state.report).toBe(current);
      expect([state.error, state.unread]).toEqual(['Current error', 'Current state']);
      expect(state.loading).toBe(true);
      expect(state.session.handle).not.toHaveBeenCalled();
      expect(state.refreshResult.say).not.toHaveBeenCalled();
    }
  });

  it('shows the checks that the owner asked for although the catalogue changed meanwhile, and reads them once more after', async () => {
    const { state, call, code } = alerts();
    code.effect();
    await vi.waitFor(() => expect(state.loading).toBe(false));
    const asked = deferred<unknown>(), after = deferred<unknown>();
    call.mockImplementationOnce(() => asked.promise as never).mockImplementationOnce(() => after.promise as never);
    call.mockClear();
    const reading = code.refresh(), request = state.request!;
    for (let i = 0; i < 3; i++) { state.session.epoch++; code.effect(); }
    expect(request.signal.aborted).toBe(false);
    expect(call).toHaveBeenCalledTimes(1);
    const first = { ...alertReport, evaluated_at: '2026-10-31T11:00:00Z' }, second = { ...alertReport, evaluated_at: '2026-10-31T12:00:00Z' };
    asked.resolve({ result: first });
    await reading;
    expect(state.report).toEqual(first);
    expect(state.refreshResult.text).toContain('Checks refreshed');
    expect(call).toHaveBeenCalledTimes(2);
    expect(state.loading).toBe(false); // what follows is read behind what is on show
    after.resolve({ result: second });
    await vi.waitFor(() => expect(state.report).toEqual(second));
    expect(call).toHaveBeenCalledTimes(2);
  });

  it('a new connection aborts the read of the old one, and only its own read ends the busy state', async () => {
    const { state, call, code } = alerts();
    const old = deferred<unknown>(), fresh = deferred<unknown>();
    call.mockImplementationOnce(() => old.promise as never).mockImplementationOnce(() => fresh.promise as never);
    code.effect();
    const request = state.request!;
    state.session.connectionEpoch++;
    code.effect();
    expect(request.signal.aborted).toBe(true);
    old.reject(new Error('Old failure'));
    await Promise.resolve(); await Promise.resolve();
    expect(state.loading).toBe(true);
    expect(state.unread).toBe('');
    fresh.resolve({ result: alertReport });
    await vi.waitFor(() => expect(state.loading).toBe(false));
    expect(state.report).toEqual(alertReport);
  });

  it('preserves edits across scan invalidation and saves the edited threshold', async () => {
    const { state, call, code } = alerts();
    await code.load();
    expect(state.form?.growthGib).toBe('10');
    state.form!.growthGib = '20';
    code.effect();
    await vi.waitFor(() => expect(state.loading).toBe(false));
    expect(state.form?.growthGib).toBe('20');
    await code.save();
    expect(call).toHaveBeenLastCalledWith('alerts.configure', expect.objectContaining({ growth_bytes: String(20 * 1024 ** 3) }));
    expect(state.notice).toContain('Thresholds saved');
    code.reset();
    expect(state.form?.growthGib).toBe('10');
  });

  it('retains edits after a failed refresh and recovery', async () => {
    const { state, call, code } = alerts();
    await code.load();
    state.form!.growthGib = '20';
    call.mockRejectedValueOnce(new Error('Synthetic offline report'));
    await code.load();
    expect(state.report).toBeNull();
    expect(state.form?.growthGib).toBe('20');
    expect(state.unread).toBe('Synthetic offline report');
    await code.load();
    expect(state.form?.growthGib).toBe('20');
  });
});

describe('Health resources refresh independently', () => {
  it.each(['health.get', 'roots.list', 'grants.list', 'scans'] as const)('applies revocation and invalidates only the failed %s resource', async failed => {
    const revokedRoots = { roots: [{ root_id: 'root_a', grant_state: 'revoked' }] };
    const revokedGrants = { grants: [{ grant_id: 'grant_a', revoked_at: '2026-10-17T12:00:00Z' }] };
    const freshHealth = { observed_at: '2026-10-17T12:00:00Z' };
    const state = {
      session: { client: { call: vi.fn(async (command: string) => {
        if (command === failed) throw new Error(`Unavailable: ${failed}`);
        return { result: command === 'roots.list' ? revokedRoots : command === 'grants.list' ? revokedGrants : freshHealth };
      }) }, epoch: 0, handle: (e: Error) => e.message },
      scans: { sync: vi.fn(async () => { if (failed === 'scans') throw new Error('Unavailable: scans'); }) },
      untrack, ticket: 0, alive: true, loadError: '',
      roots: { roots: [{ root_id: 'root_a', grant_state: 'active' }] } as typeof revokedRoots | null,
      grants: { grants: [{ grant_id: 'grant_a', revoked_at: null }] } as { grants: { grant_id: string; revoked_at: string | null }[] } | null,
      health: { observed_at: '2026-10-16T12:00:00Z' } as typeof freshHealth | null,
    };
    const code = viewScript('health', state, 'session.epoch');
    await code.load();
    expect(state.roots).toEqual(failed === 'roots.list' ? null : revokedRoots);
    expect(state.grants).toEqual(failed === 'grants.list' ? null : revokedGrants);
    expect(state.health).toEqual(failed === 'health.get' ? null : freshHealth);
    expect(state.loadError).toBe(`Unavailable: ${failed}`);
  });
});

it('Observatory keeps the last sample when only the folders changed, and drops it with the connection', () => {
  const nav = { refresh: vi.fn() };
  const state = { session: { client: {}, epoch: 1, connectionEpoch: 0 }, untrack, nav, tel: { sample_seq: 1 } as unknown, sampled: 0 };
  const view = viewScript('observatory', state, 'nav.refresh()');
  view.effect();
  expect(state.tel).toEqual({ sample_seq: 1 });
  expect(nav.refresh).toHaveBeenCalledTimes(1);
  state.session.connectionEpoch++; view.effect();
  expect(state.tel).toBeNull();
});

it('Atlas reads the open folder again when the engine says that data may be stale', () => {
  const nav = { refresh: vi.fn() };
  viewScript('atlas', { session: { client: {}, epoch: 1 }, untrack, nav }, 'nav.refresh()').effect();
  expect(nav.refresh).toHaveBeenCalledTimes(1);
});

it('the Find box opens an address also when it is there already', () => {
  const route = { name: 'explorer', open: vi.fn() };
  const go = /function go\(href: string\): void \{([\s\S]*?)\n  \}/.exec(readFileSync(new URL('../../src/lib/shell/Spine.svelte', import.meta.url), 'utf8'))![1]!;
  new Function('href', 'route', 'drawer', 'tick', 'onstay', go)('#/explorer?q=report', route, { close: () => {} }, () => Promise.resolve(), () => {});
  expect(route.open).toHaveBeenCalledWith('#/explorer?q=report');
});

describe('map slice installation', () => {
  it.each(['atlas', 'observatory'])('%s drops revoked hover information while refreshing a surviving selection', view => {
    const revoked = { id: 'revoked', name: 'Revoked synthetic root' };
    const oldSelection = { id: 'kept', name: 'Old name' };
    const freshSelection = { id: 'kept', name: 'Fresh name' };
    const slice = { nodes: [freshSelection] };
    const renderer = { setSlice: vi.fn(), info: vi.fn(id => id === 'kept' ? freshSelection : null), reveal: vi.fn() };
    const state = {
      untrack, tm: renderer, sb: renderer, clothSlice: slice,
      nav: { slice, here: { name: 'All folders' } },
      hovered: revoked, selected: oldSelection, tip: { name: revoked.name },
      revealed: true, shownKey: null, announceSlice: () => ({ key: {}, text: null }), say: { say: vi.fn() },
    };
    const viewCode = viewScript(view, state, '.setSlice(s)');
    viewCode.effect();
    expect(renderer.setSlice).toHaveBeenCalledWith(slice);
    expect(state.selected).toBe(freshSelection);
    expect(state.hovered).toBeNull();
    if (view === 'atlas') expect(state.tip).toBeNull();
    state.selected = revoked;
    viewCode.effect();
    expect(state.selected).toBeNull();
  });
});

function explorer(call: ReturnType<typeof vi.fn>) {
  const state = {
    route: { search: '' },
    session: { client: { call }, epoch: 0, connectionEpoch: 0, state: 'connected', handle: (e: Error) => e.message },
    untrack, tick: async () => {}, document: { activeElement: null }, HTMLElement: class {},
    LoomwardError, fallbackStep, onRefetchError, resolveTrail, STARTS_SLICE, startsOf, planFind, contextToSave, collectionCoverage, searchableCollections,
    PAGE: 50, gen: 0, startsRequest: 0, inspection: 0, abort: null, inspectAbort: null, pageGen: null,
    starts: [] as { id: string; name: string }[], trail: [] as { id: string; name: string }[],
    get here() { return this.trail.at(-1); },
    rows: [] as typeof searchExample.hits[number]['row'][], found: new Map(), seenIds: new Set(),
    searching: false, query: '', extension: '', minBytes: '', kind: 'any', basis: 'logical', sort: 'size_desc',
    next: null as string | null, total: null, error: '', busy: false,
    notice: '', gone: null as { lost: string; now: string | null } | null,
    // The view keeps only the submitted IDs; the scopes are `$derived` from the current choice lists.
    collectionChoices: [] as Collection[], submittedCollectionId: null as string | null, collectionProgress: null as CollectionCoverage | null,
    get submittedCollection(): Collection | null { return this.collectionChoices.find(c => c.collection_id === this.submittedCollectionId) ?? null; },
    rootChoices: [] as Root[], rootChoice: '' as string | null, submittedRootId: null as string | null,
    get submittedRoot(): Root | null { return this.rootChoices.find(r => r.root_id === this.submittedRootId) ?? null; },
    rootsRequest: 0, rootsAbort: null, rootsLoading: false, rootProblem: '', collectionProblem: '', scopeBlocked: false,
    scopedSearchOpen: false, mountedConnection: 0, contextConnection: 0, savedContext: null, $state: { snapshot: <T,>(value: T) => value }, reconnectScopePending: false,
    selectionConnection: 0, selected: [] as { node_id: string; name: string }[],
    unsafe: false, moreFailed: false, detail: null as unknown, detailOld: false, rowsOld: false, pages: 0, emptyNote: '', looked: 0, granted: null as string[] | null,
    newWork: () => ({ steps: 0, taken: 0, refreshing: false, again: false }), work: { steps: 0, taken: 0, refreshing: false, again: false }, applied: null, leave: null,
  };
  return { state, code: viewScript('explorer', state, 'session.epoch') };
}

describe('Explorer applied Find plan', () => {
  it('freezes notices, filters and relative dates for paging, then replans on resubmit', async () => {
    const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.UTC(2026, 10, 1));
    try {
      const call = vi.fn(async (_command: string, _request: Record<string, unknown>) => ({ result: { ...searchExample, next_cursor: 'next' } }));
      const { state, code } = explorer(call);
      state.query = 'report in:Tax modified:<1mo';
      expect(code.commit()).toBe(true);
      const shown = structuredClone(code.evaluate('shown'));
      await code.show();
      state.query = 'something else'; state.extension = 'zip'; state.minBytes = '1048576';
      clock.mockReturnValue(Date.UTC(2026, 10, 2));
      await code.show(true);
      expect(code.evaluate('shown')).toEqual(shown);
      expect(code.evaluate('shown.notices')).toContain('in:Tax is not supported yet, so it was not applied.');
      expect(call.mock.calls[1]![1]).toEqual({ ...call.mock.calls[0]![1], cursor: 'next' });
      state.query = 'report in:Tax modified:<1mo'; state.extension = ''; state.minBytes = '';
      expect(code.commit()).toBe(true);
      await code.show();
      expect(call.mock.calls[2]![1].modified_after).not.toBe(call.mock.calls[0]![1].modified_after);
    } finally { clock.mockRestore(); }
  });

  it('refuses contradictory bounds while retaining the previous applied plan', () => {
    const call = vi.fn(); const { state, code } = explorer(call);
    state.query = 'report'; expect(code.commit()).toBe(true);
    const previous = code.evaluate('shown');
    state.query = 'size:<1kb'; state.minBytes = '1048576';
    expect(code.commit()).toBe(false);
    expect(code.evaluate('findNotice')).toContain('minimum size exceeds the maximum');
    expect(code.evaluate('shown')).toBe(previous);
    expect(call).not.toHaveBeenCalled();
  });

  it('retains a rejected query-link notice after its initial folder listing', async () => {
    const call = vi.fn(async (command: string) => ({ result: command === 'roots.list' ? rootList
      : command === 'tree.slice' ? { nodes: [{ kind: 'volume', parent: 0, node_id: 'nd_volume', name: 'Synthetic start' }, { kind: 'root', parent: 1, node_id: 'nd_start', name: 'Synthetic start' }] }
      : { generation: '1', items: [], next_cursor: null, total: 0, budget_hit: false } }));
    const { state, code } = explorer(call);
    state.route.search = 'q=in%3ATax'; code.effect();
    await vi.waitFor(() => expect(call).toHaveBeenCalledWith('tree.children', expect.anything(), expect.anything()));
    await vi.waitFor(() => expect(state.busy).toBe(false));
    expect(code.evaluate('findNotice')).toContain('no search was run');
    expect(call.mock.calls.some(([command]) => command === 'search.query')).toBe(false);
  });
});

describe('Explorer live-index pagination', () => {
  it('updates a repeated node in place and appends new nodes without duplicate keys', async () => {
    const hit = searchExample.hits[0]!;
    const renamed = { ...hit, row: { ...hit.row, name: 'report_renamed.docx', logical_bytes: '123' }, highlights: [[0, 14]] };
    const another = { ...hit, row: { ...hit.row, node_id: 'nd_other', name: 'report_other.docx' } };
    const call = vi.fn()
      .mockResolvedValueOnce({ result: { ...searchExample, hits: [hit], next_cursor: 'next' } })
      .mockResolvedValueOnce({ result: { ...searchExample, hits: [renamed, another] } });
    const { state, code } = explorer(call);
    state.searching = true;
    state.query = 'report';
    await code.show();
    expect(state.rows).toEqual([hit.row]);
    await code.show(true);
    expect(call.mock.calls[1]![1].cursor).toBe('next');
    expect(state.rows).toEqual([renamed.row, another.row]);
    expect(new Set(state.rows.map(r => r.node_id)).size).toBe(state.rows.length);
    expect(state.found.get(hit.row.node_id)).toEqual(renamed);
  });

  /** What the view says about coverage and about an empty table, by its own template. */
  const markup = readFileSync(new URL('../../src/views/explorer/View.svelte', import.meta.url), 'utf8');
  const said = (code: ReturnType<typeof viewScript>) => {
    const [, any, items] = markup.match(/\{#if (scope && [^}]+)\}\s*<ul [^>]*aria-label="Search coverage">([\s\S]*?)<\/ul>/)!;
    const lines = [...items!.matchAll(/\{#if ([^}]+)\}<li[^>]*>([^<]+)<\/li>/g)];
    expect(lines.length).toBeGreaterThan(3);
    return {
      coverage: code.evaluate(any!) ? lines.filter(([, when]) => code.evaluate(when!)).map(([, , text]) => text).join(' ') : '',
      empty: code.evaluate(markup.match(/<td colspan="8" class="muted">\{([^}]+)\}<\/td>/)![1]!),
    };
  };
  const page = (patch: object) => ({ result: { ...searchExample, index_state: 'current', partial: false, substring_searched: true, budget_hit: false, next_cursor: null, ...patch } });

  it('keeps saying that an earlier page was incomplete after a complete one, until the next search', async () => {
    const call = vi.fn()
      .mockResolvedValueOnce(page({ index_state: 'building', partial: true, next_cursor: 'a' }))
      .mockResolvedValueOnce(page({ next_cursor: 'b' }))
      .mockResolvedValue(page({}));
    const { state, code } = explorer(call);
    state.searching = true;
    await code.show();
    expect(said(code).coverage).toContain('still being scanned');
    for (let more = 0; more < 2; more++) {
      await code.show(true);
      expect(said(code).coverage).toContain('not proof of absence');
      expect(said(code).coverage).not.toContain('still being scanned');
    }
    await code.show();
    expect(said(code).coverage).toBe('');
  });

  it('says "No matches" only when every page behind it was complete', async () => {
    const none = { hits: [] };
    const call = vi.fn()
      .mockResolvedValueOnce(page({ ...none, partial: true, budget_hit: true, next_cursor: 'a' }))
      .mockResolvedValue(page(none));
    const { state, code } = explorer(call);
    state.searching = true;
    await code.show();
    await code.show(true);
    expect(said(code).empty).toContain('not proof of absence');
    await code.show();
    expect(said(code).empty).toBe('No matches.');
  });

  it('an empty collection search with members it could not look at is not "No matches"', async () => {
    const members = { collection_id: 'co_1', hits: [], next_cursor: null, budget_hit: false, total_members: 2, examined_members: 2 };
    const call = vi.fn()
      .mockResolvedValueOnce({ result: { ...members, unavailable_members: 1, partial: true } })
      .mockResolvedValue({ result: { ...members, unavailable_members: 0, partial: false } });
    const { state, code } = explorer(call);
    state.searching = true;
    state.submittedCollectionId = 'co_1';
    await code.show();
    expect(said(code).empty).toContain('not proof of absence');
    await code.show();
    expect(said(code).empty).toBe('No matches.');
  });
});

const grantedA = { ...rootList.roots[0]!, root_id: 'rt_a', grant_state: 'active', display_path: { text: 'Synthetic A', truncated: false } } as Root;
const grantedB = { ...grantedA, root_id: 'rt_b', display_path: { text: 'Synthetic B', truncated: false } };

it('Explorer runs a search again when the same words come from the Find box again', async () => {
  const call = vi.fn(async (command: string, _asked: { text?: string }) => ({ result: command === 'roots.list' ? { roots: [grantedA] }
    : command === 'tree.slice' ? { nodes: [{ node_id: 'root_a', name: 'Synthetic A', kind: 'root' }] }
    : command === 'search.query' ? { ...searchExample, next_cursor: null } : { generation: '1', items: [], next_cursor: null, total: 0, budget_hit: false } }));
  const { state, code } = explorer(call as unknown as ReturnType<typeof vi.fn>);
  const route = Object.assign(state.route, { opened: 0 });
  Object.assign(state, { appliedOpen: 0 });
  let cleanup: (() => void) | undefined;
  const run = async () => { cleanup?.(); cleanup = code.effect() as unknown as () => void; await new Promise(resolve => setTimeout(resolve, 10)); };
  const go = (search: string) => { route.search = search; route.opened++; return run(); };
  const texts = () => call.mock.calls.filter(c => c[0] === 'search.query').map(c => c[1].text);
  await run();
  await go('q=report');
  state.query = 'budget'; (code as typeof code & { search(): void }).search(); await new Promise(resolve => setTimeout(resolve, 10));
  await go('q=report');
  expect(texts()).toEqual(['report', 'budget', 'report']);
  state.query = 'typed, not sent';
  await run(); // an ordinary refresh is no new wish
  expect(state.query).toBe('typed, not sent');
  expect(texts()).toEqual(['report', 'budget', 'report', 'report']);
});

describe('Explorer while the catalogue changes behind it', () => {
  const hit = searchExample.hits[0]!;
  type Asked = { node_id?: string; cursor?: string | null; text?: string; sort?: string };
  const settle = () => new Promise(resolve => setTimeout(resolve, 10));
  /** Two granted roots. Every listing has two pages, whose rows say the folder, the order and the page. */
  function open() {
    let generation = 1, now = [grantedA, grantedB], delay = 0;
    const held: Record<string, Array<() => void>> = {}, broken = new Set<string>();
    const rowsOf = (asked: Asked, of: string) => {
      const second = !!asked.cursor;
      return { items: [{ ...hit.row, node_id: `${of}/${second ? 2 : 1}` }], next_cursor: second ? null : 'more' };
    };
    const call = vi.fn(async (command: string, asked: Asked) => {
      const answered = String(generation);
      if (held[command]) await new Promise<void>(resolve => held[command]!.push(resolve));
      if (delay) await new Promise(resolve => setTimeout(resolve, delay));
      if (broken.has(command)) throw new Error('synthetic failure');
      if (command === 'roots.list') return { result: { roots: now } };
      if (command === 'tree.slice') return { result: { nodes: [{ node_id: 'root_a', name: 'Synthetic A', kind: 'root' }] } };
      if (command === 'node.inspect') return { result: { row: { ...hit.row, coverage: 'complete' }, display_path: { text: `synthetic/${asked.node_id}`, truncated: false } } };
      if (command === 'search.query') {
        const { items, next_cursor } = rowsOf(asked, asked.text!);
        return { result: { ...searchExample, hits: items.map(row => ({ ...hit, row })), next_cursor } };
      }
      return { result: { generation: answered, ...rowsOf(asked, `${asked.node_id}:${asked.sort}`), total: 2, budget_hit: false } };
    });
    const { state, code } = explorer(call as unknown as ReturnType<typeof vi.fn>);
    const view = code as typeof code & { search(): void; go(to: { id: string; name: string }[]): void; readAgain(): Promise<void> };
    return {
      state, code: view, call, settle, broken,
      ids: () => state.rows.map(r => r.node_id),
      asked: (command: string) => call.mock.calls.filter(c => c[0] === command).length,
      event: () => { state.session.epoch++; generation++; code.effect(); },
      start: async () => { code.effect(); await settle(); },
      hold: (command: string) => { held[command] = []; },
      /** The last asked is answered first. */
      release: async (command: string) => { const waiting = held[command]!; delete held[command]; for (const go of waiting.reverse()) { go(); await settle(); } },
      revoke: () => { now = [grantedA]; },
      slow: (ms: number) => { delay = ms; },
    };
  }
  const folder = (id: string) => ({ id, name: id });

  it('keeps the inspector open, says that it was read before, and reads it again when asked', async () => {
    const v = open(); await v.start();
    await v.code.evaluate("inspect('nd_a')");
    const detail = v.state.detail, asked = v.asked('node.inspect');
    v.event();
    expect(v.state.detailOld).toBe(true); // at once, before anything is answered
    await settle();
    expect(v.state.detail).toBe(detail);
    expect(v.asked('node.inspect')).toBe(asked);
    await v.code.evaluate("inspect('nd_a')");
    expect(v.state.detailOld).toBe(false);
  });

  it('shows what is being read for the inspector when it is there, and that the catalogue changed meanwhile', async () => {
    const v = open(); await v.start();
    v.hold('node.inspect');
    const reading = v.code.evaluate("inspect('nd_a')") as Promise<void>;
    v.event(); await settle();
    await v.release('node.inspect'); await reading;
    expect(v.state.detail).toMatchObject({ display_path: { text: 'synthetic/nd_a' } });
    expect(v.state.detailOld).toBe(true);
  });

  it('replaces a single page only when its answer is there', async () => {
    const v = open(); await v.start();
    const rows = v.state.rows, asked = v.asked('tree.children');
    v.hold('tree.children');
    v.event(); await settle();
    expect(v.state.rows).toBe(rows);
    expect(v.state.busy).toBe(false);
    await v.release('tree.children');
    expect(v.state.rows).not.toBe(rows);
    expect(v.asked('tree.children')).toBe(asked + 1);
    expect(v.state.rowsOld).toBe(false);
  });

  it.each(['folder', 'search'])('keeps every page that was loaded of a %s, and starts from the top when asked', async (kind) => {
    const v = open(); await v.start();
    if (kind === 'search') { v.state.query = 'report'; v.code.search(); await settle(); }
    await v.code.show(true);
    const of = kind === 'search' ? 'report' : 'root_a:size_desc';
    expect(v.ids()).toEqual([`${of}/1`, `${of}/2`]);
    v.event();
    expect(v.state.rowsOld).toBe(true);
    await settle();
    expect(v.ids()).toEqual([`${of}/1`, `${of}/2`]);
    await v.code.readAgain();
    expect(v.ids()).toEqual([`${of}/1`]);
    expect(v.state.rowsOld).toBe(false);
  });

  it('a change does not take the place of a folder, an order or a page on its way, and is followed once', async () => {
    const steps: Array<[string, (v: ReturnType<typeof open>) => void, string[]]> = [
      ['folder', v => v.code.go([folder('root_a'), folder('nd_b')]), ['nd_b:size_desc/1']],
      ['order', v => { v.state.sort = 'name_asc'; void v.code.show(); }, ['root_a:name_asc/1']],
    ];
    for (const [name, take, want] of steps) {
      const v = open(); await v.start();
      await v.code.show(true); // two pages of the old view
      const before = v.asked('tree.children');
      v.hold('tree.children');
      take(v);
      v.event(); v.event(); v.event(); await settle();
      expect(v.asked('tree.children'), name).toBe(before + 1);
      await v.release('tree.children');
      expect(v.ids(), name).toEqual(want);
      expect(v.asked('tree.children'), name).toBe(before + 2);
      expect(v.state.rowsOld, name).toBe(false);
    }
  });

  it('Load more is not lost to a change, nor to the refresh that a change started', async () => {
    const v = open(); await v.start();
    v.state.query = 'report'; v.code.search(); await settle();
    v.hold('search.query');
    v.event(); await settle(); // the refresh asks for the first page again
    const more = v.code.show(true);
    v.event(); await settle();
    await v.release('search.query'); await more; await settle();
    expect(v.ids()).toEqual(['report/1', 'report/2']);
    expect(v.state.rowsOld).toBe(true);
  });

  it('an empty folder keeps the warning of the newest look, also when an older one is answered after it', async () => {
    const v = open();
    const call = v.call as unknown as ReturnType<typeof vi.fn>, answer = v.call.getMockImplementation()!;
    let looks = 0;
    call.mockImplementation(async (command: string, asked: Asked) => {
      const coverage = command === 'node.inspect' && ++looks > 2 ? 'partial' : 'complete';
      const reply = await answer(command, asked) as { result: Record<string, any> };
      if (command === 'tree.children') Object.assign(reply.result, { items: [], next_cursor: null, total: 0 });
      if (command === 'node.inspect') reply.result.row.coverage = coverage;
      return reply;
    });
    await v.start();
    expect(v.state.notice).toBe(''); // control: read whole
    looks = 1;
    v.hold('node.inspect');
    v.event(); await settle(); // looked at while still whole
    v.event(); await settle(); // and again, now with a gap
    expect(v.asked('node.inspect')).toBeGreaterThan(2);
    await v.release('node.inspect');
    expect(v.state.notice).toContain('may not be empty');
  });

  it('a refresh ends while changes come faster than answers', async () => {
    const v = open(); await v.start();
    v.slow(20);
    let seen = 0, rows = v.state.rows;
    for (let i = 0; i < 200 && seen < 3; i++) {
      v.event();
      await new Promise(resolve => setTimeout(resolve, 2));
      if (v.state.rows !== rows) { seen++; rows = v.state.rows; }
    }
    expect(seen).toBe(3);
  });

  it.each(['folder', 'search'])('keeps nothing of a %s when a granted root goes away, also when another change comes first', async (kind) => {
    const v = open(); await v.start();
    if (kind === 'search') { v.state.query = 'report'; v.code.search(); await settle(); }
    await v.code.show(true);
    await v.code.evaluate("inspect('nd_a')");
    v.revoke();
    v.hold('tree.slice');
    v.event(); await settle();
    v.event(); await v.release('tree.slice'); await settle();
    expect(v.state.detail).toBeNull();
    expect(v.ids()).toHaveLength(1);
    expect(v.state.rowsOld).toBe(false);
  });

  it('keeps nothing of a root that went away while Load more was on its way', async () => {
    const v = open(); await v.start();
    v.state.query = 'report'; v.code.search(); await settle();
    v.revoke();
    v.hold('roots.list');
    v.event(); await settle();
    await v.code.show(true);
    expect(v.ids()).toEqual(['report/1', 'report/2']);
    await v.release('roots.list'); await settle();
    expect(v.ids()).toEqual(['report/1']);
    expect(v.state.rowsOld).toBe(false);
  });

  it('marks two pages when the change came before the second was there', async () => {
    const v = open(); await v.start();
    v.hold('tree.children');
    const more = v.code.show(true);
    v.event(); await settle();
    // Answered with the generation it was asked for, as the engine does when nothing in this folder changed.
    await v.release('tree.children'); await more; await settle();
    expect(v.ids()).toEqual(['root_a:size_desc/1', 'root_a:size_desc/2']);
    expect(v.state.rowsOld).toBe(true);
  });

  it('a failed Load more says so and costs nothing, also when the catalogue changes', async () => {
    const v = open(); await v.start();
    v.state.query = 'report'; v.code.search(); await settle();
    await v.code.show(true);
    v.state.next = 'more';
    await v.code.evaluate("inspect('nd_a')");
    v.broken.add('search.query');
    await v.code.show(true);
    expect(v.state.error).toBe('synthetic failure');
    v.broken.clear();
    v.event(); await settle();
    expect(v.state.error).toBe('synthetic failure');
    expect(v.ids()).toEqual(['report/1', 'report/2']);
    expect(v.state.detail).not.toBeNull();
  });

  it('asks again for a folder that could not be listed', async () => {
    const v = open(); await v.start();
    v.broken.add('tree.children');
    v.code.go([folder('root_a'), folder('nd_b')]); await settle();
    expect([v.state.error, v.ids()]).toEqual(['synthetic failure', []]);
    v.broken.clear();
    v.event(); await settle();
    expect([v.state.error, v.ids()]).toEqual(['', ['nd_b:size_desc/1']]);
  });

  it('a page from another generation starts the list again and leaves the inspector', async () => {
    const v = open(); await v.start();
    await v.code.evaluate("inspect('nd_a')");
    v.hold('tree.slice');
    v.event(); await settle(); // the next page will be of the new generation
    await v.code.show(true);
    expect(v.ids()).toEqual(['root_a:size_desc/1']);
    expect(v.state.notice).toContain('starts again from the top');
    expect(v.state.detail).not.toBeNull();
    await v.release('tree.slice');
  });

  it('follows a collection link when the catalogue changes during the first look and one read fails', async () => {
    const v = open();
    v.state.route.search = 'collection=co_1';
    Object.assign(v.state.session, { info: { features: { collection_search: true } } });
    const collection = { collection_id: 'co_1', name: 'Synthetic', kind: 'human' } as unknown as Collection;
    const plain = v.call.getMockImplementation()!;
    v.call.mockImplementation((async (command: string, asked: Asked) => command === 'collections.list' ? { result: { collections: [collection] } }
      : command === 'collections.search' ? { result: { hits: [], next_cursor: null, budget_hit: false, partial: false, total_members: 0, examined_members: 0, unavailable_members: 0 } }
      : plain(command, asked)) as never);
    v.hold('tree.slice');
    v.code.effect(); await settle();
    v.event();
    v.broken.add('tree.slice');
    await v.release('tree.slice');
    v.broken.clear(); await settle();
    expect(v.state.submittedCollectionId).toBe('co_1');
    expect(v.asked('collections.search')).toBeGreaterThan(0);
  });

  it('closes the inspector when nobody can tell which roots are granted, and shows no search results', async () => {
    const v = open(); await v.start();
    await v.code.evaluate("inspect('nd_a')");
    v.broken.add('roots.list');
    v.event(); await settle();
    expect(v.state.detail).toBeNull();
    v.broken.clear();
    v.event(); await settle();
    v.state.query = 'report'; v.code.search(); await settle();
    v.broken.add('roots.list');
    v.event(); await settle();
    expect(v.ids()).toEqual([]);
    v.broken.clear();
    v.event(); await settle();
    expect(v.ids()).toEqual(['report/1']);
  });

  it('notices a root that went away while nobody could tell', async () => {
    const v = open(); await v.start();
    v.broken.add('roots.list');
    v.event(); await settle();
    await v.code.evaluate("inspect('nd_a')");
    v.revoke();
    v.broken.clear();
    v.event(); await settle();
    expect(v.state.detail).toBeNull();
  });

  it('trusts nothing that was read before the first look at the roots that worked', async () => {
    const v = open();
    v.broken.add('roots.list');
    await v.start();
    await v.code.show(true);
    await v.code.evaluate("inspect('nd_a')");
    v.revoke();
    v.broken.clear();
    v.event(); await settle();
    expect(v.state.detail).toBeNull();
    expect(v.state.pages).toBe(1);
  });

  it('clears what a root that went away left without waiting for the other answers', async () => {
    const v = open(); await v.start();
    await v.code.evaluate("inspect('nd_a')");
    v.hold('tree.slice'); v.hold('tree.children');
    v.revoke();
    v.event(); await settle();
    expect(v.ids()).toEqual([]);
    expect(v.state.detail).toBeNull();
    expect(v.state.busy).toBe(true);
    await v.release('tree.children'); await v.release('tree.slice');
    expect(v.state.busy).toBe(false);
  });

  it('takes an error of Load more away with the rows it came after', async () => {
    const v = open(); await v.start();
    v.broken.add('tree.children');
    await v.code.show(true);
    expect(v.state.error).not.toBe('');
    v.broken.clear();
    v.event(); await settle();
    expect(v.state.error).toBe('');
  });

  it('starts again when its starting point was gone before it could be listed', async () => {
    const v = open();
    v.broken.add('tree.children');
    await v.start();
    expect(v.state.error).not.toBe(''); // control
    v.broken.clear();
    v.state.trail = [folder('root_old')]; // what the first look named, and the engine no longer has
    v.event(); await settle();
    expect(v.state.error).toBe('');
    expect(v.state.trail.map(c => c.id)).toEqual(['root_a']);
  });

  it('offers no second reading of rows that are not there', async () => {
    const v = open(); await v.start();
    await v.code.show(true);
    v.event(); await settle();
    expect(v.state.rowsOld).toBe(true);
    v.code.evaluate('noRows()');
    expect([v.state.rowsOld, v.state.pages]).toEqual([false, 0]);
  });

  it('says that rows are from before the change when they could not be read again', async () => {
    const v = open(); await v.start();
    for (const command of ['tree.children', 'tree.slice']) {
      const ids = v.ids();
      v.broken.add(command);
      v.event(); await settle();
      expect(v.ids(), command).toEqual(ids);
      expect(v.state.rowsOld, command).toBe(true);
      expect(v.state.error, command).toBe('');
      v.broken.clear();
      v.event(); await settle();
      expect(v.state.rowsOld, command).toBe(false);
    }
  });

  it('takes a search in one root while the roots are asked for again', async () => {
    const v = open(); await v.start();
    v.hold('roots.list');
    v.event(); await settle();
    v.state.query = 'report'; v.state.rootChoice = grantedA.root_id;
    v.code.search(); await settle();
    expect(v.ids()).toEqual(['report/1']);
    await v.release('roots.list');
    expect(v.state.submittedRootId).toBe(grantedA.root_id);
  });

  it('starts afresh over another connection, also when the old one never answers', async () => {
    const v = open(); await v.start();
    await v.code.show(true);
    await v.code.evaluate("inspect('nd_a')");
    v.hold('tree.slice');
    v.event(); await settle();
    v.hold('tree.slice'); // what waits now is never answered
    v.state.session.connectionEpoch++;
    v.event(); await v.release('tree.slice');
    expect(v.state.detail).toBeNull();
    expect(v.ids()).toEqual(['root_a:size_desc/1']);
    v.event(); await settle();
    expect(v.state.work).toMatchObject({ steps: 0, refreshing: false, again: false });
  });
});

describe('Explorer submitted root scope', () => {
  it('freezes the chosen root for paging while a draft points at its same-named twin', async () => {
    const hit = searchExample.hits[0]!;
    const a = { ...hit, root_id: grantedA.root_id, row: { ...hit.row, node_id: 'nd_a', name: 'shared.pdf' } };
    const b = { ...a, root_id: grantedB.root_id, row: { ...a.row, node_id: 'nd_b' } };
    const call = vi.fn(async (_command: string, request: { root_id: string | null; cursor: string | null }) => ({
      result: { ...searchExample, hits: request.root_id === grantedA.root_id ? [a] : [a, b], next_cursor: request.cursor ? null : 'next' },
    }));
    const { state, code } = explorer(call);
    state.rootChoices = [grantedA, grantedB];
    state.rootChoice = grantedA.root_id;
    state.query = 'shared';
    expect(code.commit()).toBe(true);
    await code.show();
    expect(state.rows).toEqual([a.row]);
    state.rootChoice = grantedB.root_id;
    await code.show(true);
    expect(call.mock.calls.map(([, request]) => request.root_id)).toEqual(['rt_a', 'rt_a']);
    expect(state.submittedRoot).toEqual(grantedA);
    expect(call.mock.calls[1]![1].cursor).toBe('next');
    state.rootChoice = '';
    expect(code.commit()).toBe(true);
    await code.show();
    expect(state.rows).toEqual([a.row, b.row]);
    expect(state.submittedRoot).toBeNull();
  });

  const reply = (command: string, available = [grantedA, grantedB]) => ({ result: command === 'roots.list'
    ? { roots: available } : command === 'tree.slice' ? { nodes: [] } : searchExample });

  it.each([false, true])('refreshes a submitted search after root validation when Atlas fails (scoped=%s)', async scoped => {
    const pending = deferred<{ result: { roots: Root[] } }>();
    const call = vi.fn(async (command: string) => {
      if (command === 'tree.slice') throw new Error('Synthetic Atlas failure');
      if (command === 'roots.list') return pending.promise;
      return { result: searchExample };
    });
    const { state, code } = explorer(call);
    state.rootChoices = [grantedA]; state.rootChoice = scoped ? 'rt_a' : ''; state.query = 'report';
    expect(code.commit()).toBe(true);
    await code.show();
    const refresh = code.reload();
    expect(state.rows).toEqual([]);
    expect(call.mock.calls.filter(([command]) => command === 'search.query')).toHaveLength(1);
    pending.resolve({ result: { roots: [grantedA] } });
    await refresh;
    expect(state.starts).toEqual([]);
    expect(state.rows).toEqual(searchExample.hits.map(hit => hit.row));
    expect(state.error).toBe('');
    expect(state.busy).toBe(false);
    const searches = call.mock.calls.filter(([command]) => command === 'search.query');
    expect(searches).toHaveLength(2);
    expect((searches[1] as unknown as [string, { root_id: string | null }])[1].root_id).toBe(scoped ? 'rt_a' : null);
  });

  it('does not refresh an all-roots search when the root validation read fails', async () => {
    const call = vi.fn(async (command: string) => {
      if (command === 'roots.list') throw new Error('Synthetic root list failure');
      return reply(command);
    });
    const { state, code } = explorer(call);
    state.query = 'report'; expect(code.commit()).toBe(true);
    await code.reload();
    expect(state.rows).toEqual([]);
    expect(state.rootProblem).toBe('Synthetic root list failure');
    expect(state.busy).toBe(false);
    expect(call.mock.calls.filter(([command]) => command === 'search.query')).toEqual([]);
  });

  it('retains selection for catalogue refreshes but clears sealed IDs on a connected restart', async () => {
    const { state, code } = explorer(vi.fn(async command => reply(command)));
    const selected = [{ node_id: 'nd_old_session', name: 'shared.pdf' }];
    state.selected = selected;
    code.effect();
    await vi.waitFor(() => expect(state.rootsLoading).toBe(false));
    state.session.epoch++; code.effect();
    await vi.waitFor(() => expect(state.rootsLoading).toBe(false));
    expect(state.selected).toEqual(selected);
    state.session.connectionEpoch++; state.session.epoch++; code.effect();
    expect(state.session.state).toBe('connected');
    expect(state.selected).toEqual([]);
    await vi.waitFor(() => expect(state.rootsLoading).toBe(false));
  });

  it('offers the complete active root list, including roots beyond the Atlas sample', async () => {
    const all = Array.from({ length: 64 }, (_, i) => ({ ...grantedA, root_id: `rt_${i}` }));
    all[0] = { ...all[0]!, grant_state: 'revoked' };
    const { state, code } = explorer(vi.fn(async command => reply(command, all)));
    await code.reload();
    expect(state.rootChoices).toEqual(all.slice(1));
    state.rootChoice = 'rt_63'; state.query = 'shared';
    expect(code.commit()).toBe(true);
    expect(state.submittedRoot?.root_id).toBe('rt_63');
  });

  it('drops a late A result after B is submitted, even when abort is ignored', async () => {
    const pending = deferred<{ result: typeof searchExample }>();
    const a = searchExample.hits[0]!;
    const b = { ...a, row: { ...a.row, node_id: 'nd_b', name: 'shared.pdf' } };
    const call = vi.fn().mockReturnValueOnce(pending.promise).mockResolvedValue({ result: { ...searchExample, hits: [b] } });
    const { state, code } = explorer(call);
    state.rootChoices = [grantedA, grantedB]; state.rootChoice = 'rt_a'; state.query = 'shared';
    code.commit(); const older = code.show();
    state.rootChoice = 'rt_b'; code.commit(); await code.show();
    pending.resolve({ result: { ...searchExample, hits: [a] } }); await older;
    expect(state.rows).toEqual([b.row]);
    expect(state.submittedRoot).toEqual(grantedB);
    expect(call.mock.calls[0]![2].signal.aborted).toBe(true);
  });

  it.each(['removed', 'revoked', 'unreachable'])('clears %s scoped results and never widens a pending page', async reason => {
    const pending = deferred<{ result: typeof searchExample }>();
    let changed = false;
    const call = vi.fn(async (command: string, request: { cursor?: string | null }) => {
      if (command === 'search.query' && request.cursor) return pending.promise;
      if (changed && reason === 'unreachable' && command === 'roots.list') throw new Error('Synthetic root list failure');
      return reply(command, changed ? reason === 'revoked' ? [{ ...grantedA, grant_state: 'revoked' }, grantedB] : [grantedB] : [grantedA, grantedB]);
    });
    const { state, code } = explorer(call);
    state.rootChoices = [grantedA, grantedB]; state.rootChoice = 'rt_a'; state.query = 'shared';
    code.commit(); await code.show();
    state.next = 'next';
    const older = code.show(true);
    changed = true; state.session.epoch++;
    const reload = code.reload();
    expect(state.rows).toEqual([]);
    await reload;
    expect(state.scopeBlocked).toBe(true);
    expect(state.submittedRoot).toBeNull();
    expect(state.rootChoice).toBeNull();
    pending.resolve({ result: searchExample }); await older;
    expect(state.rows).toEqual([]);
    expect(state.found.size).toBe(0);
    expect(code.commit()).toBe(false);
    await code.show();
    expect(call.mock.calls.filter(([c]) => c === 'search.query')).toHaveLength(2);
    state.rootChoice = ''; expect(code.commit()).toBe(true); await code.show();
    expect(state.rows).toEqual(searchExample.hits.map(h => h.row));
    expect(state.scopeBlocked).toBe(false);
  });

  it('ignores an obsolete root list and blocks sealed IDs after a reconnect', async () => {
    const pending = deferred<{ result: { roots: Root[] } }>();
    let delay = true;
    const call = vi.fn(async (command: string) => command === 'roots.list' && delay ? pending.promise : reply(command, [grantedB]));
    const { state, code } = explorer(call);
    state.rootChoices = [grantedA]; state.rootChoice = 'rt_a'; state.query = 'shared'; code.commit();
    const older = code.reload();
    delay = false; state.session.connectionEpoch++; state.session.epoch++;
    await code.reload();
    pending.resolve({ result: { roots: [grantedA] } }); await older;
    expect(state.rootChoices).toEqual([grantedB]);
    expect(state.scopeBlocked).toBe(true);
    expect(call.mock.calls.filter(([c]) => c === 'search.query')).toEqual([]);
  });

  it('requires a new choice after remount and does not replay an old global link', async () => {
    const call = vi.fn(async (command: string) => reply(command));
    const { state, code } = explorer(call);
    state.rootChoices = [grantedA]; state.rootChoice = 'rt_a'; state.query = 'shared'; code.commit();
    const cleanup = viewScript('explorer', state, 'rootsRequest++').effect() as unknown as () => void;
    state.session.state = 'unavailable'; state.session.connectionEpoch++; cleanup();
    expect(state.scopedSearchOpen).toBe(true);
    // A fresh instance keeps only the boolean intent, never the old root ID or results.
    const next = explorer(call);
    next.state.scopedSearchOpen = next.state.reconnectScopePending = next.state.scopeBlocked = next.state.searching = true;
    next.state.rootChoice = null; next.state.route.search = 'q=shared';
    next.code.effect();
    await vi.waitFor(() => expect(next.state.rootsLoading).toBe(false));
    expect(call.mock.calls.filter(([c]) => c === 'search.query')).toEqual([]);
    expect(next.state.rootChoice).toBeNull();
    next.state.route.search = 'q=another'; next.code.effect();
    await vi.waitFor(() => expect(call.mock.calls.filter(([c]) => c === 'search.query')).toHaveLength(1));
    expect(next.state.submittedRoot).toBeNull();
  });

  it('keeps partial empty coverage, chosen-scope presets and clear-search honest', async () => {
    const call = vi.fn(async (command: string) => command === 'search.query'
      ? { result: { ...searchExample, hits: [], partial: true } } : reply(command));
    const { state, code } = explorer(call);
    state.rootChoices = [grantedA]; state.rootChoice = 'rt_a';
    code.preset('ext:iso size:>1gb');
    await vi.waitFor(() => expect(state.busy).toBe(false));
    expect(call.mock.calls[0]![0]).toBe('search.query');
    expect(state.submittedRoot).toEqual(grantedA);
    expect(code.evaluate('scope')).toMatchObject({ partial: true });
    expect(state.rows).toEqual([]);
    code.clearSearch();
    expect(state.searching).toBe(false);
    expect(state.scopedSearchOpen).toBe(false);
    expect(state.rootChoice).toBe('rt_a');
    state.route.search = 'q=shared'; code.effect();
    await vi.waitFor(() => expect(state.searching).toBe(true));
    expect(state.submittedRoot).toBeNull();
    expect(state.rootChoice).toBe('');
  });
});

const rootA = { id: 'root_a', name: 'Synthetic A' }, rootB = { id: 'root_b', name: 'Synthetic B' };
const roots = (...items: typeof rootA[]) => ({ nodes: [{ node_id: 'volume_a', name: 'Synthetic A', kind: 'volume' }, ...items.map(r => ({ node_id: r.id, name: r.name, kind: 'root' }))] });
const children = { generation: 'g1', items: [], next_cursor: null, total: 0, budget_hit: false };

describe('Explorer starting points after invalidation', () => {
  it.each([false, true])('removes a revoked sibling while preserving the current trail and searching=%s', async searching => {
    let revoked = false;
    const call = vi.fn(async (command: string) => ({ result: command === 'roots.list' ? rootList : command === 'tree.slice'
      ? revoked ? roots(rootA) : roots(rootA, rootB)
      : command === 'search.query' ? searchExample : children }));
    const { state, code } = explorer(call);
    expect(await code.loadStarts()).toBe(true);
    expect(state.starts).toEqual([rootA, rootB]);
    state.trail = [rootA, { id: 'child_a', name: 'Synthetic child' }];
    state.searching = searching;
    state.query = 'report';
    state.extension = 'docx';
    const trail = [...state.trail];
    revoked = true;
    state.session.epoch++;
    code.effect();
    await vi.waitFor(() => expect(state.starts).toEqual([rootA]));
    await vi.waitFor(() => expect(state.busy).toBe(false));
    expect(state.trail).toEqual(trail);
    expect(state.searching).toBe(searching);
    expect(state.query).toBe('report');
    expect(state.extension).toBe('docx');
    expect(call.mock.calls.map(args => args[0]).filter(c => c !== 'node.inspect').at(-1)).toBe(searching ? 'search.query' : 'tree.children'); // the root binding read is background bookkeeping
  });

  const inspected = (path: string) => ({ display_path: { text: path, truncated: false } });

  it('binds the root it lands on to its granted path, so a restart that re-mints every ID still restores the trail (#198)', async () => {
    const afterRestart = { id: 'root_after_restart', name: 'Synthetic A' }, other = { id: 'root_other', name: 'Synthetic A' };
    let restarted = false;
    const call = vi.fn(async (command: string, req: { node_id?: string }) => ({ result: command === 'roots.list' ? rootList : command === 'tree.slice' ? roots(...(restarted ? [other, afterRestart] : [rootA]))
      : command === 'node.inspect' ? inspected(req.node_id === other.id ? 'synthetic/other' : 'synthetic/a')
      : { ...children, items: [{ node_id: restarted ? 'child_after' : 'child_a', name: 'Synthetic child', kind: 'dir' }] } }));
    const { state, code } = explorer(call);
    state.trail = [{ ...rootA }];
    await code.show();
    await vi.waitFor(() => expect(state.trail[0]).toMatchObject({ root: 'synthetic/a' })); // fails if the binding call is removed
    state.trail = [...state.trail, { id: 'child_a', name: 'Synthetic child' }];
    restarted = true;
    expect(await code.loadStarts({ lost: 'Synthetic child', saved: [...state.trail], focus: null })).toBe(true);
    expect(state.trail.map(c => c.id)).toEqual([afterRestart.id, 'child_after']);
    expect(state.notice).toContain('location was restored');
    expect(state.gone).toBeNull();
  });

  it('does not tell the reader a different root of the same name was restored (#198)', async () => {
    const twin = { id: 'root_twin', name: 'Synthetic A' };
    const call = vi.fn(async (command: string, req: { node_id?: string }) => ({ result: command === 'roots.list' ? rootList : command === 'tree.slice' ? roots(twin)
      : command === 'node.inspect' ? inspected('synthetic/twin') : { ...children, items: req.node_id === twin.id ? [{ node_id: 'child_t', name: 'Synthetic child', kind: 'dir' }] : [] } }));
    const { state, code } = explorer(call);
    const saved = [{ ...rootA, root: 'synthetic/a' }, { id: 'child_a', name: 'Synthetic child' }];
    expect(await code.loadStarts({ lost: 'Synthetic child', saved, focus: null })).toBe(true);
    expect(state.trail.map(c => c.id)).toEqual([twin.id]); // the first start, not a restored location
    expect(state.notice).toBe('');
    expect(state.gone).toEqual({ lost: 'Synthetic child', now: null });
  });

  it('drops unavailable starting points when their refresh fails', async () => {
    let fail = false;
    const { state, code } = explorer(vi.fn(async (command: string) => {
      if (command === 'tree.slice' && fail) throw new Error('synthetic offline catalogue');
      return { result: command === 'roots.list' ? rootList : command === 'tree.slice' ? roots(rootA, rootB) : children };
    }));
    await code.loadStarts();
    fail = true;
    code.effect();
    await vi.waitFor(() => expect(state.starts).toEqual([]));
    await vi.waitFor(() => expect(state.error).toContain('synthetic offline catalogue'));
    fail = false;
    code.reload(); // the "Try again" button
    await vi.waitFor(() => expect(state.starts).toEqual([rootA, rootB]));
  });

  it('preserves a folder navigation error when the Atlas refresh fails', async () => {
    const call = vi.fn(async (command: string) => {
      if (command === 'tree.slice') throw new Error('Synthetic Atlas failure');
      return { result: command === 'roots.list' ? rootList : children };
    });
    const { state, code } = explorer(call);
    state.trail = [rootA];
    await code.reload();
    expect(state.error).toBe('Synthetic Atlas failure');
    expect(state.busy).toBe(false);
    expect(state.trail).toEqual([rootA]);
    expect(call.mock.calls.filter(([command]) => command === 'tree.children' || command === 'search.query')).toEqual([]);
  });

  it('does not let a delayed starting-point response rewind a newer search', async () => {
    const pending = deferred<{ result: ReturnType<typeof roots> }>();
    let delay = false;
    const { state, code } = explorer(vi.fn(async (command: string) => command === 'tree.slice'
      ? delay ? pending.promise : { result: roots(rootA, rootB) }
      : { result: command === 'search.query' ? searchExample : children }));
    await code.loadStarts();
    delay = true;
    code.effect();
    state.searching = true;
    state.query = 'newest';
    await code.show();
    pending.resolve({ result: roots(rootA) });
    await vi.waitFor(() => expect(state.starts).toEqual([rootA]));
    await vi.waitFor(() => expect(state.busy).toBe(false));
    expect(state.searching).toBe(true);
    expect(state.query).toBe('newest');
    expect(state.rows).toEqual(searchExample.hits.map(h => h.row));
  });

  it('aborts an obsolete root refresh without letting its late reply restore a revoked root', async () => {
    const pending = deferred<{ result: ReturnType<typeof roots> }>();
    const call = vi.fn()
      .mockImplementation(async (command: string) => ({ result: command === 'roots.list' ? rootList : command === 'tree.slice' ? roots(rootA) : children }));
    const { state, code } = explorer(call);
    await code.loadStarts();
    call.mockImplementationOnce(() => pending.promise);
    const older = code.loadStarts(undefined, true);
    const signal = (call.mock.calls.filter(args => args[0] === 'tree.slice').at(-1) as unknown as [string, unknown, { signal: AbortSignal }])[2].signal;
    code.effect();
    expect(signal.aborted).toBe(true);
    pending.resolve({ result: roots(rootA, rootB) });
    expect(await older).toBe(false);
    await vi.waitFor(() => expect(state.starts).toEqual([rootA]));
  });
});

describe('Explorer linked node is applied once per value (#1082)', () => {
  it('does not re-inspect a linked node after a reconnect, but applies a different or re-followed link', async () => {
    const call = vi.fn(async (command: string) => ({ result: command === 'roots.list' ? rootList : command === 'tree.slice' ? roots(rootA)
      : command === 'node.inspect' ? { display_path: { text: 'synthetic/a', truncated: false } } : children }));
    // The root binding also reads node.inspect for the starting root (background bookkeeping): count only linked nodes.
    const inspectedNodes = () => (call.mock.calls as unknown as Array<[string, { node_id: string }]>)
      .filter(args => args[0] === 'node.inspect' && args[1].node_id.startsWith('nd_')).map(args => args[1].node_id);
    const settle = () => new Promise(resolve => setTimeout(resolve, 10));
    const { state, code } = explorer(call);
    state.route.search = 'node=nd_a';
    code.effect();
    await vi.waitFor(() => expect(inspectedNodes()).toEqual(['nd_a']));
    await settle();
    state.session.epoch++; // reconnect: the reader may have inspected something else since
    code.effect();
    await settle();
    expect(inspectedNodes()).toEqual(['nd_a']);
    state.route.search = 'node=nd_b';
    code.effect();
    await vi.waitFor(() => expect(inspectedNodes()).toEqual(['nd_a', 'nd_b']));
    state.route.search = '';
    code.effect();
    await settle();
    state.route.search = 'node=nd_b';
    code.effect();
    await vi.waitFor(() => expect(inspectedNodes()).toEqual(['nd_a', 'nd_b', 'nd_b']));
  });

  it('inspects the linked node again when a reconnect aborts it before it settles', async () => {
    const pending = deferred<{ result: unknown }>();
    let first = true;
    const call = vi.fn(async (command: string, params: { node_id?: string }) => {
      if (command === 'node.inspect' && params.node_id?.startsWith('nd_') && first) { first = false; return pending.promise; }
      return { result: command === 'roots.list' ? rootList : command === 'tree.slice' ? roots(rootA)
        : command === 'node.inspect' ? { display_path: { text: 'synthetic/a', truncated: false } } : children };
    });
    const inspectedNodes = () => (call.mock.calls as unknown as Array<[string, { node_id: string }]>)
      .filter(args => args[0] === 'node.inspect' && args[1].node_id.startsWith('nd_')).map(args => args[1].node_id);
    const { state, code } = explorer(call);
    state.route.search = 'node=nd_a';
    code.effect();
    await vi.waitFor(() => expect(inspectedNodes()).toEqual(['nd_a']));
    state.session.epoch++; state.session.connectionEpoch++; // reconnect while node.inspect is in flight
    code.effect();
    await vi.waitFor(() => expect(inspectedNodes()).toEqual(['nd_a', 'nd_a']));
    pending.resolve({ result: { display_path: { text: 'stale', truncated: false } } });
  });

  it('does not re-apply a pending link the reader superseded, even when the aborted call never settles', async () => {
    const never = new Promise<never>(() => {}); // a transport that ignores AbortSignal (Tauri)
    let first = true;
    const call = vi.fn(async (command: string, params: { node_id?: string }) => {
      if (command === 'node.inspect' && params.node_id === 'nd_a' && first) { first = false; return never; }
      return { result: command === 'roots.list' ? rootList : command === 'tree.slice' ? roots(rootA)
        : command === 'node.inspect' ? { display_path: { text: 'synthetic/b', truncated: false } } : children };
    });
    const inspectedNodes = () => (call.mock.calls as unknown as Array<[string, { node_id: string }]>)
      .filter(args => args[0] === 'node.inspect' && args[1].node_id.startsWith('nd_')).map(args => args[1].node_id);
    const { state, code } = explorer(call);
    state.route.search = 'node=nd_a';
    code.effect();
    await vi.waitFor(() => expect(inspectedNodes()).toEqual(['nd_a']));
    await code.evaluate("inspect('nd_b')"); // the reader inspects another row while the link is pending
    state.session.epoch++; state.session.connectionEpoch++; // then a reconnect
    code.effect();
    await new Promise(resolve => setTimeout(resolve, 10));
    expect(inspectedNodes()).toEqual(['nd_a', 'nd_b']);
  });
});

type TodayCode = { load(): Promise<void>; loadReclaim(ids: string[]): Promise<void>; loadNewSince(ids: string[]): Promise<void>; effect(): void; onEvent(ev: { event: string }): void };

function today(call: ReturnType<typeof vi.fn>) {
  const state = {
    session: { client: { call }, epoch: 0, connectionEpoch: 0, handle: (e: Error) => e.message },
    scans: { settled: 0 }, untrack, alive: true, ticket: 0, reclaimTicket: 0, newSinceTicket: 0, started: false, timer: undefined,
    JOBS_LIMIT: 100, REFRESH_MS: 250,
    roots: null as unknown, alerts: null as unknown, jobs: null as unknown, reclaim: new Map<string, unknown>(), failedReclaim: 0,
    loadProblems: [] as string[], reclaimProblems: [] as string[], loaded: false, refreshed: 0,
    newSince: new Map<string, unknown>(), newSinceRead: false, failedNewSince: 0, newSinceProblems: [] as string[],
    askedKey: null as string | null, askedConnection: -1, newSinceKey: null as string | null, turns: new Turns(), planning: null, loading: null,
  };
  return { state, code: viewScript('today', state, 'session.epoch') as unknown as TodayCode };
}

const todayReply = (root: string) => async (command: string) => ({
  result: command === 'roots.list' ? { roots: [{ root_id: root }] } : command === 'jobs.list' ? { jobs: [] } : { items: [] },
});

describe('Today loads', () => {
  it('lets a stale load never overwrite a newer one', async () => {
    const old = deferred<unknown>();
    const call = vi.fn(todayReply('rt_new'));
    call.mockImplementationOnce(() => old.promise as never); // the first load's roots.list is still in flight
    const { state, code } = today(call);
    const older = code.load();
    await code.load();
    expect(state.roots).toEqual([{ root_id: 'rt_new' }]);
    old.resolve({ result: { roots: [{ root_id: 'rt_old' }] } });
    await older;
    expect(state.roots).toEqual([{ root_id: 'rt_new' }]);
    expect(state.refreshed).toBe(1);
  });

  it('drops a load that finishes after the connection changed', async () => {
    const reply = deferred<unknown>();
    const { state, code } = today(vi.fn(() => reply.promise as never));
    const loading = code.load();
    state.session.connectionEpoch++;
    reply.resolve({ result: { roots: [], jobs: [], items: [] } });
    await loading;
    expect(state.loaded).toBe(false);
    expect(state.roots).toBeNull();
  });

  it('lets the plans of drives that are no longer the ones never overwrite newer ones', async () => {
    const old = deferred<unknown>();
    const call = vi.fn(async () => ({ result: 'new_plan' }));
    call.mockImplementationOnce(() => old.promise as never);
    const { state, code } = today(call);
    const older = code.loadReclaim(['vo_a']);
    await code.loadReclaim(['vo_b']);
    old.resolve({ result: 'old_plan' });
    await older;
    expect([...state.reclaim]).toEqual([['vo_b', 'new_plan']]);
  });

  it('drops a reclaim read that finishes after the connection changed, though the client object is the same', async () => {
    const reply = deferred<unknown>();
    const { state, code } = today(vi.fn(() => reply.promise as never));
    const loading = code.loadReclaim(['vo_a']);
    state.session.connectionEpoch++;
    reply.resolve({ result: 'plan_from_the_old_engine' });
    await loading;
    expect(state.reclaim.size).toBe(0);
  });

  it('keeps reading during a long burst: job.state every 100 ms for 2 s still reads once per window', async () => {
    vi.useFakeTimers();
    try {
      const call = vi.fn(todayReply('rt_a'));
      const { code } = today(call);
      code.effect();
      expect(call).toHaveBeenCalledTimes(1);
      for (let t = 0; t < 2000; t += 100) {
        code.onEvent({ event: 'job.state' });
        await vi.advanceTimersByTimeAsync(100);
      }
      const reads = (call.mock.calls.length - 3) / 3; // reads after the first, while the burst was still running
      expect(reads).toBeGreaterThanOrEqual(5); // a trailing debounce would have read 0 times
      expect(reads).toBeLessThanOrEqual(8); // about one per window, not one per event (19)
    } finally {
      vi.useRealTimers();
    }
  });

  it('lets a stale new-since read never overwrite a newer one, and asks for the baseline default with a one-row limit', async () => {
    const old = deferred<unknown>();
    const call = vi.fn(async () => ({ result: 'new_answer' }));
    call.mockImplementationOnce(() => old.promise as never);
    const { state, code } = today(call);
    const older = code.loadNewSince(['rt_a']);
    await code.loadNewSince(['rt_a']);
    old.resolve({ result: 'old_answer' });
    await older;
    expect([...state.newSince]).toEqual([['rt_a', 'new_answer']]);
    expect(state.newSinceRead).toBe(true);
    expect(call).toHaveBeenLastCalledWith('changes.new_since', { root_id: 'rt_a', baseline_run: null, limit: 1 });
  });

  it('re-reads what is new only when a folder scan or the connection changes, never on a plain tree invalidation', async () => {
    const call = vi.fn(async () => ({ result: 'answer' }));
    const { state } = today(call);
    const { effect: run } = viewScript('today', state, 'newSinceKey') as unknown as { effect(): void };
    const effect = async () => { run(); await new Promise((done) => setTimeout(done)); }; // each read is answered
    await effect(); // folders not read yet: nothing to ask
    expect(call).not.toHaveBeenCalled();
    state.newSinceKey = 'rt_a|complete|1|t1';
    await effect();
    expect(call).toHaveBeenCalledTimes(1);
    for (let n = 0; n < 5; n++) { state.session.epoch++; await effect(); } // tree.invalidated bumps the epoch about twice a second per root
    expect(call).toHaveBeenCalledTimes(1);
    state.newSinceKey = 'rt_a|scanning|1|t1'; // a scan starts
    await effect();
    expect(call).toHaveBeenCalledTimes(2);
    state.session.epoch++; await effect();
    expect(call).toHaveBeenCalledTimes(2);
    state.newSinceKey = 'rt_a|complete|2|t2'; // and ends
    await effect();
    expect(call).toHaveBeenCalledTimes(3);
    state.session.connectionEpoch++; // a new connection or a restarted engine
    state.session.epoch++; await effect();
    expect(call).toHaveBeenCalledTimes(4);
  });

  it('drops a new-since read that finishes after the connection changed, and stays unread', async () => {
    const reply = deferred<unknown>();
    const { state, code } = today(vi.fn(() => reply.promise as never));
    const loading = code.loadNewSince(['rt_a']);
    state.session.connectionEpoch++;
    reply.resolve({ result: 'answer_from_the_old_engine' });
    await loading;
    expect(state.newSince.size).toBe(0);
    expect(state.newSinceRead).toBe(false);
  });

  it('keeps a folder whose new-since read failed as unread, replaces the errors each round and reads nothing for no folders', async () => {
    const call = vi.fn(async (_c: string, p: { root_id: string }) => {
      if (p.root_id === 'rt_bad') throw new Error('new files unreadable');
      return { result: 'answer' };
    });
    const { state, code } = today(call as never);
    await code.loadNewSince(['rt_a', 'rt_bad']);
    await code.loadNewSince(['rt_a', 'rt_bad']);
    expect([...state.newSince]).toEqual([['rt_a', 'answer'], ['rt_bad', null]]);
    expect(state.failedNewSince).toBe(1);
    expect(state.newSinceProblems).toEqual(['new files unreadable']);
    call.mockClear();
    await code.loadNewSince([]);
    expect(call).not.toHaveBeenCalled();
    expect(state.newSince.size).toBe(0);
    expect(state.failedNewSince).toBe(0);
    expect(state.newSinceProblems).toEqual([]);
    expect(state.newSinceRead).toBe(true);
  });

  it('replaces reclaim errors each round instead of piling them up', async () => {
    const call = vi.fn(async () => { throw new Error('plan unreadable'); });
    const { state, code } = today(call);
    await code.loadReclaim(['vo_a']);
    await code.loadReclaim(['vo_a']);
    expect(state.reclaimProblems).toEqual(['plan unreadable']);
    call.mockImplementation(async () => ({ result: 'plan' }) as never);
    await code.loadReclaim(['vo_a']);
    expect(state.reclaimProblems).toEqual([]);
  });

  it('reads at once, then coalesces a burst of scan-end triggers into one more read', async () => {
    vi.useFakeTimers();
    try {
      const call = vi.fn(todayReply('rt_a'));
      const { state, code } = today(call);
      code.effect();
      expect(call).toHaveBeenCalledTimes(1); // roots, then alerts, then jobs: the first read does not wait
      state.scans.settled++;
      code.effect(); // scans.settled
      code.onEvent({ event: 'job.state' }); // the same scan ending
      code.onEvent({ event: 'scan.progress' }); // not a trigger
      code.onEvent({ event: 'job.state' });
      expect(call).toHaveBeenCalledTimes(1);
      await vi.advanceTimersByTimeAsync(249);
      expect(call).toHaveBeenCalledTimes(3);
      await vi.advanceTimersByTimeAsync(1);
      expect(call).toHaveBeenCalledTimes(6); // one more read for the whole burst
      await vi.advanceTimersByTimeAsync(1000);
      expect(call).toHaveBeenCalledTimes(6);
    } finally {
      vi.useRealTimers();
    }
  });
});

/** The real client and desktop transport over a shell that refuses a fifth call in flight, as `native/src/lib.rs` does. */
async function desktop(took: (command: string) => number) {
  let flying = 0;
  const sent: { command: string; payload: Record<string, unknown>; at: number }[] = [], refused: string[] = [];
  const invoke = async (_: string, bytes: unknown) => {
    const { command, payload, request_id } = JSON.parse(new TextDecoder().decode(bytes as Uint8Array));
    if (flying === 4) { refused.push(command); throw 'busy: at most four calls in flight'; }
    flying++;
    sent.push({ command, payload, at: Date.now() });
    await new Promise((done) => setTimeout(done, took(command)));
    flying--;
    return { protocol: 'loomward/3', request_id, ok: true, result: { roots: [{ root_id: 'rt_a' }], jobs: [], items: [], nodes: [{ files: 7 }], of: payload.root_id ?? payload.volume_id }, meta: {} };
  };
  const client = new Client(await createTauriTransport({ invoke, Channel: class { onmessage = () => {}; } }));
  return { client, sent, refused, of: (command: string) => sent.filter((s) => s.command === command) };
}

describe('Today over the desktop shell, which refuses a fifth call in flight', () => {
  const folders = ['rt_1', 'rt_2', 'rt_3', 'rt_4', 'rt_5', 'rt_6'];
  beforeEach(() => { vi.useFakeTimers(); });
  afterEach(() => { vi.useRealTimers(); });
  async function page(took: (command: string) => number) {
    const shell = await desktop(took), { state, code } = today(vi.fn());
    state.session.client = shell.client as never;
    return { ...shell, state, code };
  }
  /** As the view's effect does it: a load that ends reads the plans again. */
  function plansAfterEachLoad(state: object, code: TodayCode, ids: string[]) {
    let n = 0;
    Object.defineProperty(state, 'refreshed', { get: () => n, set: (v: number) => { n = v; void code.loadReclaim(ids); } });
  }

  it('reads every one of six folders from an engine that needs 800 ms for each, and leaves room for a click', async () => {
    const { state, code, client, refused } = await page(() => 800);
    void code.loadNewSince(folders);
    void client.call('jobs.list', { limit: 1 });
    void client.call('volumes.list', {});
    await vi.advanceTimersByTimeAsync(5000);
    expect(refused).toEqual([]);
    expect([state.failedNewSince, state.newSinceProblems]).toEqual([0, []]);
    expect([...state.newSince].map(([id, a]) => [id, (a as { of: string }).of])).toEqual(folders.map((id) => [id, id]));
  });

  it('sends nothing more after the page was left, and its next visit waits for what still runs', async () => {
    const first = await page(() => 800);
    void first.code.loadNewSince(folders);
    void first.code.loadReclaim(['vo_a']);
    await vi.advanceTimersByTimeAsync(100);
    first.state.alive = false;
    const { state, code } = today(vi.fn());
    state.session.client = first.client as never;
    state.turns = first.state.turns; // one queue for the whole app
    void code.loadNewSince(['rt_9']);
    expect(first.sent).toHaveLength(2);
    await vi.advanceTimersByTimeAsync(5000);
    expect(first.sent.map((s) => s.payload.root_id)).toEqual(['rt_1', 'rt_2', 'rt_9']);
    expect([first.state.newSince.size, first.state.newSinceRead, state.newSince.size]).toEqual([0, false, 1]);
  });

  it('shows a plan that takes 2 s while a scan asks for a refresh all the time, and never has two of them running', async () => {
    const { state, code, of } = await page((command) => (command === 'reclaim.plan' ? 2000 : 5));
    plansAfterEachLoad(state, code, ['vo_a']);
    void code.load();
    for (let t = 0; t < 7000; t += 100) { code.onEvent({ event: 'job.state' }); await vi.advanceTimersByTimeAsync(100); }
    expect(state.reclaim.has('vo_a')).toBe(true);
    const at = of('reclaim.plan').map((s) => s.at);
    expect(at).toHaveLength(4); // at 0, 2, 4 and 6 s
    expect(at.slice(1).every((t, i) => t - at[i]! >= 2000)).toBe(true);
  });

  it('keeps landing its own loads while two slow plans hold their places', async () => {
    const { state, code, of } = await page((command) => (command === 'reclaim.plan' ? 4900 : 5));
    plansAfterEachLoad(state, code, ['vo_a', 'vo_b']);
    void code.load();
    await vi.advanceTimersByTimeAsync(1000);
    const before = state.refreshed;
    for (let t = 0; t < 3000; t += 100) { code.onEvent({ event: 'job.state' }); await vi.advanceTimersByTimeAsync(100); }
    expect(of('reclaim.plan')).toHaveLength(2); // the first round still runs
    expect(state.refreshed - before).toBeGreaterThanOrEqual(3);
    expect(state.loadProblems).toEqual([]);
  });

  it.each([800, 1500])('is told no gap that is not there: six folders, a plan, its own lists and the drives at %d ms each, during a scan', async (ms) => {
    const { state, code, client, refused } = await page(() => ms);
    plansAfterEachLoad(state, code, ['vo_a']);
    state.started = true;
    void code.load();
    void code.loadNewSince(folders);
    for (let t = 0; t < 30_000; t += 100) { if (t % 3000 === 0) void client.call('volumes.list', {}); code.onEvent({ event: 'job.state' }); await vi.advanceTimersByTimeAsync(100); }
    expect(refused).toEqual([]);
    expect([state.loadProblems, state.failedNewSince, state.failedReclaim, state.newSince.size]).toEqual([[], 0, 0, 6]);
    expect(state.refreshed).toBeGreaterThan(5);
  });

  it.each([
    ['at once on a new connection', 300, (s: ReturnType<typeof today>['state']) => { s.session.connectionEpoch++; }],
    ['after half a minute on the same one', 30_000, () => {}],
  ])('loads again though the last load never came back: %s', async (_, ms, change) => {
    const call = vi.fn((): Promise<unknown> => new Promise(() => {}));
    const { state, code } = today(call);
    state.started = true;
    void code.load();
    code.onEvent({ event: 'job.state' });
    await vi.advanceTimersByTimeAsync(1000);
    expect(call).toHaveBeenCalledTimes(1); // the refresh waits for the first load
    change(state);
    await vi.advanceTimersByTimeAsync(ms);
    expect(call).toHaveBeenCalledTimes(2);
  });

  it('asks once more after a round that a refresh fell into, then stops, and shows the older answer until then', async () => {
    const { state, code, of } = await page(() => 1000);
    void code.loadReclaim(['vo_a']);
    for (let n = 0; n < 3; n++) void code.loadReclaim(['vo_a']);
    await vi.advanceTimersByTimeAsync(1500);
    const shown = state.reclaim.get('vo_a');
    expect(shown).toBeTruthy();
    expect(of('reclaim.plan')).toHaveLength(2);
    await vi.advanceTimersByTimeAsync(5000);
    expect(state.reclaim.get('vo_a')).not.toBe(shown);
    expect(of('reclaim.plan')).toHaveLength(2);
  });

  it('drops a round of plans at once for other drives or another connection', async () => {
    const { state, code, of } = await page(() => 1000);
    void code.loadReclaim(['vo_a', 'vo_b', 'vo_c']);
    void code.loadReclaim(['vo_d']);
    await vi.advanceTimersByTimeAsync(1100);
    expect(state.reclaim.size).toBe(0);
    state.session.connectionEpoch++;
    void code.loadReclaim(['vo_d']);
    await vi.advanceTimersByTimeAsync(5000);
    expect(of('reclaim.plan').map((s) => s.payload.volume_id)).toEqual(['vo_a', 'vo_b', 'vo_d', 'vo_d']);
    expect([...state.reclaim.keys()]).toEqual(['vo_d']);
  });
});

/** A queue whose round is told as whole, but something happens before the page goes on with it. */
const lateTurns = (told: unknown, before: () => void) => ({ read: () => Promise.resolve([{ status: 'fulfilled', value: { result: told } }]).then((r) => { before(); return r; }) }) as unknown as Turns;

describe('Today when something happens between the last answer and the page', () => {
  it('keeps the round of plans that started meanwhile, and does not show the older answer', async () => {
    const { state, code } = today(vi.fn());
    let newer: Promise<unknown> | undefined;
    state.turns = lateTurns('older', () => {
      state.turns = new Turns();
      state.session.client = { call: async () => ({ result: 'newer' }) } as never;
      newer = code.loadReclaim(['vo_b']);
    });
    await code.loadReclaim(['vo_a']);
    expect(state.reclaim.size).toBe(0);
    await newer;
    expect([...state.reclaim]).toEqual([['vo_b', 'newer']]);
  });

  it.each([
    ['the page was left', (s: ReturnType<typeof today>['state']) => { s.alive = false; }],
    ['the connection is a new one', (s: ReturnType<typeof today>['state']) => { s.session.connectionEpoch++; }],
  ])('shows neither plans nor what is new once %s', async (_, change) => {
    const { state, code } = today(vi.fn());
    state.turns = lateTurns('older', () => change(state));
    await code.loadReclaim(['vo_a']);
    await code.loadNewSince(['rt_a']);
    expect([state.reclaim.size, state.newSince.size, state.newSinceRead]).toEqual([0, 0, false]);
  });
});

describe('Explorer submitted collection scope', () => {
  const collection = (id: string): Collection => ({ collection_id: id, name: 'Reading', kind: 'human', member_count: 100, logical_bytes: null, created_at: '2026-10-01T00:00:00Z' });
  const result = (id = 'co_1', cursor: string | null = 'next') => ({ collection_id: id, hits: searchExample.hits.slice(0, 1), total_members: 100, examined_members: 50, unavailable_members: 2, partial: true, budget_hit: false, next_cursor: cursor });

  it('freezes direct collection and predicates through an empty continuation page', async () => {
    const call = vi.fn(async (_command: string, _payload: Record<string, unknown>) => ({ result: { ...result(), hits: [] } }));
    const { state, code } = explorer(call);
    state.collectionChoices = [collection('co_1'), collection('co_2')];
    state.rootChoice = 'co_1'; state.query = 'report';
    expect(code.commit()).toBe(true);
    await code.show();
    state.rootChoice = 'co_2'; state.query = 'changed';
    await code.show(true);
    expect(call.mock.calls.map(c => c[0])).toEqual(['collections.search', 'collections.search']);
    expect(call.mock.calls[1]![1]).toMatchObject({ collection_id: 'co_1', text: 'report', cursor: 'next' });
    expect(state.rows).toEqual([]);
    expect(state.next).toBe('next');
    expect(state.collectionProgress).toEqual({ total: 100, examined: 100, unavailable: 4, partial: true });
  });

  it('drops a cancelled collection reply after a different scope wins', async () => {
    const late = deferred<{ result: ReturnType<typeof result> }>();
    const call = vi.fn((command: string, payload: Record<string, unknown>) => payload.collection_id === 'co_1' ? late.promise : Promise.resolve({ result: result('co_2', null) }));
    const { state, code } = explorer(call);
    state.collectionChoices = [collection('co_1'), collection('co_2')];
    state.rootChoice = 'co_1'; state.query = 'report'; expect(code.commit()).toBe(true);
    const old = code.show();
    state.rootChoice = 'co_2'; expect(code.commit()).toBe(true); await code.show();
    late.resolve({ result: { ...result(), hits: [] } }); await old;
    expect(state.submittedCollection?.collection_id).toBe('co_2');
    expect(state.rows).toHaveLength(1);
    expect(state.next).toBeNull();
  });

  it('keeps unknown scope blocked and permits an explicitly chosen empty direct collection query', () => {
    const call = vi.fn(); const { state, code } = explorer(call);
    state.rootChoice = 'co_missing'; state.query = 'report';
    expect(code.commit()).toBe(false); expect(call).not.toHaveBeenCalled();
    state.collectionChoices = [collection('co_1')]; state.rootChoice = 'co_1'; state.query = '';
    expect(code.commit()).toBe(true);
    expect(state.submittedCollection?.collection_id).toBe('co_1');
  });
});

it('Explorer keeps granted-root search usable when the optional collection list fails', async () => {
  const call = vi.fn(async (command: string) => {
    if (command === 'collections.list') throw new Error('Collections unavailable');
    if (command === 'roots.list') return { result: rootList };
    if (command === 'tree.slice') return { result: { nodes: [] } };
    return { result: searchExample };
  });
  const { state, code } = explorer(call);
  Object.assign(state.session, { info: { features: { collection_search: true } } });
  state.query = 'report'; expect(code.commit()).toBe(true);
  await code.reload();
  expect(state.rootProblem).toBe('');
  expect(state.collectionProblem).toBe('Collections unavailable');
  expect(state.rows).toEqual(searchExample.hits.map(h => h.row));
  expect(state.submittedCollection).toBeNull();
});

describe('Make room while the drives are read again', () => {
  const again = { root_id: 'rt_1', grant_state: 'active', volume_id: null, totals: null, display_path: { text: 'E:\\Picked Folder', truncated: false }, scan: { state: 'scanning', generation: '7', finished_at: null } };
  const room = (volumes: { items: unknown[] | null; error: string }) => {
    const plan = { pieces: [] };
    const state = {
      session: { client: { call: vi.fn(async () => ({ result: { roots: [again] } })) }, handle: (e: Error) => e.message }, untrack, tick: async () => {}, volumes,
      route: { search: '' }, scans: { view: () => ({ active: true }) }, LoomwardError, remeasured: new Set<string>(), kept: new Map(), of: ['rt_1'], again: vi.fn(), full: () => 0, passing: () => false, midway: () => false,
      ticket: 0, ended: 0, heard: 0, lookedAt: '', LOST_MS: 30_000, roots: [again], scope: 'unknown', what: plan as unknown, early: null, problem: '', touched: false, fresh: [], reading: true,
      get disks() { return volumes.items || volumes.error ? [{ id: 'unknown', roots: [again] }] : []; }, // as the view does it: a drive that is not known still has its folders
      get disk() { return this.disks.find((d) => d.id === this.scope) ?? null; },
    };
    return { plan, state, code: viewScript('room', state, 'scans.settled') };
  };

  it('keeps the plan while no drive is listed yet, and after they could not be read again', async () => {
    const volumes = { items: null, error: '' };
    const { plan, state, code } = room(volumes);
    await code.load();
    expect([state.what, state.scope]).toEqual([plan, 'unknown']);
    volumes.error = 'The drives could not be read.';
    code.effect();
    await vi.waitFor(() => expect(state.ended).toBe(2));
    expect([state.what, state.scope]).toEqual([plan, 'unknown']);
  });

  it('drops the plan when the drives are known and its own is not one of them', async () => {
    const { state, code } = room({ items: [], error: '' });
    state.scope = 'vo_gone';
    await code.load();
    expect([state.what, state.scope]).toEqual([null, 'unknown']);
  });
});

describe('Make room while many folders are read for the first time', () => {
  const folder = (n: number) => ({ root_id: `rt_${n}`, display_path: { text: `E:\\Folder ${n}`, truncated: false } });
  beforeEach(() => { vi.useFakeTimers(); vi.stubGlobal('document', { hidden: false }); });
  afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); });
  async function room(count: number, slow = 800) {
    const shell = await desktop(() => slow);
    const state = {
      session: { client: shell.client, connectionEpoch: 0 }, turns: new Turns(), alive: true, peeking: false, what: null as unknown, problem: '', scope: 'vo_e',
      fresh: Array.from({ length: count }, (_, i) => folder(i)), early: null as { of: string[]; files: number } | null, get found() { return this.early; },
      within: () => false, filling: (read: unknown[]) => ({ pieces: read }),
    };
    const code = viewScript('room', state, 'scans.settled');
    return { ...shell, state, peek: () => void code.evaluate('peek()') };
  }

  it('is refused nothing, counts every folder, and shows the first ones before the last is read', async () => {
    const { state, peek, refused } = await room(9);
    peek();
    await vi.advanceTimersByTimeAsync(900);
    expect(state.early?.files).toBe(14); // two of nine
    await vi.advanceTimersByTimeAsync(5000);
    expect(state.early).toMatchObject({ files: 63, of: state.fresh.map((r) => r.root_id) });
    expect(refused).toEqual([]);
    peek(); // a later look replaces the whole list, never by a part of it
    await vi.advanceTimersByTimeAsync(900);
    expect(state.early?.files).toBe(63);
  });

  it.each([
    ['the page was left', (s: Awaited<ReturnType<typeof room>>['state']) => { s.alive = false; }],
    ['another drive was picked', (s) => { s.scope = 'vo_f'; }],
    ['the plan is there', (s) => { s.what = {}; }],
    ['the connection is a new one', (s) => { s.session.connectionEpoch++; }],
    ['one of the folders has been read to its end', (s) => { s.fresh = s.fresh.slice(1); }],
    ['nobody can see the page', () => { vi.stubGlobal('document', { hidden: true }); }],
  ])('sends and shows nothing more once %s', async (_, change) => {
    const { state, peek, sent } = await room(6);
    peek();
    await vi.advanceTimersByTimeAsync(100);
    change(state);
    await vi.advanceTimersByTimeAsync(5000);
    expect(sent).toHaveLength(2);
    expect(state.early).toBeNull();
    expect(state.peeking).toBe(false);
  });

  it('shows no sums so far once the plan came between the last answer and the page', async () => {
    const { state, peek } = await room(1);
    const { read } = state.turns;
    state.turns.read = ((...a: Parameters<Turns['read']>) => read.apply(state.turns, a).then((told) => { state.what = {}; return told; })) as Turns['read'];
    peek();
    await vi.advanceTimersByTimeAsync(5000);
    expect(state.early).toBeNull();
    expect(state.peeking).toBe(false);
  });
});

describe('Make room over an engine that takes longer than the time between two readings of the drives', () => {
  const E = { volume_id: 'vo_e', online: true, capacity_bytes: '1000', free_bytes: '100' };
  beforeEach(() => { vi.useFakeTimers(); });
  afterEach(() => { vi.useRealTimers(); });
  /** The page as the app runs it: everything that comes in about the drives runs its effect, whether it says something new or not. */
  async function room(count: number, slow: number | ((command: string) => number)) {
    const shell = await desktop(typeof slow === 'number' ? () => slow : slow);
    const roots = Array.from({ length: count }, (_, n) => ({ root_id: `rt_${n}`, grant_state: 'active', volume_id: 'vo_e', totals: {}, display_path: { text: `E:\\Folder ${n}`, truncated: false }, scan: { state: 'complete', generation: '7', finished_at: '2026-10-01T00:00:00Z' } }));
    const lost = { calls: 0 }, call = shell.client.call.bind(shell.client) as (...a: unknown[]) => Promise<unknown>;
    const state = {
      session: { connectionEpoch: 0, handle: (e: Error) => e.message, client: { call: async (...a: unknown[]) => { if (lost.calls && lost.calls--) return new Promise(() => {}); const r = await call(...a); return a[0] === 'roots.list' ? { result: { roots } } : r; } } },
      untrack, tick: async () => {}, volumes: { items: [E] as (typeof E)[] | null, error: '', poll: vi.fn() }, route: { search: '' }, scans: { settled: 0 }, LoomwardError,
      remeasured: new Set<string>(), kept: new Map(), of: [] as string[], full: () => 0, passing: () => false, midway: () => false, within: () => false, kindOf: () => ({ move: 'yours', text: '' }), suggest: () => [],
      filling: (read: { root: { root_id: string } }[]) => ({ pieces: read.map((r) => ({ id: r.root.root_id, bytes: 1n, kids: [] })) }), space: null, kinds: null as unknown, missed: [] as string[], since: '',
      ticket: 0, ended: 0, heard: 0, lookedAt: '', LOST_MS: 30_000, roots: null as unknown, scope: '', what: null as { pieces: { id: string }[] } | null, early: null, problem: '', touched: false, chosen: new Set<string>(), fresh: [], reading: false,
      get disks() { return (this.volumes.items ?? []).map((v) => ({ id: v.volume_id, roots })); }, get disk() { return this.disks.find((d) => d.id === this.scope) ?? null; },
    };
    const code = viewScript('room', state, 'scans.settled');
    const drives = (items: (typeof E)[] | null = [{ ...E }]) => { state.volumes.items = items; code.effect(); };
    /** Lets time pass while the drives are read again and again. */
    const pass = async (ms: number, every: number) => { for (let t = 0; t < ms; t += every) { await vi.advanceTimersByTimeAsync(every); drives(); } };
    code.effect();
    return { ...shell, state, code, drives, pass, lost };
  }

  it.each([
    ['six folders at 2 s each', 6, 2000, 10_000, 20_000],
    ['twenty-four folders at 0.8 s each', 24, 800, 10_000, 30_000],
    ['twenty-four folders at 2 s each', 24, 2000, 10_000, 60_000],
    ['six folders at 2 s each while a scan has the drives read every 3 s', 6, 2000, 3000, 21_000],
  ])('shows the list of %s', async (_, count, slow, every, within) => {
    const { state, pass } = await room(count, slow);
    await pass(within, every);
    expect(state.what?.pieces).toHaveLength(count);
  });

  it('takes a drive that only got fuller for no news, and looks again at the next reading once the list is there', async () => {
    const { state, drives, of } = await room(2, 1000);
    await vi.advanceTimersByTimeAsync(1500);
    drives([{ ...E, free_bytes: '90' }]);
    await vi.advanceTimersByTimeAsync(4000);
    expect([of('roots.list').length, state.what?.pieces.length]).toEqual([1, 2]);
    drives();
    expect(of('roots.list')).toHaveLength(2);
  });

  it.each([
    ['the drive was unplugged', (s: Awaited<ReturnType<typeof room>>) => s.drives([{ ...E, online: false }])],
    ['another drive came', (s) => s.drives([E, { ...E, volume_id: 'vo_f' }])],
    ['a scan ended', (s) => { s.state.scans.settled++; s.code.effect(); }],
    ['the connection is a new one', (s) => { s.state.session.connectionEpoch++; s.drives(); }],
  ] as [string, (s: Awaited<ReturnType<typeof room>>) => void][])('starts over at once when %s', async (_, change) => {
    const page = await room(3, 1000);
    await vi.advanceTimersByTimeAsync(1500);
    change(page);
    expect(page.of('roots.list')).toHaveLength(2);
    await vi.advanceTimersByTimeAsync(900);
    expect(page.of('tree.slice')).toHaveLength(1); // of the first look nothing more is sent, and its answer counts for nothing
    expect(page.state.what).toBeNull();
  });

  it('does not give up on the kinds of files while they are still coming in', async () => {
    let n = 0; // as over HTTP, which sends six at a time and refuses none
    const { state, pass } = await room(1, 10), call = state.session.client.call;
    state.filling = () => ({ pieces: Array.from({ length: 24 }, (_, i) => ({ id: `nd_${i}`, bytes: 1n, kids: [] })) });
    state.session.client.call = async (...a) => { if (a[0] !== 'stats.breakdown') return call(...a); await new Promise((done) => setTimeout(done, 9000 * (1 + Math.floor((n++ % 24) / 6)))); return { result: {} }; };
    await pass(42_000, 3000);
    expect(state.what?.pieces).toHaveLength(24);
  });

  it('does not wait for ever for an answer that got lost', async () => {
    const { state, pass, lost } = await room(2, 10);
    lost.calls = 1; // the first folder's
    await pass(30_000, 10_000);
    expect(state.what).toBeNull();
    await pass(20_000, 10_000);
    expect(state.what?.pieces).toHaveLength(2);
  });
});
