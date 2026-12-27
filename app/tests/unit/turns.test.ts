import { describe, expect, it, vi } from 'vitest';
import { Turns } from '../../src/lib/turns';

/** Reads that end when the test says so, and what was sent so far. */
function engine() {
  const sent: string[] = [], answers = new Map<string, { ok(): void; fail(e: Error): void }>();
  const call = (id: string) => new Promise<string>((ok, fail) => { sent.push(id); answers.set(id, { ok: () => ok(`answer ${id}`), fail }); });
  const answer = async (...ids: string[]) => { for (const id of ids) { answers.get(id)!.ok(); await new Promise((r) => setTimeout(r)); } };
  return { sent, answers, call, answer };
}
const always = () => true;

describe('the reads a page makes by itself take turns', () => {
  it('two run at once over all rounds, and the answers keep the order that was asked for', async () => {
    const { sent, call, answer } = engine(), turns = new Turns();
    const first = turns.read(['a', 'b', 'c'], call, always), second = turns.read(['x'], call, always);
    expect(sent).toEqual(['a', 'b']);
    await answer('b');
    expect(sent).toHaveLength(3);
    await answer('a', 'x', 'c');
    expect((await first)!.map((t) => t.status === 'fulfilled' && t.value)).toEqual(['answer a', 'answer b', 'answer c']);
    expect(await second).toHaveLength(1);
  });

  it('a long round does not hold back a short one that comes later', async () => {
    const { sent, call, answer } = engine(), turns = new Turns();
    void turns.read(Array.from({ length: 40 }, (_, i) => `folder ${i}`), call, always);
    void turns.read(['plan 0', 'plan 1'], call, always);
    void turns.read(['peek'], call, always);
    for (let n = 0; n < 6; n++) await answer(sent[n]!);
    expect(sent.slice(0, 8)).toEqual(['folder 0', 'folder 1', 'folder 2', 'plan 0', 'peek', 'folder 3', 'plan 1', 'folder 4']);
  });

  it('a failed read is told as a failure in its place, also one that fails before it is sent', async () => {
    const { answers, call, answer } = engine(), turns = new Turns();
    const round = turns.read(['a', 'b', 'c'], (id) => { if (id === 'c') throw new Error('not sent'); return call(id); }, always);
    answers.get('a')!.fail(new Error('unreadable'));
    await answer('b');
    expect(await round).toEqual([{ status: 'rejected', reason: new Error('unreadable') }, { status: 'fulfilled', value: 'answer b' }, { status: 'rejected', reason: new Error('not sent') }]);
  });

  it('a round nobody wants any more sends nothing more, tells null, and keeps its places until the engine is done', async () => {
    const { sent, call, answer } = engine(), turns = new Turns();
    let wanted = true;
    const old = turns.read(['a', 'b', 'c', 'd'], call, () => wanted), next = turns.read(['x'], call, always);
    wanted = false;
    expect(sent).toEqual(['a', 'b']); // both are still running, so the next round waits
    await answer('a');
    expect(await old).toBeNull();
    wanted = true; // too late: a round that was dropped does not come back
    await answer('b', 'x');
    expect(await next).toHaveLength(1);
    expect(sent).toEqual(['a', 'b', 'x']);
  });

  it('no folders is an answer, unless nobody wants it', async () => {
    const { call } = engine(), turns = new Turns();
    expect(await turns.read([], call, always)).toEqual([]);
    expect(await turns.read([], call, () => false)).toBeNull();
    expect(await turns.read(['a'], call, () => false)).toBeNull();
  });

  it('an answer that never comes is a failure in the end, and does not stop the queue', async () => {
    vi.useFakeTimers();
    try {
      const turns = new Turns();
      const lost = turns.read(['a', 'b'], () => new Promise<never>(() => {}), always), next = turns.read(['x'], async () => 'answer x', always);
      await vi.advanceTimersByTimeAsync(30_000);
      expect((await lost)!.map((t) => t.status)).toEqual(['rejected', 'rejected']);
      expect(await next).toEqual([{ status: 'fulfilled', value: 'answer x' }]);
      expect(vi.getTimerCount()).toBe(0);
    } finally { vi.useRealTimers(); }
  });
});
