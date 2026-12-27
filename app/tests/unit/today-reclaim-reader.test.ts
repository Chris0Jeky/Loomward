import { describe, expect, it, vi } from 'vitest';
import type { ReclaimPlan, RequestEnvelope, ResponseEnvelope } from '../../src/lib/contracts.gen';
import { Client, LoomwardError, TransportError } from '../../src/lib/transport/client';
import { createMockTransport } from '../../src/lib/transport/mock';
import type { Transport } from '../../src/lib/transport/transport';
import { ReclaimReader, type ReclaimRound } from '../../src/views/today/reclaim-reader';

const now = () => new Date('2026-10-30T12:00:00Z');
const flush = () => new Promise<void>(resolve => setImmediate(resolve));
const wait = (ms: number) => new Promise<void>(resolve => setTimeout(resolve,ms));
const ids = (tag:string,n:number) => Array.from({length:n},(_,i)=>`vo_${tag}_${i}`);

async function catalogue() {
  const underlying = createMockTransport({count:300,now});
  const c = new Client(underlying);
  const volume = (await c.call('volumes.list',{})).result.volumes[0]!;
  async function answer(req:RequestEnvelope):Promise<ResponseEnvelope> {
    expect(req.command).toBe('reclaim.plan');
    const wanted = req.payload.volume_id as string;
    expect(req.payload).toEqual({volume_id:wanted,limit:20});
    const raw = await underlying.call({...req,payload:{...req.payload,volume_id:wanted.includes('missing')?'vo_missing':volume.volume_id}});
    if(!raw.ok)return raw;
    const plan = raw.result as unknown as ReclaimPlan;
    return {...raw,result:{...plan,volume:{...plan.volume,volume_id:wanted}}};
  }
  return {underlying,answer};
}

async function controlled() {
  const model=await catalogue();
  const calls:{id:string;finish(error?:unknown):Promise<void>}[]=[];
  let active=0,peak=0;
  const t:Transport={mode:'mock',subscribe:model.underlying.subscribe.bind(model.underlying),
    call(req) {
      active++;peak=Math.max(peak,active);
      return new Promise((resolve,reject)=> {
        calls.push({id:req.payload.volume_id as string,async finish(error) {
          try {
            if(error!==undefined)throw error;
            const response=await model.answer(req); active--;resolve(response);
          } catch(e) {active--;reject(e);}
        }});
      });
    }};
  return {client:new Client(t),calls,peak:()=>peak};
}

describe('Today reclaim drain and newest refresh',()=>{
  it('serializes the expensive reads; returns ordered real mock observations, refusals and duplicates honestly',async()=>{
    const fake=await controlled(), reader=new ReclaimReader();
    const input=['vo_first','vo_missing','vo_first','vo_last'];
    const h=reader.start(fake.client,input);
    expect(fake.calls.map(c=>c.id)).toEqual(['vo_first']);
    const problem = new TransportError('synthetic fourth call failed');
    for(let i=0;i<input.length;i++) {
      expect(fake.calls[i]?.id).toBe(input[i]);
      await fake.calls[i]!.finish(i===3?problem:undefined);
      await flush();
    }
    const result=(await h.result)!;
    expect([...result.plans.keys()]).toEqual(['vo_first','vo_missing','vo_last']);
    expect(result.plans.get('vo_first')?.volume.volume_id).toBe('vo_first');
    expect(result.plans.get('vo_missing')).toBeNull();
    expect(result.plans.get('vo_last')).toBeNull();
    expect(result.errors).toEqual([expect.any(LoomwardError),problem]);
    expect(fake.peak()).toBe(1);
  });

  it('coalesces superseded target lists into one newest round without cancelling or overlapping a held plan',async()=>{
    const fake=await controlled(), reader=new ReclaimReader();
    const before=reader.start(fake.client,ids('old',8));
    const middle=reader.start(fake.client,ids('middle',5));
    const latest=reader.start(fake.client,ids('latest',3));
    expect(await before.result).toBeNull();
    expect(await middle.result).toBeNull();
    before.cancel();
    expect(fake.calls.map(c=>c.id)).toEqual(['vo_old_0']);
    await fake.calls[0]!.finish(new TransportError('late obsolete failure'));await flush();
    for(let i=0;i<3;i++){expect(fake.calls[i+1]?.id).toBe(`vo_latest_${i}`);await fake.calls[i+1]!.finish();await flush();}
    const round=(await latest.result)!;
    expect([...round.plans.keys()]).toEqual(ids('latest',3));
    expect(round.errors).toEqual([]);
    expect(fake.calls.map(c=>c.id)).toEqual(['vo_old_0',...ids('latest',3)]);
    expect(fake.peak()).toBe(1);
  });

  it('stops obsolete queued volume reads on epoch/target change and later recovers; stale owners cannot evict a live round',async()=>{
    const fake=await controlled(),reader=new ReclaimReader();
    let current=true;
    const old=reader.start(fake.client,ids('old',5),()=>current);
    current=false;
    await fake.calls[0]!.finish();await flush();
    expect(await old.result).toBeNull();
    expect(fake.calls.map(c=>c.id)).toEqual(['vo_old_0']);
    const live=reader.start(fake.client,ids('live',2));
    expect(await reader.start(fake.client,ids('stale',7),()=>false).result).toBeNull();
    expect(fake.calls[1]?.id).toBe('vo_live_0');
    await fake.calls[1]!.finish();await flush();
    await fake.calls[2]!.finish();
    expect([...((await live.result)!).plans.keys()]).toEqual(ids('live',2));
  });

  it('does not send queued work after cancellation; the next mount waits for the genuine old promise',async()=>{
    const fake=await controlled(),reader=new ReclaimReader();
    const departing=reader.start(fake.client,ids('depart',4));
    departing.cancel();
    expect(await departing.result).toBeNull();
    const returning=reader.start(fake.client,['vo_return']);
    expect(fake.calls.map(c=>c.id)).toEqual(['vo_depart_0']);
    await fake.calls[0]!.finish();await flush();
    await fake.calls[1]!.finish();
    expect([...((await returning.result)!).plans.keys()]).toEqual(['vo_return']);
    expect(fake.peak()).toBe(1);
    expect(await reader.start(fake.client,[]).result).toEqual({plans:new Map(),errors:[]});
  });
});

/** Faithful prior view dispatch and result aggregation (ticket drops old results, but not their calls). */
async function legacy(c:Client,scope:string[]):Promise<ReclaimRound>{
  const settled=await Promise.allSettled(scope.map(id=>c.call('reclaim.plan',{volume_id:id,limit:20})));
  return {plans:new Map(settled.map((s,i)=>[scope[i]!,s.status==='fulfilled'?s.value.result:null] as const)),
    errors:settled.flatMap(s=>s.status==='rejected'?[s.reason]:[])};
}
async function fixture(delayMs:number){
  const model=await catalogue();
  let active=0,peak=0,calls=0;
  const transport:Transport={mode:'mock',subscribe:model.underlying.subscribe.bind(model.underlying),
    async call(req){active++;calls++;peak=Math.max(peak,active);
      try {if(delayMs)await wait(delayMs);return await model.answer(req);}
      finally {active--;}
    }};
  return {client:new Client(transport),metrics:()=>({calls,peak})};
}
async function virtual(n:number,rounds:number,bounded:boolean){
  const f=await fixture(500),reader=new ReclaimReader(),scope=ids('target',n);
  const pending:Promise<ReclaimRound|null>[]=[];
  const start=Date.now();
  for(let i=0;i<rounds;i++){
    if(i)await vi.advanceTimersByTimeAsync(100);
    pending.push(bounded?reader.start(f.client,scope).result:legacy(f.client,scope));
  }
  const latest=Date.now();
  let elapsed=0;
  void pending.at(-1)!.then(()=>{elapsed=Date.now()-latest;});
  await vi.runAllTimersAsync();
  const result=await Promise.all(pending);
  return {round:result.at(-1),summary:{n,rounds,elapsed,elapsedFromStart:Date.now()-start,...f.metrics(),answered:result.at(-1)?.plans.size,obsoleteCompleted:result.slice(0,-1).filter(x=>x!==null).length}};
}
it('pairs repeated heavy refresh scenarios over the real mock envelopes on a virtual clock',async()=>{
  vi.useFakeTimers();
  try {
    for(const [n,rounds] of [[1,1],[1,12],[6,12]] as const){
      const b=await virtual(n,rounds,false),a=await virtual(n,rounds,true);
      console.log(JSON.stringify({virtualBefore:b.summary,virtualAfter:a.summary}));
      expect(a.round).toEqual(b.round);
      expect(a.summary.peak).toBe(1);
      expect(a.summary.obsoleteCompleted).toBe(0);
      if(n===1&&rounds===12){expect(b.summary.calls).toBe(12);expect(a.summary.calls).toBe(4);expect(a.summary.elapsed).toBe(900);}
      if(n===6){expect(b.summary.calls).toBe(72);expect(a.summary.calls).toBe(9);expect(a.summary.elapsed).toBe(3400);}
    }
  } finally {vi.useRealTimers();}
});

async function immediate(n:number,rounds:number,bounded:boolean){
  const f=await fixture(0),reader=new ReclaimReader(),scope=ids('cpu',n);
  const start=performance.now();
  const all=Array.from({length:rounds},()=>bounded?reader.start(f.client,scope).result:legacy(f.client,scope));
  const result=await Promise.all(all);
  return {elapsed:performance.now()-start,round:result.at(-1),...f.metrics()};
}
const median=(values:number[])=>[...values].sort((a,b)=>a-b)[Math.floor(values.length/2)]!;
it('pairs actual no-delay mock plan-call overhead under a burst, reporting wall ms without a timing gate',async()=>{
  for(const [n,rounds] of [[1,8],[4,100]] as const){
    await immediate(n,rounds,false);await immediate(n,rounds,true);
    const before:number[]=[],after:number[]=[];
    for(let i=0;i<9;i++){
      let a,b;
      if(i%2===0){b=await immediate(n,rounds,false);a=await immediate(n,rounds,true);}
      else{a=await immediate(n,rounds,true);b=await immediate(n,rounds,false);}
      expect(a.round).toEqual(b.round);
      expect(b.calls).toBe(n*rounds);
      expect(a.calls).toBe(n+1);
      before.push(b.elapsed);after.push(a.elapsed);
    }
    console.log(JSON.stringify({wall:n,rounds,before:before.map(x=>+x.toFixed(3)),after:after.map(x=>+x.toFixed(3)),beforeMedian:+median(before).toFixed(3),afterMedian:+median(after).toFixed(3),faster:after.filter((x,i)=>x<before[i]!).length}));
  }
});
