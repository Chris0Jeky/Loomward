import { afterEach, describe, expect, it, vi } from 'vitest';
import { session } from '../../src/lib/stores/session.svelte';
import type { EventEnvelope } from '../../src/lib/contracts.gen';
import { TransportError } from '../../src/lib/transport/transport';

const env = (event: EventEnvelope['event'], data: Record<string, unknown>): EventEnvelope =>
  ({ protocol: 'loomward/3', epoch: 'e1', seq: 0, event, at: '2026-10-01T00:00:00Z', catalog_rev: null, state_rev: null, data });
const hello = (epoch: string) => env('stream.hello', { session_started_at: 'x', epoch, last_seq: 0, oldest_replayable_seq: 1, dataset_class: 'synthetic' });
const lagged = (reason: string) => env('stream.lagged', { reason, dropped: null, resync: ['roots'] });
const feed = (e: EventEnvelope) => (session as unknown as { onEvent(e: EventEnvelope): void }).onEvent(e);

describe('session resync', () => {
  afterEach(() => { (session as unknown as { streamEpoch: string | null }).streamEpoch = null; });

  it('resyncs after the initial subscription, but not on a same-epoch heartbeat', () => {
    const before = session.epoch;
    feed(hello('e1'));
    expect(session.epoch).toBe(before + 1);
    feed(hello('e1'));
    expect(session.epoch).toBe(before + 1);
  });

  it('resyncs when a hello names a different epoch (the engine restarted)', () => {
    feed(hello('e1'));
    const before = session.epoch;
    feed(hello('e2'));
    expect(session.epoch).toBe(before + 1);
  });

  it('ignores a hello without a string epoch', () => {
    feed(hello('e1'));
    const before = session.epoch;
    feed(env('stream.hello', {}));
    expect(session.epoch).toBe(before);
    feed(hello('e2')); // the recorded epoch was not overwritten by the malformed hello
    expect(session.epoch).toBe(before + 1);
  });

  it.each(['epoch_changed', 'replay_gap', 'subscriber_overflow'])('resyncs on stream.lagged %s', (reason) => {
    const before = session.epoch;
    feed(lagged(reason));
    expect(session.epoch).toBe(before + 1);
  });
});

describe('session stream state', () => {
  type Internals = {
    onStreamState(s: string, reason?: string): void; connect(): Promise<void>; stopStream: (() => void) | null;
    streamFailed: boolean; client: unknown; transport: unknown;
  };
  const internals = session as unknown as Internals;
  afterEach(() => { internals.streamFailed = false; internals.client = null; internals.transport = null; internals.stopStream = null; });

  it('keeps a terminal failure that lands while a connect is in flight, and subscribes nothing new', async () => {
    let answer!: (v: unknown) => void;
    const subscribe = vi.fn(() => () => {});
    internals.client = { call: () => new Promise((r) => (answer = r)) };
    internals.transport = { subscribe };
    session.state = 'unavailable';
    const pending = internals.connect(); // the stream reopened, so the shell re-verifies the session
    internals.onStreamState('failed', 'the engine sent an event that is not JSON, 3 times at the same point in the stream');
    answer({ result: { dataset_class: 'synthetic' } });
    await pending;
    expect(session.state).toBe('unavailable');
    expect(session.reason).toMatch(/^Live updates stopped/);
    expect(subscribe).not.toHaveBeenCalled();
    await internals.connect(); // nor does a later retry or reopen undo it
    session.handle(new TransportError('engine not reachable'));
    internals.onStreamState('open');
    expect(session.state).toBe('unavailable');
    expect(session.reason).toMatch(/^Live updates stopped/);
    expect(subscribe).not.toHaveBeenCalled();
  });

  it('opens a new event stream when asked to try again, never resting on one that may be down', async () => {
    const stop = vi.fn();
    const fresh = vi.fn();
    const subscribe = vi.fn(() => fresh);
    internals.client = { call: () => Promise.resolve({ result: { dataset_class: 'synthetic' } }) };
    internals.transport = { subscribe };
    internals.stopStream = stop;
    session.state = 'unavailable';
    session.retry();
    expect(stop).toHaveBeenCalledTimes(1);
    await vi.waitFor(() => expect(subscribe).toHaveBeenCalledTimes(1));
    expect(session.state).toBe('connected');
    expect(internals.stopStream).toBe(fresh);
    // The new stream starts at the live point: what ended while there was none is only seen by a refetch, once.
    (session as unknown as { streamEpoch: string | null }).streamEpoch = 'e1';
    const before = session.epoch;
    feed(hello('e1'));
    feed(hello('e1'));
    expect(session.epoch).toBe(before + 1);
    (session as unknown as { streamEpoch: string | null }).streamEpoch = null;
  });

  it('keeps the terminal failure when the in-flight hello then rejects', async () => {
    let fail!: (e: unknown) => void;
    internals.client = { call: () => new Promise((_, rej) => (fail = rej)) };
    internals.transport = { subscribe: vi.fn() };
    session.state = 'unavailable';
    const pending = internals.connect();
    internals.onStreamState('failed', 'the engine sent an event that is not JSON');
    fail(new TransportError('engine not reachable'));
    await pending;
    expect(session.reason).toMatch(/^Live updates stopped.*Reload the page/);
  });

  it('shows a terminal stream failure with its reason and does not schedule a retry', () => {
    vi.useFakeTimers();
    try {
      session.state = 'connected';
      internals.onStreamState('failed', 'the engine sent an event that is not JSON, 3 times at the same point in the stream');
      expect(session.state).toBe('unavailable');
      expect(session.reason).toMatch(/^Live updates stopped: the engine sent an event that is not JSON.*Reload the page/);
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });

  it('names the reason when a stream closes for an unreadable frame', () => {
    session.state = 'connected';
    internals.onStreamState('closed', 'event stream event too large');
    expect(session.state).toBe('unavailable');
    expect(session.reason).toBe('event stream closed (event stream event too large); reconnecting');
  });
});
