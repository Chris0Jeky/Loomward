// hunt: faults in the pages used daily (not Explorer, Atlas, Observatory, Copy, Restore). Every test named '...' fails on
// today's code; each has a control assertion before the failing one. `$effect` is run by hand as Svelte does it: cleanup, then body.
import { readFileSync } from 'node:fs';
import ts from 'typescript';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { AskStatus, AskTurnRecord, EventEnvelope, Job, SessionInfo } from '../../src/lib/contracts.gen';
import { Follow } from '../../src/lib/stores/follow';
import { scans, stuckLine } from '../../src/lib/stores/scan.svelte';
import { session } from '../../src/lib/stores/session.svelte';
import { volumes } from '../../src/lib/stores/volumes.svelte';
import { Duplicates } from '../../src/lib/stores/duplicates.svelte';
import { Updates, type Invoke, type UpdateStatus } from '../../src/lib/stores/updates.svelte';
import { LoomwardError, type Client } from '../../src/lib/transport/client';
import { createMockTransport } from '../../src/lib/transport/mock';
import { Client as RealClient } from '../../src/lib/transport/client';
import * as access from '../../src/views/agent-access/model';
import * as alertModel from '../../src/views/alerts/model';
import * as backupModel from '../../src/views/backups/model';
import * as reclaimModel from '../../src/views/reclaim/model';
import { providerOf } from '../../src/views/ask/model';
import { HistoryPanel } from '../../src/views/review/history.svelte';
import { ReviewQueue } from '../../src/views/review/queue.svelte';
import { ProcessTable } from '../../src/views/companion/table.svelte';
import alertReport from '../../../contracts/v3/examples/commands/alerts.list.result.json';
import appsPage from '../../../contracts/v3/examples/commands/apps.list.result.json';
import backupList from '../../../contracts/v3/examples/commands/backups.list.result.json';
import clientList from '../../../contracts/v3/examples/commands/clients.list.result.json';
import clutterReport from '../../../contracts/v3/examples/commands/clutter.developer.result.json';
import learningQueue from '../../../contracts/v3/examples/commands/learning.queue.result.json';
import learningStatus from '../../../contracts/v3/examples/commands/learning.status.result.json';
import reclaimPlan from '../../../contracts/v3/examples/commands/reclaim.plan.result.json';
import rootList from '../../../contracts/v3/examples/commands/roots.list.result.json';

type Effect = () => void | (() => void);
interface Code { effect(containing: string): Effect; evaluate(expression: string): any; [fn: string]: any }

/** As viewScript in view-races.test.ts: the real functions and effects of a component, over state given by the test. */
function component(path: string, state: Record<string, any>): { code: Code; source: string } {
  const source = readFileSync(new URL(`../../src/${path}`, import.meta.url), 'utf8');
  const script = source.match(/<script lang="ts">([\s\S]*?)<\/script>/)![1]!;
  const file = ts.createSourceFile('view.ts', script, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS);
  const functions: string[] = [], names: string[] = [], effects: string[] = [], consts: [string, string][] = [];
  for (const node of file.statements) {
    if (ts.isFunctionDeclaration(node) && node.name) { functions.push(node.getText(file)); names.push(node.name.text); }
    else if (ts.isVariableStatement(node)) {
      for (const d of node.declarationList.declarations) if (ts.isIdentifier(d.name) && !(d.name.text in state)) {
        const value = d.initializer?.getText(file) ?? '';
        state[d.name.text] = undefined;
        const plain = /^\$state(?:<.*>)?\(([\s\S]*)\)$/.exec(value)?.[1] ?? value;
        if (/^(-?\d+|'[^']*'|\[\]|null|true|false)$/.test(plain)) state[d.name.text] = new Function(`return ${plain}`)();
        else if (/^\$derived(\.by)?\(|^new Follow\(|^\([^)]*\) =>/.test(value)) consts.push([d.name.text, value]);
      }
    } else if (ts.isExpressionStatement(node) && ts.isCallExpression(node.expression) && node.expression.expression.getText(file) === '$effect') {
      effects.push(node.expression.arguments[0]!.getText(file));
    }
  }
  const js = ts.transpileModule(`${functions.join('\n')}\nreturn { ${names.join(',')}, effects: [${effects.join(',')}], evaluate: expression => eval(expression) };`, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.None },
  }).outputText;
  state.Follow = Follow;
  const made = new Function('state', `with (state) { return (() => { ${js} })(); }`)(state);
  for (const [name, value] of consts) {
    const code = `(${ts.transpile(value.replace(/^\$derived(\.by)?/, ''), { target: ts.ScriptTarget.ES2022 }).replace(/;\s*$/, '')})`;
    if (value.startsWith('$derived')) Object.defineProperty(state, name, { get: () => made.evaluate(value.startsWith('$derived.by') ? `${code}()` : code), set: () => {}, configurable: true, enumerable: true });
    else state[name] = made.evaluate(code);
  }
  return { source, code: { ...made, effect: (containing: string) => {
    const at = effects.findIndex((e) => e.includes(containing));
    if (at < 0) throw new Error(`no effect containing ${containing} in ${path}`);
    return made.effects[at];
  } } };
}

const untrack = <T>(fn: () => T) => fn();
const tick = async () => {};
const flush = async () => { for (let i = 0; i < 12; i++) await Promise.resolve(); };
const deferred = <T = any>() => { let resolve!: (v: T) => void, reject!: (e: unknown) => void; const promise = new Promise<T>((r, f) => { resolve = r; reject = f; }); return { promise, resolve, reject }; };
const refusal = (code: string, message: string) => new LoomwardError({ code, message, retryable: true, detail: null } as never);
const fakeSession = (call: unknown, over = {}) => ({ client: { call }, epoch: 0, connectionEpoch: 0, state: 'connected', datasetClass: 'personal', info: { adapter: 'tauri' }, handle: vi.fn((e: Error) => e.message), ...over });
/**
 * Runs an effect that reads session.epoch; `bump` is one tree.invalidated of a scan: the epoch moves, the connection does not.
 * An effect that reads something derived from it runs again only when that has changed: `reads`.
 */
function mount(state: any, effect: Effect, reads: () => unknown = () => state.session.epoch) {
  let clean = effect(), at = reads();
  const bump = () => { state.session.epoch++; if (reads() === at) return; at = reads(); if (clean) clean(); clean = effect(); };
  return { bump, stop: () => { if (clean) clean(); }, reconnect: () => { state.session.connectionEpoch++; bump(); } };
}
const later = <T>(ms: number, value: T) => new Promise<T>((r) => { setTimeout(() => r(value), ms); });

describe('choices and open panels while a scan runs (tree.invalidated twice a second)', () => {
  it('Agent access keeps the ticked folders and the open revocation', async () => {
    const roots = { roots: rootList.roots.map((r) => ({ ...r, grant_state: 'active' })) };
    const call = vi.fn(async (c: string) => ({ result: c === 'clients.list' ? clientList : roots }));
    const state: any = { ...access, session: fakeSession(call), untrack, tick, access: access.accessState(), name: '', selectedRoots: [], selectedFields: [], expiry: '', showError: String };
    const { code } = component('views/agent-access/View.svelte', state);
    const page = mount(state, code.effect('session.epoch'));
    await flush();
    state.name = 'claude'; state.selectedRoots = [roots.roots[0]!.root_id]; state.selectedFields = ['size'];
    await code.confirm!('mcp:synthetic-reader');
    expect(state.access.list).toEqual(clientList); // control: the page is loaded, a folder is ticked, the question is open
    expect(state.access.pendingRevoke).toBe('mcp:synthetic-reader');
    page.bump(); // same connection, same folders, same grants
    await flush();
    expect({ roots: state.selectedRoots, fields: state.selectedFields, revoke: state.access.pendingRevoke })
      .toEqual({ roots: [roots.roots[0]!.root_id], fields: ['size'], revoke: 'mcp:synthetic-reader' });
  });

  it('Learning review keeps the item being labelled, which is still in the queue', async () => {
    const call = vi.fn(async (c: string) => ({ result: c === 'learning.status' ? { ...learningStatus, gate: null } : c === 'learning.queue' ? learningQueue : { items: [], next_cursor: null }, meta: { state_rev: '1' } }));
    const handle = (e: Error) => e.message;
    const state: any = { session: fakeSession(call), untrack, LoomwardError, alive: true, generation: 0, status: null, review: new ReviewQueue(), history: new HistoryPanel(), handle,
      error: '', message: '', pending: null, selected: '', label: 'Documents', working: false, gated: false, active: false, job: null };
    const { code } = component('views/review/View.svelte', state);
    const page = mount(state, code.effect('session.epoch'));
    await flush();
    const item = learningQueue.items[0]!.row.node_id;
    state.selected = item; // what the row's Review button does
    await flush();
    expect(state.selected).toBe(item); // control: it stays without a bump
    page.bump();
    await flush();
    expect(state.review.page.items[0].row.node_id).toBe(item); // control: the same item is offered again
    expect(state.selected).toBe(item);
  });

  it('Applications stays on the page that is being read', async () => {
    const call = vi.fn(async (_c: string, p: { cursor: string | null }) => ({ result: { ...appsPage, next_cursor: `after-${p.cursor ?? 'first'}` } }));
    const state: any = { session: fakeSession(call), untrack, kind: 'applications', title: 'Applications', ticket: 0, pageNumber: 1, largestFirst: false, apps: null, desktop: null, next: null, busy: false, error: '', say: { say: vi.fn() } };
    const { code } = component('lib/ui/InventoryView.svelte', state);
    const page = mount(state, code.effect('void load()'), () => state.connection);
    await flush();
    await code.load!(state.next);
    expect(state.pageNumber).toBe(2); // control
    page.bump(); // a scan of the owner's folders says nothing about installed applications
    await flush();
    expect(state.pageNumber).toBe(2);
    page.reconnect(); await flush();
    expect(state.pageNumber).toBe(1);
  });

  it('Companion keeps its sampler lease, so CPU and disk rates can be measured', async () => {
    vi.useFakeTimers();
    try {
      const inner = createMockTransport({ now: () => new Date('2026-10-01T00:00:00Z') });
      const calls: string[] = [];
      const client = new RealClient({ ...inner, mode: inner.mode, subscribe: inner.subscribe, call: (req, signal) => { calls.push(req.command); return inner.call(req, signal); } });
      const table = new ProcessTable({ client: () => client, available: () => true, handle: String, holdsFocus: () => false });
      const state: any = { session: { client, epoch: 0, connectionEpoch: 0 }, untrack, available: true, table };
      const { code } = component('views/companion/View.svelte', state);
      const page = mount(state, code.effect('table.run'), () => state.connection);
      const count = (c: string) => calls.filter((x) => x === c).length;
      await vi.advanceTimersByTimeAsync(10_000);
      expect([count('telemetry.subscribe'), count('telemetry.unsubscribe')]).toEqual([1, 0]); // control: one lease for ten quiet seconds
      for (let i = 0; i < 20; i++) { page.bump(); await vi.advanceTimersByTimeAsync(500); } // ten seconds of a scan
      expect([count('telemetry.subscribe'), count('telemetry.unsubscribe')]).toEqual([1, 0]);
      page.stop();
    } finally { vi.useRealTimers(); }
  });
});

describe('Follow: one read at a time, and one more for all that changed meanwhile', () => {
  function follow() {
    let connection = 0;
    const reads: { afresh: boolean; done: () => void }[] = [];
    const it = new Follow(() => connection, (afresh) => { const d = deferred(); reads.push({ afresh, done: () => d.resolve(undefined) }); return d.promise; });
    return { it, reads, reconnect: () => { connection++; it.changed(); } };
  }
  it('does not start over for a change, and follows many with one', async () => {
    const { it: page, reads } = follow();
    for (let i = 0; i < 5; i++) page.changed();
    expect(reads.map((r) => r.afresh)).toEqual([true]);
    reads[0]!.done(); await flush();
    expect(reads.map((r) => r.afresh)).toEqual([true, false]);
    reads[1]!.done(); await flush();
    expect(reads).toHaveLength(2);
    page.changed();
    expect(reads).toHaveLength(3);
  });
  it('starts over for a new connection, and what the old one still answers follows nothing', async () => {
    const { it: page, reads, reconnect } = follow();
    page.changed(); page.changed(); reconnect();
    expect(reads.map((r) => r.afresh)).toEqual([true, true]);
    reads[0]!.done(); await flush();
    page.changed();
    expect(reads).toHaveLength(2);
    reads[1]!.done(); await flush();
    expect(reads).toHaveLength(3);
  });
  it('ends when the page is left, also for a step that ends later', async () => {
    const { it: page, reads } = follow();
    page.changed(); page.changed(); page.stop();
    reads[0]!.done(); await flush();
    page.changed();
    expect(reads).toHaveLength(1);
  });
  it('is stopped by every page that uses it', () => {
    for (const view of ['agent-access', 'alerts', 'ask', 'backups', 'clutter', 'health', 'reclaim', 'review']) {
      const source = readFileSync(new URL(`../../src/views/${view}/View.svelte`, import.meta.url), 'utf8');
      expect(source, view).toMatch(/new Follow\(/);
      expect(source, view).toMatch(/(onDestroy|onMount)\(\(\) => .*follow\.stop\(\)/);
    }
  });
});

describe('an answer that takes longer than half a second is still shown while a scan runs', () => {
  beforeEach(() => { vi.useFakeTimers(); });
  afterEach(() => { vi.useRealTimers(); });
  const active = { roots: rootList.roots.map((r) => ({ ...r, grant_state: 'active', origin: 'owner_granted' })) };

  async function seen(path: string, state: any, effect: string, shown: () => unknown): Promise<{ quiet: boolean; scanning: boolean }> {
    const { code } = component(path, state);
    const page = mount(state, code.effect(effect));
    await vi.advanceTimersByTimeAsync(3000);
    const quiet = !!shown();
    let scanning = false;
    for (let i = 0; i < 40; i++) { page.bump(); await vi.advanceTimersByTimeAsync(499); scanning ||= !!shown(); }
    page.stop();
    return { quiet, scanning };
  }

  it('Developer clutter', async () => {
    const call = vi.fn((c: string) => (c === 'roots.list' ? later(10, { result: active }) : later(700, { result: clutterReport })));
    const state: any = { session: fakeSession(call), untrack, origin: 'owner_granted', roots: [], selected: '', report: null, loading: true, error: '', generation: 0 };
    expect(await seen('views/clutter/View.svelte', state, 'session.epoch', () => state.report)).toEqual({ quiet: true, scanning: true });
  });

  it('Reclaim', async () => {
    const volume = { volume_id: reclaimPlan.volume.volume_id, free_bytes: '1', capacity_bytes: '2', display_name: 'C:' };
    const call = vi.fn((c: string) => (c === 'volumes.list' ? later(10, { result: { volumes: [volume] } }) : later(700, { result: reclaimPlan })));
    const state: any = { ...reclaimModel, session: fakeSession(call), untrack, route: { search: '' }, volumes: [], selected: '', report: null, loading: true, error: '', generation: 0, members: [], selectionResult: null, selectionNotice: '', applied: null, askedMissing: false };
    expect(await seen('views/reclaim/View.svelte', state, 'route.search', () => state.report)).toEqual({ quiet: true, scanning: true });
  });

  it('Grants & health, opened while a scan runs, comes to show the folder whose scan can be cancelled', async () => {
    const call = vi.fn((c: string) => later(c === 'health.get' ? 700 : 10, { result: c === 'roots.list' ? active : c === 'grants.list' ? { grants: [] } : {} }));
    const make = () => ({ session: fakeSession(call), untrack, forget: { resume: vi.fn() }, scans: { settled: 0, sync: async () => {} }, alive: true, ticket: 0, roots: null, grants: null, health: null, loadError: '' }) as any;
    const quiet = make(), { code: calm } = component('views/health/View.svelte', quiet);
    mount(quiet, calm.effect('scans.settled'));
    await vi.advanceTimersByTimeAsync(1000);
    expect(quiet.roots).toEqual(active); // control
    const state = make(), { code } = component('views/health/View.svelte', state);
    const page = mount(state, code.effect('scans.settled'));
    for (let i = 0; i < 40; i++) { await vi.advanceTimersByTimeAsync(499); page.bump(); }
    expect(state.roots).toEqual(active);
  });
});

describe('the outcome of what a person just did stays to be read while a scan runs', () => {
  function alerts(configure: () => Promise<unknown>) {
    const call = vi.fn(async (c: string) => (c === 'alerts.configure' ? configure() : { result: alertReport }));
    const state: any = { ...alertModel, session: fakeSession(call), untrack, report: null, form: null, generation: 0, loading: false, saving: false, error: '', notice: '', invalidField: '', request: null, refreshResult: { say: vi.fn(), clear: vi.fn() } };
    const { code } = component('views/alerts/View.svelte', state);
    return { state, code, page: mount(state, code.effect('session.epoch')) };
  }

  it('Alerts says that saving the thresholds failed', async () => {
    for (const scanning of [false, true]) { // false is the control
      const reply = deferred();
      const { state, code, page } = alerts(() => reply.promise);
      await flush();
      const saving = code.save!();
      if (scanning) { page.bump(); await flush(); }
      reply.reject(refusal('busy', 'busy: at most four calls in flight'));
      await saving; await flush();
      expect({ scanning, said: `${state.error}${state.notice}` }).toEqual({ scanning, said: 'busy: at most four calls in flight' });
    }
  });

  it('Alerts keeps saying what is wrong in the form', async () => {
    const { state, code, page } = alerts(async () => ({ result: alertReport }));
    await flush();
    state.form.percent = '90';
    await code.save!();
    expect(state.error).toBe('Use a whole percentage from 1 to 50.'); // control
    page.bump(); await flush();
    expect(state.invalidField).toBe('percent'); // the field stays marked, and points at a message that is gone
    expect(state.error).toBe('Use a whole percentage from 1 to 50.');
  });

  it('Backups keeps saying why a receipt was refused', async () => {
    const call = vi.fn(async (c: string) => ({ result: c === 'backups.import' ? { outcome: 'refused', refusal: 'too_large', evidence: null } : c === 'backups.list' ? backupList : { volumes: [] } }));
    const s = fakeSession(call);
    const state: any = { ...backupModel, session: s, untrack, tick, alive: true, generation: 0, knownConnection: 0, knownClient: s.client, evidence: [], volumes: [], loading: false, error: '', notice: '',
      label: 'nas', snapshot: '1'.repeat(64), source: '', target: '', wanted: `a.txt ${'a'.repeat(64)}`, integrity: false, importing: false, forgetting: '', updating: '', invalidField: '', desktop: true, personal: true, busy: false, formError: '',
      parsed: backupModel.parseRequired(`a.txt ${'a'.repeat(64)}`) };
    const { code } = component('views/backups/View.svelte', state);
    const page = mount(state, code.effect('session.epoch'));
    await flush();
    await code.importReceipt!();
    expect(state.error).toBe(backupModel.IMPORT_REFUSAL_WORDS.too_large); // control
    page.bump(); await flush();
    expect(state.error).toBe(backupModel.IMPORT_REFUSAL_WORDS.too_large);
  });

  it('Grants & health keeps saying that a revocation failed', async () => {
    const call = vi.fn(async (c: string) => { if (c === 'roots.revoke') throw refusal('internal', 'The grant could not be ended.'); return { result: c === 'roots.list' ? rootList : { grants: [] } }; });
    const pending = { kind: 'root', id: 'rt_1', label: 'C:\\Photos' };
    const state: any = { session: fakeSession(call), untrack, tick, escapedName: String, formatTime: String, forget: { resume: vi.fn() }, scans: { settled: 0, sync: async () => {} }, alive: true, ticket: 0, loadError: '', revocation: pending, pending, working: false, revoking: false, purge: false, revoked: '' };
    const { code } = component('views/health/View.svelte', state);
    const page = mount(state, code.effect('scans.settled'));
    await flush();
    await code.confirm!();
    expect(state.refused).toBe('The grant could not be ended.'); // control
    page.bump(); await flush();
    expect(state.refused).toBe('The grant could not be ended.');
  });

  it('Ask says that a question was refused', async () => {
    for (const scanning of [false, true]) { // false is the control
      const reply = deferred();
      const call = vi.fn(async (c: string) => (c === 'ask.turn' ? reply.promise : { result: c === 'ask.status' ? { last_turn: null } : { roots: [] } }));
      const state: any = { session: fakeSession(call), untrack, tick, generation: 0, summaryGen: 0, POLL_MS: 400, status: null, roots: [], turn: null, summary: null, opened: null, question: 'Where are my photos?', error: '', notice: '', loading: false, sending: false };
      const { code } = component('views/ask/View.svelte', state);
      const page = mount(state, code.effect('session.epoch'));
      await flush();
      const asking = code.ask!();
      if (scanning) { page.bump(); await flush(); }
      reply.reject(refusal('busy', 'Another question is running.'));
      await asking; await flush();
      expect({ scanning, error: state.error }).toEqual({ scanning, error: 'Another question is running.' });
    }
  });
});

describe('one failed read does not decide the rest of the visit', () => {
  afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); session.client = null; session.info = null; volumes.items = null; volumes.error = ''; });

  it('Learning review follows a refit to its end after one unanswered poll', async () => {
    for (const fails of [false, true]) { // false is the control
      vi.useFakeTimers();
      let polls = 0;
      const call = vi.fn(async (c: string) => {
        if (c === 'learning.refit') return { result: { job: { job_id: 'jb_r', state: 'running' } } };
        if (c === 'jobs.get') { if (++polls === 2 && fails) throw refusal('busy', 'busy'); return { result: { job: { job_id: 'jb_r', state: polls < 4 ? 'running' : 'completed' } } }; }
        return { result: c === 'learning.status' ? learningStatus : learningQueue, meta: { state_rev: '1' } };
      });
      const state: any = { session: fakeSession(call), untrack, LoomwardError, alive: true, generation: 0, status: learningStatus, review: new ReviewQueue(), history: new HistoryPanel(), handle: String, error: '', message: '', pending: null, selected: '', working: false, gated: false, active: false, job: null };
      const { code } = component('views/review/View.svelte', state);
      await code.refit!();
      await vi.advanceTimersByTimeAsync(60_000);
      expect({ fails, refit: state.job.state }).toEqual({ fails, refit: 'completed' }); // 'running' keeps Refit disabled
    }
  });

  it('Duplicates says that the inspection ended, not that one poll of it failed', async () => {
    const running = { job_id: 'jb_d', seq: 1, rev: 1, kind: 'duplicates', state: 'running', root_id: 'rt_a' } as unknown as Job;
    let calls = 0;
    session.client = { call: vi.fn(async () => { if (++calls === 1) throw refusal('deadline_exceeded', 'The request ran out of time.'); return { result: { job: { ...running, rev: 2, state: 'completed' } } }; }) } as unknown as Client;
    const store = new Duplicates();
    store.apply(running);
    await store.refresh(running);
    expect(store.problem).toBe('The request ran out of time.'); // control
    await store.refresh(running);
    expect(store.book.rt_a!.state).toBe('completed'); // control: the next poll was answered
    expect(store.problem).toBe(''); // the view's status line shows `problem` first, and nothing else clears it before the next Start
  });

  it('the drives are asked for again after the first read of them failed', async () => {
    vi.stubGlobal('document', { hidden: false });
    let calls = 0;
    session.client = { call: vi.fn(async () => { if (++calls === 1) throw refusal('deadline_exceeded', 'The request ran out of time.'); return { result: { volumes: [] } }; }) } as unknown as Client;
    await volumes.refresh();
    expect(volumes.error).toBe('The request ran out of time.'); // control: Today says "Your disks could not be read"
    for (let i = 0; i < 6; i++) await volumes.poll(); // a minute of Today's own ten-second poll
    expect(calls).toBeGreaterThan(1);
    expect(volumes.error).toBe('');
  });

  it('a failed Cancel is not "Reading did not start", and goes when that scan has ended', async () => {
    scans.book = {}; scans.problems = {}; scans.pending = {};
    const own = scans as unknown as { streamEpoch: string | null; sessionStartedAt: string | null };
    own.streamEpoch = null; own.sessionStartedAt = null;
    session.info = { session_started_at: '2026-10-10T10:00:00Z' } as SessionInfo;
    session.client = { call: vi.fn(async () => { throw refusal('deadline_exceeded', 'The request ran out of time.'); }) } as unknown as Client;
    const job = (state: string, rev: number) => ({ job_id: 'jb_1', seq: 1, rev, kind: 'scan', state, root_id: 'rt_a', started_at: '2026-10-10T10:00:01Z', finished_at: null, progress: null, coverage: 'complete', error: null });
    const event = (state: string, rev: number) => ({ event: 'job.state', epoch: 'e1', data: { job: job(state, rev) } }) as unknown as EventEnvelope;
    scans.onEvent(event('running', 1));
    await scans.cancel('rt_a');
    expect(scans.view('rt_a', 0)?.active).toBe(true); // control: it is being read
    const line = stuckLine(scans.problems.rt_a!);
    expect(stuckLine('Another scan is running.')).toBe('Reading did not start. Another scan is running.'); // control
    scans.onEvent(event('completed', 3));
    expect(scans.view('rt_a', 0)?.activity).toBe('completed'); // control
    expect({ whileReading: line, afterwards: scans.problems.rt_a }).toEqual({ whileReading: 'The scan could not be cancelled: The request ran out of time.', afterwards: undefined });
  });

  it('Updates comes back whole when the page was left while Windows asked about the install', async () => {
    const status: UpdateStatus = { current_version: '1', unavailable: null, prefs: { check_on_start: false, channel: 'preview' }, last_error: null, offer: { version: '2', channel: 'preview', notes: '', date: null, previous: false } };
    const answer = deferred();
    const invoke = (async (_: string, a: { request: { action: string } }) => (a.request.action === 'install' ? answer.promise : status)) as unknown as Invoke;
    const updates = new Updates();
    const visit = async () => { updates.use(invoke); await updates.load(); }; // what the view's effect does each time it opens
    await visit();
    expect(updates.status).toEqual(status); // control
    const installing = updates.install();
    await visit(); // away and back, while the box is open
    answer.resolve({ installed: false });
    await installing;
    expect(updates.message).toBe('Not installed: you cancelled.'); // control
    expect(updates.status).toEqual(status); // null: no version, no settings, no Check, until the page is left once more
  });
});

describe('words about one thing under another', () => {
  it('Ask does not call a new endpoint unreachable that it never contacted', () => {
    const status = (url: string, digest: string) => ({ provider: 'local', profile: { base_url: url, model: 'm' }, profile_digest: digest }) as unknown as AskStatus;
    const failed = { failure: { kind: 'unreachable', message: 'x', dispatched: false }, rounds: [{ round: 1, profile_digest: 'sha256:old' }] } as unknown as AskTurnRecord;
    expect(providerOf(status('http://127.0.0.1:1/v1', 'sha256:old'), failed)).toMatchObject({ tone: 'bad', detail: 'The last question could not reach m at http://127.0.0.1:1/v1.' }); // control
    expect(providerOf(status('http://127.0.0.1:11434/v1', 'sha256:new'), failed).tone).not.toBe('bad');
  });

  it('Reclaim drops the relief problem of one volume when another is chosen', async () => {
    const call = vi.fn(async (c: string) => { if (c === 'reclaim.sample') throw refusal('device_offline', 'offline'); return { result: reclaimPlan }; });
    const state: any = { ...reclaimModel, session: fakeSession(call), untrack, selected: 'vo_a', report: null, loading: false, error: '', generation: 0, members: [], selectionResult: null, selectionNotice: '', askedMissing: false, sampling: false, reliefProblem: '' };
    const { code, source } = component('views/reclaim/View.svelte', state);
    await code.recordSample!('before');
    expect(state.reliefProblem).toContain('This volume is offline'); // control
    const change = source.match(/id="reclaim-volume"[^>]*onchange=\{(\(e\) => \{.*?\})\}>/)![1]!;
    code.evaluate(`(${change})`)({ currentTarget: { value: 'vo_b' } });
    await flush();
    expect(state.selected).toBe('vo_b'); // control
    expect(state.reliefProblem).toBe('');
  });
});

describe('what no longer holds goes, also while a scan runs', () => {
  it('Agent access takes the tick from a folder that was revoked, and closes a question about access that is gone', async () => {
    let roots = rootList.roots.map((r) => ({ ...r, grant_state: 'active' })), list: any = clientList;
    const call = vi.fn(async (c: string) => ({ result: c === 'clients.list' ? list : { roots } }));
    const state: any = { ...access, session: fakeSession(call), untrack, tick, access: access.accessState(), name: '', selectedRoots: [], selectedFields: [], expiry: '', showError: String };
    const { code } = component('views/agent-access/View.svelte', state);
    const page = mount(state, code.effect('session.epoch'));
    await flush();
    state.selectedRoots = roots.map((r) => r.root_id); state.selectedFields = ['size'];
    await code.confirm!('mcp:synthetic-reader');
    const gone = roots[0]!.root_id;
    roots = roots.map((r, i) => (i ? r : { ...r, grant_state: 'revoked' }));
    list = { ...clientList, grants: clientList.grants.map((g) => ({ ...g, revoked_at: '2026-10-02T09:00:00Z' })) };
    page.bump(); await flush();
    expect(state.selectedRoots).not.toContain(gone);
    expect(state.selectedFields).toEqual(['size']);
    expect(state.access.pendingRevoke).toBeNull();
    state.name = 'claude';
    page.reconnect(); await flush();
    expect([state.selectedRoots, state.selectedFields]).toEqual([[], []]);
  });

  it('Agent access does not show the grants from before a grant that was made meanwhile', async () => {
    const old = deferred();
    let asked = 0;
    const newer = { ...clientList, grants: clientList.grants.slice(0, 1) };
    const call = vi.fn(async (c: string) => (c === 'clients.list' ? (++asked === 2 ? old.promise : { result: asked > 2 ? newer : clientList }) : { result: c === 'roots.list' ? rootList : {} }));
    const s = access.accessState(), client = { call } as unknown as Client;
    await access.refreshAccess(s, client, String);
    const quiet = access.followAccess(s, client, String);
    await access.grantAccess(s, client, { name: 'claude', roots: [rootList.roots[0]!.root_id], fields: [], expiry: '' }, String);
    expect(s.list).toEqual(newer); // control
    old.resolve({ result: clientList });
    await quiet;
    expect(s.list).toEqual(newer);
  });

  it('Developer clutter shows nothing of a root that was revoked while the next one is read', async () => {
    const two = rootList.roots.slice(0, 1).flatMap((r) => ['rt_1', 'rt_2'].map((root_id) => ({ ...r, root_id, grant_state: 'active', origin: 'owner_granted' })));
    let roots = two;
    const second = deferred();
    const call = vi.fn(async (c: string, p: any) => (c === 'roots.list' ? { result: { roots } } : p.root_id === 'rt_1' ? { result: clutterReport } : second.promise));
    const state: any = { session: fakeSession(call), untrack, origin: 'owner_granted', roots: [], selected: '', report: null, loading: true, error: '', generation: 0 };
    const { code } = component('views/clutter/View.svelte', state);
    const page = mount(state, code.effect('session.epoch'));
    await flush();
    expect(state.report).toEqual(clutterReport); // control
    roots = two.slice(1);
    page.bump(); await flush();
    expect([state.selected, state.report, state.loading]).toEqual(['rt_2', null, true]);
    second.resolve({ result: clutterReport }); await flush();
    expect(state.loading).toBe(false);
  });

  it('Reclaim keeps a sample that was taken while an older plan was on its way', async () => {
    const volume = { volume_id: reclaimPlan.volume.volume_id, free_bytes: '1', capacity_bytes: '2', display_name: 'C:' };
    const older = deferred();
    let plans = 0;
    const relief = { before: 'taken' };
    const call = vi.fn(async (c: string) => (c === 'volumes.list' ? { result: { volumes: [volume] } } : c === 'reclaim.sample' ? { result: relief } : ++plans === 2 ? older.promise : { result: plans > 2 ? { ...reclaimPlan, relief } : reclaimPlan }));
    const state: any = { ...reclaimModel, session: fakeSession(call), untrack, route: { search: '' }, volumes: [], selected: '', report: null, loading: true, error: '', generation: 0, members: [], selectionResult: null, selectionNotice: '', applied: null, askedMissing: false, sampling: false, reliefProblem: '' };
    const { code } = component('views/reclaim/View.svelte', state);
    const page = mount(state, code.effect('route.search'));
    await flush();
    page.bump(); await flush();
    await code.recordSample!('before');
    expect(state.report.relief).toEqual(relief); // control
    older.resolve({ result: reclaimPlan }); await flush();
    expect(state.report.relief).toEqual(relief);
    expect(state.loading).toBe(false);
    expect(plans).toBe(3); // and what changed meanwhile is read once more
  });

  it('Ask keeps the disk summary while a scan runs, and drops it when what Ask may see has changed', async () => {
    let grant: any = { roots: ['rt_1'], fields: ['size'] };
    const call = vi.fn(async (c: string) => ({ result: c === 'ask.status' ? { last_turn: null, grant } : { roots: [] } }));
    const state: any = { session: fakeSession(call), untrack, tick, generation: 0, summaryGen: 0, status: null, roots: [], turn: null, summary: null, opened: null, question: '', error: '', notice: '', loading: false, sending: false };
    const { code } = component('views/ask/View.svelte', state);
    const page = mount(state, code.effect('session.epoch'));
    await flush();
    state.summary = { answer: 'x' };
    page.bump(); await flush();
    expect(state.summary).toEqual({ answer: 'x' });
    grant = { ...grant, fields: [] };
    page.bump(); await flush();
    expect(state.summary).toBeNull();
  });

  it('Alerts reads the report again after a save that a change came into', async () => {
    const reply = deferred();
    const call = vi.fn(async (c: string) => (c === 'alerts.configure' ? reply.promise : { result: alertReport }));
    const state: any = { ...alertModel, session: fakeSession(call), untrack, report: null, form: null, generation: 0, loading: false, saving: false, error: '', notice: '', invalidField: '', request: null, refreshResult: { say: vi.fn(), clear: vi.fn() } };
    const { code } = component('views/alerts/View.svelte', state);
    const page = mount(state, code.effect('session.epoch'));
    await flush();
    const saving = code.save!();
    page.bump(); page.bump(); await flush();
    expect(call.mock.calls.map(([c]) => c)).toEqual(['alerts.list', 'alerts.configure']);
    reply.resolve({ result: alertReport });
    await saving; await flush();
    expect(state.notice).toContain('Thresholds saved');
    expect(call.mock.calls.map(([c]) => c)).toEqual(['alerts.list', 'alerts.configure', 'alerts.list']);
  });
});

describe('a step of the owner while a scan runs', () => {
  it('Agent access keeps a failed revocation, its question and its reason, and reads the grants again', async () => {
    const roots = { roots: rootList.roots.map((r) => ({ ...r, grant_state: 'active' })) };
    const call = vi.fn(async (c: string) => { if (c === 'clients.revoke') throw refusal('internal', 'Could not revoke.'); return { result: c === 'clients.list' ? clientList : roots }; });
    const state: any = { ...access, session: fakeSession(call), untrack, tick, access: access.accessState(), name: '', selectedRoots: [], selectedFields: [], expiry: '', showError: (e: Error) => e.message };
    const { code } = component('views/agent-access/View.svelte', state);
    const page = mount(state, code.effect('session.epoch'));
    await flush();
    await code.confirm!('mcp:synthetic-reader');
    await code.revoke!(); await flush();
    page.bump(); await flush();
    expect([state.access.error, state.access.pendingRevoke, state.access.busy]).toEqual(['Could not revoke.', 'mcp:synthetic-reader', false]);
    expect(state.access.list).toEqual(clientList);
  });

  it('Agent access reads again after a step that a change came into', async () => {
    const slow = deferred();
    let lists = 0;
    const call = vi.fn(async (c: string) => (c === 'clients.list' ? (++lists === 2 ? slow.promise : { result: clientList }) : { result: rootList }));
    const state: any = { ...access, session: fakeSession(call), untrack, tick, access: access.accessState(), name: '', selectedRoots: [], selectedFields: [], expiry: '', showError: String };
    const { code } = component('views/agent-access/View.svelte', state);
    const page = mount(state, code.effect('session.epoch'));
    await flush();
    const refreshing = code.step!(access.refreshAccess(state.access, state.session.client, String));
    page.bump(); await flush();
    expect(lists).toBe(2); // control
    slow.resolve({ result: clientList });
    await refreshing; await flush();
    expect(lists).toBe(3);
  });

  it('Ask goes on with a new question when an older status still names the one before', async () => {
    vi.useFakeTimers();
    try {
      const slow = deferred();
      let statuses = 0, polls = 0;
      const call = vi.fn(async (c: string, p: any) => {
        if (c === 'ask.status') return ++statuses === 2 ? slow.promise : { result: { last_turn: statuses === 1 ? 'old' : 'new', grant: null } };
        if (c === 'ask.turn') return { result: { turn_id: 'new', state: 'running' } };
        if (c === 'ask.result') return { result: { turn_id: p.turn_id, state: p.turn_id === 'old' || ++polls > 3 ? 'completed' : 'running' } };
        return { result: { roots: [] } };
      });
      const state: any = { session: fakeSession(call), untrack, tick, generation: 0, summaryGen: 0, POLL_MS: 400, status: null, roots: [], turn: null, summary: null, opened: null, question: 'Where?', error: '', notice: '', loading: false, sending: false };
      const { code } = component('views/ask/View.svelte', state);
      const page = mount(state, code.effect('session.epoch'));
      await flush();
      expect(state.turn.turn_id).toBe('old'); // control
      page.bump(); await flush();
      await code.ask!();
      slow.resolve({ result: { last_turn: 'old', grant: null } }); await flush();
      expect([state.turn.turn_id, state.status.last_turn]).toEqual(['new', 'new']);
      await vi.advanceTimersByTimeAsync(2000);
      expect(state.turn).toEqual({ turn_id: 'new', state: 'completed' });
      expect(polls).toBe(4);
    } finally { vi.useRealTimers(); }
  });

  it('Ask reads nothing more when the page was left during a step', async () => {
    const answer = deferred();
    const call = vi.fn(async (c: string) => (c === 'ask.configure' ? answer.promise : { result: c === 'ask.status' ? { last_turn: null, grant: null } : { roots: [] } }));
    const state: any = { session: fakeSession(call), untrack, tick, generation: 0, summaryGen: 0, status: null, roots: [], turn: null, summary: null, opened: null, question: '', error: '', notice: '', loading: false, sending: false };
    const { code } = component('views/ask/View.svelte', state);
    mount(state, code.effect('session.epoch'));
    await flush();
    const step = code.owner!(() => call('ask.configure'), 'Done');
    state.follow.stop();
    call.mockClear();
    answer.resolve({ result: { last_turn: 'running', grant: null } });
    await step; await flush();
    expect(call).not.toHaveBeenCalled();
  });
});

describe('Learning review while a scan runs', () => {
  function review() {
    const queue = (cursor: string | null) => ({ ...learningQueue, next_cursor: 'two', items: learningQueue.items.map((i) => ({ ...i, row: { ...i.row, node_id: cursor ? 'nd_second' : i.row.node_id } })) });
    const call = vi.fn(async (c: string, p: any) => ({ result: c === 'learning.status' ? { ...learningStatus, gate: null } : c === 'learning.queue' ? queue(p.cursor) : { items: [], next_cursor: null }, meta: { state_rev: '1' } }));
    const state: any = { session: fakeSession(call), untrack, LoomwardError, alive: true, generation: 0, status: null, review: new ReviewQueue(), history: new HistoryPanel(), handle: (e: Error) => e.message,
      error: '', message: '', pending: null, selected: '', label: 'Documents', working: false, gated: false, active: false, job: null };
    const { code } = component('views/review/View.svelte', state);
    const count = (c: string) => call.mock.calls.filter(([x]) => x === c).length;
    return { state, code, count, page: mount(state, code.effect('session.epoch')) };
  }
  it('reads the first page again behind what is on show, and leaves a later one', async () => {
    const { state, code, count, page } = review();
    await flush();
    page.bump();
    expect(state.review.page).not.toBeNull(); // the list and its buttons stay
    expect(state.review.loading).toBe(false);
    await flush();
    expect(count('learning.queue')).toBe(2);
    await code.load!('two');
    expect(state.review.page.items[0].row.node_id).toBe('nd_second'); // control
    page.bump(); await flush();
    expect(state.review.page.items[0].row.node_id).toBe('nd_second');
    expect(count('learning.queue')).toBe(3);
  });
  it('closes the item that was labelled', async () => {
    const { state, code } = review();
    await flush();
    state.selected = learningQueue.items[0]!.row.node_id;
    state.crypto = { randomUUID: () => '0-0' };
    state.session.client.call.mockImplementationOnce(async () => ({ result: { revision: 1 } }));
    await code.record!();
    expect(state.message).toContain('Human feedback recorded');
    expect(state.selected).toBe('');
  });
  it('shows an answer that takes longer than the changes come, and the page that was asked for', async () => {
    vi.useFakeTimers();
    try {
      const { state, code, page } = review();
      const call = state.session.client.call.getMockImplementation();
      state.session.client.call.mockImplementation(async (c: string, p: any) => { await later(700, null); return call(c, p); });
      let seen = false;
      for (let i = 0; i < 10; i++) { page.bump(); await vi.advanceTimersByTimeAsync(499); seen ||= !!state.review.page && !!state.status && !!state.history.page; }
      expect(seen).toBe(true);
      const next = code.step!(code.load!('two'));
      await vi.advanceTimersByTimeAsync(100);
      for (let i = 0; i < 6; i++) { page.bump(); await vi.advanceTimersByTimeAsync(499); }
      await next;
      expect(state.review.page.items[0].row.node_id).toBe('nd_second');
      expect(state.review.loading).toBe(false);
    } finally { vi.useRealTimers(); }
  });
  it('leaves the list alone when an item was opened while it was read again', async () => {
    const { state, page } = review();
    await flush();
    const shown = state.review.page, first = learningQueue.items[0]!.row.node_id, answers = state.session.client.call.getMockImplementation();
    const answer = deferred<unknown>();
    state.session.client.call.mockImplementation(async (c: string, p: any) => {
      const reply = await answers(c, p);
      if (c !== 'learning.queue') return reply;
      await answer.promise;
      return { ...reply, result: { ...reply.result, items: [] } }; // newer files stand above it now
    });
    page.bump(); await flush();
    state.selected = first; // Review is pressed meanwhile
    answer.resolve(null); await flush();
    expect(state.selected).toBe(first);
    expect(state.review.page).toStrictEqual(shown);
  });
  it('says that the counts could not be read again behind an open item, and no longer once they are', async () => {
    const { state, page } = review();
    await flush();
    const status = state.status, answers = state.session.client.call.getMockImplementation();
    state.selected = learningQueue.items[0]!.row.node_id;
    state.session.client.call.mockImplementation(async (c: string, p: any) => { if (c === 'learning.status') throw refusal('internal_error', 'The counts could not be read.'); return answers(c, p); });
    page.bump(); await flush();
    expect(state.unread).toBe('The counts could not be read.');
    expect(state.status).toBe(status); // the counts, the list and the open item stay
    expect(state.selected).toBe(learningQueue.items[0]!.row.node_id);
    state.session.client.call.mockImplementation(answers);
    page.bump(); await flush();
    expect(state.unread).toBe('');
  });
  it('keeps why a preference or a refit was refused', async () => {
    for (const answer of [refusal('stale_generation', 'It changed.'), refusal('deadline_exceeded', 'Out of time.')]) {
      const { state, code, page } = review();
      await flush();
      state.session.client.call.mockImplementationOnce(async () => { throw answer; });
      await code.defer!('nd_x', true);
      expect(state.review.problem).toBe(answer.message); // control
      page.bump(); await flush(); page.bump(); await flush();
      expect(state.review.problem).toBe(answer.message);
      expect(state.review.page).not.toBeNull();
    }
    const { state, code, page } = review();
    await flush();
    state.session.client.call.mockImplementationOnce(async () => { throw refusal('busy', 'Another refit runs.'); });
    await code.refit!();
    page.bump(); await flush();
    expect(state.error).toBe('Another refit runs.');
  });
});
