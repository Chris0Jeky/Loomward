import { describe, expect, it, vi } from 'vitest';
import { Client, LoomwardError } from '../../src/lib/transport/client';
import { createHttpTransport } from '../../src/lib/transport/http';
import { TransportError } from '../../src/lib/transport/transport';
import type { EventEnvelope } from '../../src/lib/contracts.gen';

const meta = { served_at: '2026-10-01T00:00:00Z', elapsed_ms: 1, dataset_class: 'synthetic', budget_hit: false, catalog_rev: '1', state_rev: null };
const env = (epoch: string, seq: number, event: EventEnvelope['event'], data: Record<string, unknown>): EventEnvelope =>
  ({ protocol: 'loomward/3', epoch, seq, event, at: '2026-10-01T00:00:00Z', catalog_rev: null, state_rev: null, data });
const ev = (seq: number, epoch = 'e1') => env(epoch, seq, 'roots.changed', {});
/** `stream.hello` is unsequenced: its envelope seq is the current last_seq. */
const hello = (epoch: string, last: number) => env(epoch, last, 'stream.hello', { session_started_at: '2026-10-01T00:00:00Z', epoch, last_seq: last, oldest_replayable_seq: 1, dataset_class: 'synthetic' });
const lagged = (epoch: string, reason: string, seq = 0) => env(epoch, seq, 'stream.lagged', { reason, dropped: null, resync: ['roots'] });
const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status });
const asFetch = (f: (url: string, init: RequestInit) => Promise<Response>) => f as unknown as typeof fetch;
const idOf = (init: RequestInit) => (JSON.parse(init.body as string) as { request_id: string }).request_id;
/** Parks until the transport aborts it, so a loop that should stop does not spin. */
const hang = (init: RequestInit) => new Promise<never>((_, rej) => init.signal!.addEventListener('abort', () => rej(new Error('aborted'))));

describe('http transport', () => {
  it.each([false, true])('closes after 45 seconds of silence and resumes on a fresh connection (heartbeat: %s)', async (heartbeat) => {
    vi.useFakeTimers();
    const signals: AbortSignal[] = [];
    const ids: (string | undefined)[] = [];
    const states: string[] = [];
    const got: EventEnvelope[] = [];
    let stream!: ReadableStreamDefaultController<Uint8Array>;
    const t = createHttpTransport({
      base: 'http://127.0.0.1:8765', token: 'synthetic-token',
      fetchImpl: asFetch(async (_url, init) => {
        signals.push(init.signal!);
        ids.push((init.headers as Record<string, string>)['Last-Event-ID']);
        return new Response(new ReadableStream<Uint8Array>({
          start(c) {
            stream = c;
            init.signal!.addEventListener('abort', () => c.error(new Error('aborted')), { once: true });
            c.enqueue(new TextEncoder().encode(`data: ${JSON.stringify(hello('e1', 7))}\n\n`));
          },
        }));
      }),
    });
    const stop = t.subscribe((e) => got.push(e), (s) => states.push(s));
    try {
      await vi.advanceTimersByTimeAsync(44_999);
      expect(states).toEqual(['open']);
      expect(got).toEqual([hello('e1', 7)]);
      if (heartbeat) {
        stream.enqueue(new TextEncoder().encode(`data: ${JSON.stringify(hello('e1', 7))}\n\n`));
        await vi.advanceTimersByTimeAsync(44_999);
        expect(states).toEqual(['open']);
      }
      await vi.advanceTimersByTimeAsync(1);
      expect(states).toEqual(['open', 'closed']);
      expect(signals[0]!.aborted).toBe(true);
      await vi.advanceTimersByTimeAsync(499);
      expect(signals).toHaveLength(1);
      await vi.advanceTimersByTimeAsync(1);
      expect(states).toEqual(['open', 'closed', 'open']);
      expect(ids).toEqual([undefined, 'e1.7']);
      expect(signals[1]!.aborted).toBe(false);
      stop();
      await vi.advanceTimersByTimeAsync(90_000);
      expect(signals[1]!.aborted).toBe(true);
      expect(signals).toHaveLength(2);
      expect(states).toEqual(['open', 'closed', 'open']);
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      stop();
      vi.useRealTimers();
    }
  });

  it('posts the envelope with the token header and returns the result', async () => {
    let seen: { url: string; init: RequestInit } | undefined;
    const t = createHttpTransport({
      base: 'http://127.0.0.1:9',
      token: 'tok'.repeat(8),
      fetchImpl: asFetch(async (url, init) => {
        seen = { url, init };
        return json({ protocol: 'loomward/3', request_id: idOf(init), ok: true, result: { hello: 1 }, meta });
      }),
    });
    const { result } = await new Client(t).call('roots.list', {});
    expect(result).toEqual({ hello: 1 });
    expect(seen!.url).toBe('http://127.0.0.1:9/api/v3/call');
    const h = seen!.init.headers as Record<string, string>;
    expect(h['X-Loomward-Token']).toBe('tok'.repeat(8));
    expect(h['Content-Type']).toBe('application/json');
    expect(seen!.init.credentials).toBe('omit');
  });

  it('turns an error envelope into LoomwardError', async () => {
    const t = createHttpTransport({
      base: 'http://x',
      token: 't',
      fetchImpl: asFetch(async (_u, init) =>
        json({ protocol: 'loomward/3', request_id: idOf(init), ok: false, error: { code: 'stale_generation', message: 'old', retryable: true, detail: null } }),
      ),
    });
    const err = await new Client(t).call('roots.list', {}).catch((e) => e);
    expect(err).toBeInstanceOf(LoomwardError);
    expect(err).toMatchObject({ code: 'stale_generation', retryable: true });
  });

  it('preserves cancellation after headers arrive while the response body is still loading', async () => {
    const controller = new AbortController();
    const cancelled = new DOMException('view was left', 'AbortError');
    let reading!: () => void;
    const started = new Promise<void>((resolve) => { reading = resolve; });
    const t = createHttpTransport({
      base: 'http://x', token: 't',
      fetchImpl: asFetch(async (_url, init) => new Response(new ReadableStream<Uint8Array>({
        start(body) { init.signal!.addEventListener('abort', () => body.error(init.signal!.reason), { once: true }); },
        pull() { reading(); },
      }))),
    });
    const pending = new Client(t).call('roots.list', {}, { signal: controller.signal });
    await started;
    controller.abort(cancelled);
    await expect(pending).rejects.toBe(cancelled);
  });

  it('treats network failure, non-200, non-JSON and foreign envelopes as transport faults', async () => {
    const mk = (f: () => Promise<Response>) => new Client(createHttpTransport({ base: 'http://x', token: 't', fetchImpl: asFetch(f) }));
    await expect(mk(async () => { throw new TypeError('Failed to fetch'); }).call('roots.list', {})).rejects.toBeInstanceOf(TransportError);
    await expect(mk(async () => json({}, 403)).call('roots.list', {})).rejects.toBeInstanceOf(TransportError);
    await expect(mk(async () => new Response('<html>')).call('roots.list', {})).rejects.toBeInstanceOf(TransportError);
    await expect(mk(async () => json({ protocol: 'loomward/3', request_id: 'r_other', ok: true, result: {}, meta })).call('roots.list', {})).rejects.toBeInstanceOf(TransportError);
  });

  it('streams events, ends a connection at a garbled frame, and resumes with Last-Event-ID', async () => {
    const frame = (e: EventEnvelope) => `id: ${e.epoch}.${e.seq}\nevent: ${e.event}\ndata: ${JSON.stringify(e)}\n\n`;
    // The engine replays from the resume point, so the second connection starts after seq 1.
    const bodies = [frame(ev(1)) + 'data: {not json\n\n' + frame(ev(3)), frame(ev(3)) + frame(ev(4))];
    const headersSeen: Record<string, string>[] = [];
    const got: number[] = [];
    const states: string[] = [];
    let n = 0;
    let release!: () => void;
    const done = new Promise<void>((r) => (release = r));
    const t = createHttpTransport({
      base: 'http://x',
      token: 't',
      sleep: async () => {},
      fetchImpl: asFetch(async (_u, init) => {
        headersSeen.push(init.headers as Record<string, string>);
        const i = n++;
        return i < bodies.length ? new Response(bodies[i]) : hang(init);
      }),
    });
    const stop = t.subscribe((e) => { got.push(e.seq); if (e.seq === 4) release(); }, (s) => states.push(s), null);
    await done;
    stop();
    expect(got).toEqual([1, 3, 4]);
    expect(headersSeen[0]!['Last-Event-ID']).toBeUndefined();
    expect(headersSeen[1]!['Last-Event-ID']).toBe('e1.1'); // the frame id `<epoch>.<seq>`, never a bare seq; not past the garbled frame
    expect(headersSeen[0]!['X-Loomward-Token']).toBe('t');
    expect(states.slice(0, 3)).toEqual(['open', 'closed', 'open']);
  });

  /** Runs the transport over canned SSE bodies; resolves with what each request sent and what was delivered. */
  async function replay(bodies: EventEnvelope[][], resume?: { epoch: string; seq: number }) {
    const frames = bodies.map((evs) => evs.map((e) => `id: ${e.epoch}.${e.seq}\nevent: ${e.event}\ndata: ${JSON.stringify(e)}\n\n`).join(''));
    const ids: (string | undefined)[] = [];
    const got: string[] = [];
    let n = 0;
    let release!: () => void;
    const done = new Promise<void>((r) => (release = r));
    const t = createHttpTransport({
      base: 'http://x',
      token: 't',
      sleep: async () => {},
      fetchImpl: asFetch(async (_u, init) => {
        ids.push((init.headers as Record<string, string>)['Last-Event-ID']);
        const i = n++;
        if (i < frames.length) return new Response(frames[i]);
        release();
        return hang(init);
      }),
    });
    const stop = t.subscribe((e) => got.push(`${e.event}:${e.epoch}.${e.seq}`), () => {}, resume);
    await done;
    stop();
    return { ids, got };
  }

  it('cannot resume a connection dropped before its first frame, then resumes after hello', async () => {
    const { ids, got } = await replay([[], [hello('e1', 0)], []]);
    expect(ids).toEqual([undefined, undefined, 'e1.0', 'e1.0']);
    expect(got).toEqual(['stream.hello:e1.0']);
  });

  it('records the epoch from stream.hello and does not let the unsequenced hello skip a replay', async () => {
    const { ids } = await replay([
      [hello('e1', 5), ev(6)], // first connection: hello carries last_seq 5, then seq 6 arrives
      [hello('e1', 9)],        // reconnect drops after the hello, before the replay of 7..9
      [hello('e1', 9)],
    ]);
    expect(ids).toEqual([undefined, 'e1.6', 'e1.6', 'e1.6']);
  });

  it('jumps to the new epoch on epoch_changed and drops duplicates inside an epoch', async () => {
    const { ids, got } = await replay(
      [
        [hello('e2', 3), lagged('e2', 'epoch_changed'), ev(4, 'e2'), ev(4, 'e2'), ev(2, 'e2')],
        [],
      ],
      { epoch: 'e1', seq: 40 },
    );
    expect(ids).toEqual(['e1.40', 'e2.4', 'e2.4']);
    expect(got).toEqual(['stream.hello:e2.3', 'stream.lagged:e2.0', 'roots.changed:e2.4']);
  });

  it.each([0, 6])('delivers subscriber_overflow with seq %i (unsequenced or equal to the last applied) and keeps the resume point', async (seq) => {
    const { ids, got } = await replay([[hello('e1', 5), ev(6), lagged('e1', 'subscriber_overflow', seq)], []]);
    expect(got).toEqual(['stream.hello:e1.5', 'roots.changed:e1.6', `stream.lagged:e1.${seq}`]);
    expect(ids).toEqual([undefined, 'e1.6', 'e1.6']);
  });

  it('advances the resume point past a subscriber_overflow lagged that carries a later seq', async () => {
    const { ids } = await replay([[hello('e1', 5), ev(6), lagged('e1', 'subscriber_overflow', 9)], []]);
    expect(ids).toEqual([undefined, 'e1.9', 'e1.9']);
  });

  it('after replay_gap resumes from the hello last_seq, not from the stale seq or the lagged seq 0', async () => {
    const { ids } = await replay([[hello('e1', 500), lagged('e1', 'replay_gap')], []], { epoch: 'e1', seq: 40 });
    expect(ids).toEqual(['e1.40', 'e1.500', 'e1.500']);
  });

  it('reports closed when the stream cannot open', async () => {
    const states: string[] = [];
    let n = 0;
    let release!: () => void;
    const done = new Promise<void>((r) => (release = r));
    const t = createHttpTransport({
      base: 'http://x',
      token: 't',
      sleep: async () => {},
      fetchImpl: asFetch(async (_u, init) => (++n > 2 ? hang(init) : json({}, 403))),
    });
    const stop = t.subscribe(() => {}, (s) => { states.push(s); if (states.length === 2) release(); });
    await done;
    stop();
    expect(states).toEqual(['closed', 'closed']);
  });
  it('bounds a streamed response body: stops reading past the cap and cancels', async () => {
    let pulls = 0;
    let cancelled = false;
    const body = new ReadableStream<Uint8Array>({
      pull(c) { pulls++; c.enqueue(new Uint8Array(1024 * 1024)); },
      cancel() { cancelled = true; },
    });
    const client = new Client(createHttpTransport({ base: 'http://x', token: 't', fetchImpl: asFetch(async () => new Response(body)) }));
    await expect(client.call('roots.list', {})).rejects.toThrow(/too large/);
    expect(cancelled).toBe(true);
    expect(pulls).toBeLessThan(20); // 8 MiB cap, not an unbounded read
  });

  it('rejects an oversized Content-Length before reading the body', async () => {
    let pulls = 0;
    const body = new ReadableStream<Uint8Array>({ pull(c) { pulls++; c.enqueue(new Uint8Array(8)); } });
    const res = new Response(body, { headers: { 'Content-Length': String(64 * 1024 * 1024) } });
    const client = new Client(createHttpTransport({ base: 'http://x', token: 't', fetchImpl: asFetch(async () => res) }));
    await expect(client.call('roots.list', {})).rejects.toThrow(/too large/);
    expect(pulls).toBeLessThanOrEqual(1);
  });

  it('closes and reconnects when the event stream never ends a line', async () => {
    const states: string[] = [];
    let n = 0;
    let release!: () => void;
    const done = new Promise<void>((r) => (release = r));
    const t = createHttpTransport({
      base: 'http://x',
      token: 't',
      sleep: async () => {},
      sseLimits: { maxLine: 256, maxEvent: 1024 },
      fetchImpl: asFetch(async (_u, init) => {
        if (++n > 2) return hang(init);
        return new Response(new ReadableStream<Uint8Array>({ pull(c) { c.enqueue(new TextEncoder().encode('x'.repeat(100))); } }));
      }),
    });
    const stop = t.subscribe(() => {}, (s) => { states.push(s); if (states.length >= 4) release(); });
    await done;
    stop();
    expect(states.slice(0, 4)).toEqual(['open', 'closed', 'open', 'closed']);
  });

  const sseFrame = (e: EventEnvelope) => `id: ${e.epoch}.${e.seq}\nevent: ${e.event}\ndata: ${JSON.stringify(e)}\n\n`;

  /** Serves `body(n)` for the n-th connection (from 0); resolves once the stream fails or 10 connections were made. */
  async function poisoned(body: (n: number) => string | null, limits = { maxLine: 4096, maxEvent: 1024 }) {
    const ids: (string | undefined)[] = [];
    const states: [string, string | undefined][] = [];
    const got: string[] = [];
    let release!: () => void;
    const done = new Promise<void>((r) => (release = r));
    const t = createHttpTransport({
      base: 'http://x',
      token: 't',
      sleep: async () => {},
      sseLimits: limits,
      fetchImpl: asFetch(async (_u, init) => {
        ids.push((init.headers as Record<string, string>)['Last-Event-ID']);
        const b = ids.length > 10 ? null : body(ids.length - 1);
        if (b === null) { release(); return hang(init); }
        return new Response(b);
      }),
    });
    const stop = t.subscribe(
      (e) => got.push(`${e.event}:${e.epoch}.${e.seq}`),
      (s, reason) => { states.push([s, reason]); if (s === 'failed') release(); },
    );
    await done;
    await new Promise((r) => setTimeout(r, 0)); // let a loop that should have stopped show itself
    stop();
    return { ids, states, got };
  }

  it('goes terminal with a surfaced reason when an oversized frame keeps coming back at the same point', async () => {
    const poison = `id: e1.2\ndata: ${'x'.repeat(2000)}\n\n`;
    const { ids, states, got } = await poisoned(() => sseFrame(hello('e1', 1)) + poison);
    expect(ids).toEqual([undefined, 'e1.1', 'e1.1']); // three attempts, then it stops: never an endless refetch
    expect(states.at(-1)![0]).toBe('failed');
    expect(states.at(-1)![1]).toMatch(/too large/);
    expect(states.filter(([s]) => s === 'failed')).toHaveLength(1);
    expect(got).toEqual(Array(3).fill('stream.hello:e1.1')); // the good frame before the poison, on each connection; nothing invented
  });

  it.each([
    ['not JSON', 'data: {not json\n\n'],
    ['not an envelope', `data: ${JSON.stringify({ protocol: 'other' })}\n\n`],
    ['a known event with a bad seq', `data: ${JSON.stringify({ ...ev(2), seq: -1 })}\n\n`],
    ['an unknown event without the envelope fields', `data: ${JSON.stringify({ protocol: 'loomward/3', event: 'future.event' })}\n\n`],
  ])('ends the connection on a frame that is %s and goes terminal when it repeats', async (_label, garbled) => {
    const { ids, states, got } = await poisoned(() => sseFrame(hello('e1', 0)) + sseFrame(ev(1)) + garbled + sseFrame(ev(3)));
    expect(ids).toEqual([undefined, 'e1.1', 'e1.1']);
    // ev(3) after the poison is never applied out of order; the replayed ev(1) is a duplicate and dropped.
    expect(got.filter((g) => !g.startsWith('stream.hello'))).toEqual(['roots.changed:e1.1']);
    expect(states.map(([s]) => s)).toEqual(['open', 'closed', 'open', 'closed', 'open', 'failed']);
    expect(states[1]![1]).toMatch(/not|bad|envelope/);
  });

  it('recovers when a poisoned frame was transient: the replay from the last good point reads cleanly', async () => {
    const { ids, states, got } = await poisoned((n) => {
      if (n === 0) return sseFrame(hello('e1', 0)) + sseFrame(ev(1)) + 'data: {not json\n\n';
      if (n === 1) return sseFrame(hello('e1', 3)) + sseFrame(ev(2)) + sseFrame(ev(3));
      return null;
    });
    expect(ids).toEqual([undefined, 'e1.1', 'e1.3']);
    expect(got).toEqual(['stream.hello:e1.0', 'roots.changed:e1.1', 'stream.hello:e1.3', 'roots.changed:e1.2', 'roots.changed:e1.3']);
    expect(states.map(([s]) => s)).toEqual(['open', 'closed', 'open', 'closed']);
  });

  it('counts poison afresh once the resume point advances', async () => {
    // Each connection makes progress before its poison frame, so no single point repeats three times.
    const { ids, states } = await poisoned((n) => (n < 4 ? sseFrame(hello('e1', n)) + sseFrame(ev(n + 1)) + 'data: {\n\n' : null));
    expect(ids).toEqual([undefined, 'e1.1', 'e1.2', 'e1.3', 'e1.4']);
    expect(states.some(([s]) => s === 'failed')).toBe(false);
  });

  it('an ordinary drop between poisoned connections breaks the run', async () => {
    const poison = sseFrame(hello('e1', 1)) + 'data: {\n\n';
    // poison, poison, a clean connection that ends (network drop), poison, poison: never three in a row.
    const { ids, states } = await poisoned((n) => (n < 5 ? (n === 2 ? sseFrame(hello('e1', 1)) : poison) : null));
    expect(ids).toEqual([undefined, 'e1.1', 'e1.1', 'e1.1', 'e1.1', 'e1.1']);
    expect(states.some(([s]) => s === 'failed')).toBe(false);
  });

  it('skips a well-formed envelope for an event this build does not know, without ending the stream', async () => {
    const future = { ...ev(2), event: 'future.event' };
    const { ids, states, got } = await poisoned((n) => (n === 0 ? sseFrame(hello('e1', 0)) + sseFrame(ev(1)) + `data: ${JSON.stringify(future)}\n\n` + sseFrame(ev(3)) : null));
    expect(got).toEqual(['stream.hello:e1.0', 'roots.changed:e1.1', 'roots.changed:e1.3']);
    expect(ids).toEqual([undefined, 'e1.3']);
    expect(states.map(([s]) => s)).toEqual(['open', 'closed']);
  });
});

it('delivers fragmented multiline JSON once and reconnects at the delivered sequence', async () => {
  const envelope = env('demo0001', 1, 'health.warning', { code: 'scan_throttled', message: '🌲', at: '2026-10-01T00:00:00Z' });
  const jsonText = JSON.stringify(envelope);
  const comma = jsonText.indexOf(',') + 1;
  // Two data lines comprise one legal JSON event. Empty body reads are a no-op;
  // a UTF-8 payload value is also split inside its four-byte scalar.
  const text = [`data: ${jsonText.slice(0, comma)}\r`, '', `\ndata: ${jsonText.slice(comma)}\r\n\r\n`];
  const ids: (string | undefined)[] = [];
  const got: EventEnvelope[] = [];
  let finish!: () => void;
  const resumed = new Promise<void>((resolve) => { finish = resolve; });
  const t = createHttpTransport({ base: 'http://x', token: 'synthetic', sleep: async () => {},
    fetchImpl: asFetch(async (_url, init) => {
      ids.push((init.headers as Record<string, string>)['Last-Event-ID']);
      if (ids.length > 1) { finish(); return hang(init); }
      return new Response(new ReadableStream<Uint8Array>({ start(w) {
        for (const part of text) {
          const bytes = new TextEncoder().encode(part);
          if (bytes.length === 0) w.enqueue(bytes);
          else for (const byte of bytes) w.enqueue(Uint8Array.of(byte));
        }
        w.close();
      } }));
    }),
  });
  const stop = t.subscribe((e) => got.push(e), () => {});
  try { await resumed; } finally { stop(); }
  expect(got).toEqual([envelope]);
  expect(ids).toEqual([undefined, 'demo0001.1']);
});
