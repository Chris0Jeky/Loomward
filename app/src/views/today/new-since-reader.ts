import type { ChangesNewSince } from '../../lib/contracts.gen';
import type { Client } from '../../lib/transport/client';

// Native Desktop::MAX_CALLS is four. Today should not fill every IPC slot
// with its background comparison reads. This caps outstanding client calls,
// not backend execution after an HTTP request has been aborted.
export const NEW_SINCE_CONCURRENCY = 2;

export interface NewSinceRound {
  reads: Map<string, ChangesNewSince | null>;
  /** Original failures in requested-root order, for session.handle and the partial disclosure. */
  errors: unknown[];
}

export interface NewSinceRequest {
  /** null means this request was superseded or cancelled; never a completed empty result. */
  result: Promise<NewSinceRound | null>;
  cancel(): void;
}

interface Batch {
  client: Client;
  ids: string[];
  current: () => boolean;
  stop: AbortController;
  next: number;
  done: number;
  settled: PromiseSettledResult<ChangesNewSince>[];
  resolve: (round: NewSinceRound | null) => void;
}

/**
 * One latest-wins queue for Today comparisons. Cancellation stops unsent work
 * and asks the transport to abort; slots belong to the actual call promises
 * until they settle, even on Tauri where call() ignores AbortSignal.
 */
export class NewSinceReader {
  private pending: Batch | null = null;
  private active = 0;

  start(client: Client, ids: readonly string[], current = () => true): NewSinceRequest {
    // A caller found stale before admission must not evict live work.
    if (!current()) return { result: Promise.resolve(null), cancel: () => {} };
    if (this.pending) this.cancel(this.pending);
    let resolve!: Batch['resolve'];
    const result = new Promise<NewSinceRound | null>(r => { resolve = r; });
    const batch: Batch = { client, ids: [...ids], current, stop: new AbortController(),
      next: 0, done: 0, settled: [], resolve };
    this.pending = batch;
    this.pump();
    return { result, cancel: () => this.cancel(batch) };
  }

  private cancel(batch: Batch): void {
    // A view being unmounted can still hold a request from an older round.
    if (this.pending !== batch) return;
    this.pending = null;
    batch.stop.abort();
    batch.ids.length = 0;
    batch.settled.length = 0;
    batch.current = () => false;
    batch.resolve(null);
    // Do not free active slots here. A call may ignore abort.
  }

  private pump(): void {
    while (this.pending) {
      const batch = this.pending;
      if (!batch.current()) {
        this.cancel(batch);
        return;
      }
      if (batch.done === batch.ids.length) {
        this.pending = null;
        const reads: NewSinceRound['reads'] = new Map();
        const errors: unknown[] = [];
        // Input order, not completion order, including a repeated input id.
        for (let i = 0; i < batch.ids.length; i++) {
          const answer = batch.settled[i]!;
          reads.set(batch.ids[i]!, answer.status === 'fulfilled' ? answer.value : null);
          if (answer.status === 'rejected') errors.push(answer.reason);
        }
        batch.ids.length = 0;
        batch.settled.length = 0;
        batch.current = () => false;
        batch.resolve({ reads, errors });
        return;
      }
      if (this.active >= NEW_SINCE_CONCURRENCY || batch.next >= batch.ids.length) return;
      const i = batch.next++;
      this.active++;
      void this.readOne(batch, i, batch.ids[i]!);
    }
  }

  private async readOne(batch: Batch, index: number, id: string): Promise<void> {
    let answer: PromiseSettledResult<ChangesNewSince>;
    try {
      const value = await batch.client.call('changes.new_since', { root_id: id, baseline_run: null, limit: 1 },
        { signal: batch.stop.signal });
      answer = { status: 'fulfilled', value: value.result };
    } catch (reason) {
      answer = { status: 'rejected', reason };
    }
    this.active--;
    if (this.pending === batch) {
      if (!batch.current()) this.cancel(batch);
      else {
        batch.settled[index] = answer;
        batch.done++;
      }
    }
    this.pump();
  }
}

// Shared across Today mounts: visiting another view and returning cannot
// bypass the budget while a previous desktop read is still in flight.
export const todayNewSinceReader = new NewSinceReader();
