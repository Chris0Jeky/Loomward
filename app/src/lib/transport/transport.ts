import type { EventEnvelope, RequestEnvelope, ResponseEnvelope, StreamEpoch } from '../contracts.gen';

export type TransportMode = 'mock' | 'http' | 'tauri';

/** The engine could not be reached or answered with something that is not an envelope. */
export class TransportError extends Error {
  override name = 'TransportError';
}

/**
 * Event stream state as seen by the shell: `closed` means the shell must show "unavailable" while the
 * transport reconnects; `failed` is terminal: the transport has stopped and will not reconnect.
 */
export type StreamState = 'open' | 'closed' | 'failed';

export interface Transport {
  readonly mode: TransportMode;
  /** Resolves with the response envelope (ok or error); rejects with `TransportError` on a transport fault. */
  call(request: RequestEnvelope, signal?: AbortSignal): Promise<ResponseEnvelope>;
  /** Starts an event stream; returns a stop function. `resume` continues after that point (semantics.md section 7). */
  subscribe(
    onEvent: (event: EventEnvelope) => void,
    /** `reason` says why a stream closed or failed, for display; absent when there is nothing to add. */
    onState: (state: StreamState, reason?: string) => void,
    resume?: ResumePoint | null,
  ): () => void;
}

/** Where a stream stopped: sequence numbers are comparable only inside one epoch. */
export interface ResumePoint {
  epoch: StreamEpoch;
  seq: number;
}

/**
 * Tracks the resume point of one event stream across reconnects (semantics.md section 7).
 * `accept` returns false for a duplicate (same epoch, `seq` at or below the last applied), which the
 * transport must drop. `stream.hello` is unsequenced and never advances the point inside an epoch,
 * or a reconnect that dropped mid-replay would skip the events still to come. A new epoch, and the
 * `epoch_changed` / `replay_gap` laggeds, jump to the hello's `last_seq`: the client refetches
 * everything then, so older events are moot. Every `stream.lagged` is delivered whatever its `seq` (it may be 0).
 */
export class ResumeTracker {
  point: ResumePoint | null;
  private helloLast: number | null = null;
  constructor(initial: ResumePoint | null = null) {
    this.point = initial;
  }

  accept(ev: EventEnvelope): boolean {
    if (ev.event === 'stream.hello') {
      const d = ev.data as { epoch?: unknown; last_seq?: unknown };
      this.helloLast = null;
      if (d.epoch === ev.epoch && Number.isSafeInteger(d.last_seq) && (d.last_seq as number) >= 0) {
        this.helloLast = Math.min(ev.seq, d.last_seq as number);
        if (this.point?.epoch !== ev.epoch) this.point = { epoch: ev.epoch, seq: this.helloLast };
      }
      return true;
    }
    if (ev.event === 'stream.lagged') {
      // A control event: always delivered, never deduplicated, whatever seq it carries (the examples use 0).
      const same = this.point?.epoch === ev.epoch;
      const reason = (ev.data as { reason?: unknown }).reason;
      if (reason === 'epoch_changed' || reason === 'replay_gap') {
        this.point = { epoch: ev.epoch, seq: Math.max(this.helloLast ?? 0, same ? this.point!.seq : 0) };
      } else if (same && ev.seq > this.point!.seq) {
        this.point!.seq = ev.seq; // subscriber_overflow: the stream continues, the gap is visible in seq
      }
      return true;
    }
    if (this.point?.epoch === ev.epoch) {
      if (ev.seq <= this.point.seq) return false;
      this.point.seq = ev.seq;
    } else {
      this.point = { epoch: ev.epoch, seq: ev.seq };
    }
    return true;
  }
}

const EVENT_NAMES = new Set([
  'stream.hello', 'stream.lagged', 'job.state', 'scan.progress', 'tree.invalidated',
  'telemetry.sample', 'learning.updated', 'roots.changed', 'volumes.changed', 'health.warning',
]);

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null && !Array.isArray(v);

/** Shape check for a response envelope; anything else is a transport fault, not data. */
export function asResponse(v: unknown, requestId: string): ResponseEnvelope {
  if (!isObject(v) || v.protocol !== 'loomward/3' || v.request_id !== requestId || typeof v.ok !== 'boolean') {
    throw new TransportError('response is not a loomward/3 envelope for this request');
  }
  if (v.ok) {
    if (!isObject(v.result) || !isObject(v.meta)) throw new TransportError('malformed response envelope');
  } else {
    if (!isObject(v.error) || typeof v.error.code !== 'string') {
      throw new TransportError('malformed response envelope');
    }
  }
  return v as unknown as ResponseEnvelope;
}

/**
 * A well-formed loomward/3 envelope naming an event this build does not know: a newer engine, not a
 * corrupt stream, so it is skipped rather than treated as poison. Every other field must still fit.
 */
export function isUnknownEvent(v: unknown): boolean {
  return isObject(v) && typeof v.event === 'string' && !EVENT_NAMES.has(v.event) && hasEnvelopeShape(v);
}

function hasEnvelopeShape(v: Record<string, unknown>): boolean {
  return v.protocol === 'loomward/3' && Number.isSafeInteger(v.seq) && (v.seq as number) >= 0 && isObject(v.data) &&
    typeof v.epoch === 'string' && v.epoch !== '';
}

/** Shape check for an event envelope; returns null for anything that does not fit. */
export function asEvent(v: unknown): EventEnvelope | null {
  if (!isObject(v) || typeof v.event !== 'string' || !EVENT_NAMES.has(v.event) || !hasEnvelopeShape(v)) return null;
  return v as unknown as EventEnvelope;
}
