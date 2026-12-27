import { describe, expect, it, vi } from 'vitest';
import type { RequestEnvelope, ResponseEnvelope } from '../../src/lib/contracts.gen';
import { Client, LoomwardError, TransportError } from '../../src/lib/transport/client';
import { createMockTransport } from '../../src/lib/transport/mock';
import { createTauriTransport, type TauriApi } from '../../src/lib/transport/tauri';
import type { Transport } from '../../src/lib/transport/transport';
import { missingSources, newSinceLines } from '../../src/views/today/model';
import { NewSinceReader, NEW_SINCE_CONCURRENCY, type NewSinceRound } from '../../src/views/today/new-since-reader';

const now = () => new Date('2026-10-30T12:00:00Z');
const flush = () => new Promise<void>(resolve => setImmediate(resolve));
const delay = (ms: number) => new Promise<void>(resolve => setTimeout(resolve, ms));

/** Real synthetic command/response validation, with invented aliases for more roots than the small catalogue has. */
async function mockCatalogue() {
  const transport = createMockTransport({ count: 300, now });
  const client = new Client(transport);
  const roots = (await client.call('roots.list', {})).result.roots.filter(r => r.grant_state === 'active');
  const volumes = (await client.call('volumes.list', {})).result.volumes;
  expect(roots.length).toBeGreaterThanOrEqual(2);
  async function answer(req: RequestEnvelope): Promise<ResponseEnvelope> {
    if (req.command !== 'changes.new_since') return transport.call(req);
    const wanted = req.payload.root_id as string;
    const root_id = wanted.includes('missing') ? 'rt_not_in_synthetic_catalogue'
      : wanted.includes('none') ? roots[1]!.root_id : roots[0]!.root_id;
    const result = await transport.call({ ...req, payload: { ...req.payload, root_id } });
    return result.ok ? { ...result, result: { ...result.result, root_id: wanted } } : result;
  }
  return { transport, roots, volumes, answer };
}

interface Pending {
  id: string;
  signal?: AbortSignal;
  finish: (error?: unknown) => Promise<void>;
}

async function controlled(honorAbort = false) {
  const mock = await mockCatalogue();
  const calls: Pending[] = [];
  let active = 0, peak = 0;
  const transport: Transport = {
    mode: 'mock',
    subscribe: mock.transport.subscribe.bind(mock.transport),
    call(req, signal) {
      expect(req.command).toBe('changes.new_since');
      expect(req.payload).toEqual({ root_id: req.payload.root_id, baseline_run: null, limit: 1 });
      active++;
      peak = Math.max(peak, active);
      return new Promise<ResponseEnvelope>((resolve,reject) => {
        let done = false;
        const abort = () => {
          if (done) return;
          done = true;
          active--;
          reject(new Error('intentional synthetic abort'));
        };
        const finish = async (error?: unknown) => {
          if (done) return;
          done = true;
          signal?.removeEventListener('abort', abort);
          try {
            if (error !== undefined) throw error;
            const answer = await mock.answer(req);
            active--;
            resolve(answer);
          } catch (e) {
            active--;
            reject(e);
          }
        };
        calls.push({ id: req.payload.root_id as string, signal, finish });
        if (honorAbort) signal?.addEventListener('abort', abort, { once:true });
      });
    },
  };
  return { ...mock, client: new Client(transport), calls, peak: () => peak, active: () => active };
}

const ids = (prefix: string, n: number) => Array.from({ length:n },(_,i)=>`rt_${prefix}_${i}`);
type Outcome = NewSinceRound | null;
async function finishAll(fake: Awaited<ReturnType<typeof controlled>>, from: number, count: number) {
  for (let i = from; i < from+count; i++) {
    expect(fake.calls[i], `dispatch ${i}`).toBeDefined();
    await fake.calls[i]!.finish();
    await flush();
  }
}

describe('Today new-since request reader', () => {
  it('bounds dispatch, retains input order despite completion order, and names real unknowns and refusals', async () => {
    const fake = await controlled();
    const reader = new NewSinceReader();
    const requested = ['rt_known_a','rt_none_b','rt_missing_c','rt_known_d','rt_missing_e','rt_none_f'];
    const batch = reader.start(fake.client, requested);
    expect(fake.calls.map(c=>c.id)).toEqual(requested.slice(0, NEW_SINCE_CONCURRENCY));
    expect(fake.peak()).toBe(2);
    let completed = false;
    void batch.result.then(() => { completed = true; });
    await fake.calls[1]!.finish(); await flush(); // no-baseline answer finishes first
    expect(fake.calls[2]!.id).toBe(requested[2]);
    await fake.calls[2]!.finish(); await flush(); // actual mock engine not_found refusal
    await fake.calls[0]!.finish(); await flush();
    const fault = new TransportError('Synthetic transport refusal');
    await fake.calls[4]!.finish(fault); await flush();
    await fake.calls[5]!.finish(); await flush();
    expect(completed).toBe(false); // root d still pending
    await fake.calls[3]!.finish();
    const round = (await batch.result)!;
    expect([...round.reads.keys()]).toEqual(requested);
    expect(round.reads.get('rt_none_b')?.outcome).toBe('no_baseline');
    expect(round.reads.get('rt_none_f')?.new_files).toBeNull();
    expect(round.reads.get('rt_missing_c')).toBeNull();
    expect(round.reads.get('rt_missing_e')).toBeNull();
    expect(round.errors).toEqual([expect.any(LoomwardError), fault]);
    expect(fake.peak()).toBe(2);
    const roots = requested.map(root_id => ({ ...fake.roots[0]!, root_id }));
    const volume = fake.volumes.find(v=>v.volume_id===roots[0]!.volume_id)!;
    const line = newSinceLines([volume],roots,round.reads)[0]!;
    expect(line.unknown).toBe(false);
    expect(line.text).toContain('At least ');
    expect(line.notes).toContain('2 granted folders have no earlier scan to compare with, so they are not counted.');
    expect(line.notes).toContain('2 granted folders could not be read, so they are not counted.');
    expect(missingSources({ volumes: [volume], roots, alerts: null, jobs: [], reclaim: new Map() },0,round.errors.length))
      .toContain('what is new in 2 granted folders');
  });

  it('supersedes queued work without overlapping old unresolved non-abortable calls', async () => {
    const fake = await controlled(); // models the Tauri adapter ignoring AbortSignal
    const reader = new NewSinceReader();
    const oldIds = ids('old', 14), nextIds = ids('next', 5);
    const old = reader.start(fake.client,oldIds);
    expect(fake.calls.map(c=>c.id)).toEqual(oldIds.slice(0,2));
    const latest = reader.start(fake.client,nextIds);
    expect(await old.result).toBeNull();
    expect(fake.calls.every(c=>c.signal?.aborted)).toBe(true);
    expect(fake.calls.length).toBe(2); // old permits remain until their real promises settle
    old.cancel(); // delayed teardown of an earlier view cannot cancel a newer owner
    const error = new TransportError('stale fault');
    await fake.calls[0]!.finish(error); await flush();
    expect(fake.calls[2]!.id).toBe(nextIds[0]);
    await fake.calls[1]!.finish(); await flush();
    expect(fake.calls[3]!.id).toBe(nextIds[1]);
    await finishAll(fake,2,nextIds.length);
    const round = (await latest.result)!;
    expect([...round.reads.keys()]).toEqual(nextIds);
    expect(round.errors).toEqual([]);
    expect(fake.calls.map(c=>c.id)).toEqual([...oldIds.slice(0,2),...nextIds]);
    expect(fake.peak()).toBe(2);
  });

  it('skips an intermediate queued round and can finish the newest using one remaining slot', async () => {
    const fake = await controlled();
    const reader = new NewSinceReader();
    const old = reader.start(fake.client, ids('old',11));
    const middle = reader.start(fake.client, ids('middle',12));
    const latest = reader.start(fake.client, ids('latest',4));
    expect(await old.result).toBeNull();
    expect(await middle.result).toBeNull();
    expect(fake.calls.map(c=>c.id)).toEqual(ids('old',2));
    // The other native-style call stays unresolved while the latest completes.
    await fake.calls[0]!.finish(); await flush();
    await finishAll(fake,2,4);
    expect([...((await latest.result)!).reads.keys()]).toEqual(ids('latest',4));
    expect(fake.calls.map(c=>c.id)).toEqual([...ids('old',2),...ids('latest',4)]);
    expect(fake.active()).toBe(1);
    expect(fake.peak()).toBe(2);
    await fake.calls[1]!.finish(); await flush();
    expect(fake.active()).toBe(0);
  });

  it('stops unsent calls when the captured connection/key is no longer current, then recovers', async () => {
    const fake = await controlled();
    const reader = new NewSinceReader();
    let current = true;
    const old = reader.start(fake.client,ids('old',9),()=>current);
    current = false;
    await fake.calls[0]!.finish(); await flush();
    expect(await old.result).toBeNull();
    expect(fake.calls.length).toBe(2);
    expect(fake.calls[1]!.signal?.aborted).toBe(true);
    const next = reader.start(fake.client,ids('new',3));
    expect(fake.calls[2]!.id).toBe('rt_new_0');
    await fake.calls[1]!.finish(new TransportError('old connection fault')); await flush();
    await finishAll(fake,2,3);
    expect((await next.result)?.errors).toEqual([]);
    expect(fake.peak()).toBe(2);
  });

  it('aborts the cooperative transport on unmount, never dispatches discarded rows and can remount', async () => {
    const fake = await controlled(true);
    const reader = new NewSinceReader();
    const old = reader.start(fake.client,ids('depart',10));
    old.cancel();
    expect(await old.result).toBeNull();
    expect(fake.calls.every(c=>c.signal?.aborted)).toBe(true);
    const next = reader.start(fake.client,ids('return',4));
    await flush();
    await finishAll(fake,2,4);
    expect([...((await next.result)!).reads.keys()]).toEqual(ids('return',4));
    expect(fake.calls.map(c=>c.id)).toEqual([...ids('depart',2),...ids('return',4)]);
    expect(fake.peak()).toBe(2);
  });

  it('an already stale caller cannot evict the current live request', async () => {
    const fake = await controlled();
    const reader = new NewSinceReader();
    const live = reader.start(fake.client, ids('live',4));
    const stale = reader.start(fake.client, ids('stale',6),()=>false);
    expect(await stale.result).toBeNull();
    expect(fake.calls.every(c=>!c.signal?.aborted)).toBe(true);
    await finishAll(fake,0,4);
    expect([...((await live.result)!).reads.keys()]).toEqual(ids('live',4));
    expect(fake.calls.map(c=>c.id)).toEqual(ids('live',4));
  });

  it('handles empty and initially stale batches without a call; keeps last input occurrence on duplicate IDs', async () => {
    const fake = await controlled();
    const reader = new NewSinceReader();
    expect(await reader.start(fake.client,[],()=>true).result).toEqual({ reads:new Map(),errors:[] });
    expect(await reader.start(fake.client,ids('stale',4),()=>false).result).toBeNull();
    expect(fake.calls).toHaveLength(0);
    const handle = reader.start(fake.client,['rt_duplicate','rt_duplicate']);
    const fault = new TransportError('synthetic second occurrence failed');
    await fake.calls[1]!.finish(fault); await flush();
    await fake.calls[0]!.finish();
    expect(await handle.result).toEqual({ reads:new Map([['rt_duplicate',null]]), errors:[fault] });
  });
});

/** Faithful prior View.svelte fan-out, including the input-order Map/error collection. */
async function legacy(c: Client, requested: string[]): Promise<NewSinceRound> {
  const settled = await Promise.allSettled(requested.map(id=>c.call('changes.new_since',{root_id:id,baseline_run:null,limit:1})));
  return {
    reads:new Map(settled.map((s,i)=>[requested[i]!,s.status==='fulfilled'?s.value.result:null] as const)),
    errors:settled.flatMap(s=>s.status==='rejected'?[s.reason]:[]),
  };
}

// Real Tauri client/adapter, actual mock command responses, and an invented API
// reproducing the native MAX_CALLS=4 admission gate. No native daemon or IPC.
async function meteredTauri() {
  const mock = await mockCatalogue();
  let active=0, news=0, attempts=0, busy=0, peak=0, newsPeak=0;
  let newsAttempts=0, newsBusy=0;
  const api: TauriApi = {
    Channel: class<T> { onmessage: (m:T)=>void = ()=>{}; },
    async invoke(command,args) {
      expect(command).toBe('lw_call');
      const request = JSON.parse(new TextDecoder().decode(args as Uint8Array)) as RequestEnvelope;
      const newSince = request.command==='changes.new_since';
      attempts++;
      if(newSince) newsAttempts++;
      if(active>=4) {
        busy++;
        if(newSince) newsBusy++;
        throw 'busy: at most four calls in flight';
      }
      active++;
      if(newSince) news++;
      peak=Math.max(peak,active);
      newsPeak=Math.max(newsPeak,news);
      try {
        await delay(20); // controlled fictitious admitted service duration
        return await mock.answer(request);
      } finally {
        active--;
        if(newSince) news--;
      }
    },
  };
  const client = new Client(await createTauriTransport(api,{sleep:delay}));
  return { client, metrics:()=>({attempts,busy,peak,newsPeak,newsAttempts,newsBusy}) };
}

async function runTrial(n:number, bounded:boolean, interactive=false) {
  const fake = await meteredTauri();
  const requested = ids('bench',n).map((id,i)=>i%3===1?id.replace('bench','none'):id);
  const clock = Date.now();
  const result: Promise<Outcome> = bounded ? new NewSinceReader().start(fake.client,requested).result : legacy(fake.client,requested);
  let foreground: Promise<{success:number;elapsed:number}> | null = null;
  if(interactive) foreground=Promise.allSettled([fake.client.call('health.get',{}),fake.client.call('alerts.list',{})])
    .then(rows=>({success:rows.filter(x=>x.status==='fulfilled').length,elapsed:Date.now()-clock}));
  let elapsed=0;
  void result.then(()=>{elapsed=Date.now()-clock;});
  await vi.runAllTimersAsync();
  const round=(await result)!;
  return { requested,round, summary:{n,elapsed,answered:[...round.reads.values()].filter(x=>x!==null).length,errors:round.errors.length,...fake.metrics(),foreground:foreground?await foreground:null} };
}

describe('synthetic native admission gate (virtual timings, not a Windows benchmark)', () => {
  it('runs the real typed client and Tauri retry against controlled four-slot admission, in paired cases', async () => {
    vi.useFakeTimers();
    try {
      for(const [n,interactive] of [[2,false],[8,false],[64,false],[8,true]] as const) {
        const before=await runTrial(n,false,interactive), after=await runTrial(n,true,interactive);
        console.log(JSON.stringify({before:before.summary,after:after.summary}));
        expect(after.summary.newsPeak).toBe(2);
        expect(after.summary.newsAttempts).toBe(n);
        expect(after.summary.newsBusy).toBe(0);
        expect(after.summary.errors).toBe(0);
        expect(after.summary.answered).toBe(n);
        expect([...after.round.reads.keys()]).toEqual(after.requested);
        // Every baseline-confirmed response exactly agrees; no fabricated rows.
        for(const [id,row] of before.round.reads) if(row!==null) expect(after.round.reads.get(id)).toEqual(row);
        if(n===2) expect(after.summary.elapsed).toBe(before.summary.elapsed);
        if(n===8&&!interactive) {
          expect(before.summary.newsAttempts).toBe(12);
          expect(before.summary.elapsed).toBe(520);
          expect(after.summary.elapsed).toBe(80);
        }
        if(n===64) {
          expect(before.summary.answered).toBe(8);
          expect(before.summary.errors).toBe(56);
          expect(before.summary.newsAttempts).toBe(124);
          expect(after.summary.elapsed).toBe(640); // full completion can take longer than early refusal
        }
        if(interactive) {
          expect(after.summary.foreground).toEqual({success:2,elapsed:20});
          expect(before.summary.foreground).toEqual({success:0,elapsed:500});
        }
      }
    } finally { vi.useRealTimers(); }
  });
});
