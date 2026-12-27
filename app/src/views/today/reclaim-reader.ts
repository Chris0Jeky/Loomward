import type { ReclaimPlan } from '../../lib/contracts.gen';
import type { Client } from '../../lib/transport/client';

export interface ReclaimRound {
  plans: Map<string, ReclaimPlan | null>;
  errors: unknown[];
}
export interface ReclaimRequest {
  result: Promise<ReclaimRound | null>;
  cancel(): void;
}
interface Batch {
  client: Client; ids: string[]; current: () => boolean; next: number;
  plans: ReclaimRound['plans']; errors: unknown[];
  resolve: (round: ReclaimRound | null) => void;
}

/** Heavy comparison is not cheap enough to restart on every job/refresh event.
 * Drain a dispatched call without claiming IPC or server cancellation, and
 * keep only the newest pending target list. Unsent obsolete work never starts.
 */
export class ReclaimReader {
  private pending: Batch | null = null;
  private active = false;

  start(client: Client, ids: readonly string[], current = () => true): ReclaimRequest {
    if (!current()) return { result: Promise.resolve(null), cancel: () => {} };
    if (this.pending) this.cancel(this.pending);
    if (!ids.length) return { result: Promise.resolve({ plans: new Map(), errors: [] }), cancel: () => {} };
    let resolve!: Batch['resolve'];
    const result = new Promise<ReclaimRound | null>(r => { resolve = r; });
    const batch: Batch = { client, ids: [...ids], current, next: 0, plans: new Map(), errors: [], resolve };
    this.pending = batch;
    this.pump();
    return { result, cancel: () => this.cancel(batch) };
  }

  private cancel(batch: Batch): void {
    if (batch !== this.pending) return;
    this.pending = null;
    batch.ids.length = 0;
    batch.plans.clear();
    batch.errors.length = 0;
    batch.current = () => false;
    batch.resolve(null);
    // A fetch abort can return before a server's costly calculation stops.
    // Do not abort/reissue here; retain the single slot until settlement.
  }

  private pump(): void {
    const batch = this.pending;
    if (!batch) return;
    if (!batch.current()) { this.cancel(batch); return; }
    if (this.active) return;
    if (batch.next === batch.ids.length) {
      this.pending = null;
      batch.ids.length = 0;
      batch.current = () => false;
      batch.resolve({ plans: batch.plans, errors: batch.errors });
      return;
    }
    this.active = true;
    void this.readOne(batch, batch.ids[batch.next++]!);
  }

  private async readOne(batch: Batch, id: string): Promise<void> {
    let answer: PromiseSettledResult<ReclaimPlan>;
    try {
      const { result } = await batch.client.call('reclaim.plan', { volume_id: id, limit: 20 });
      answer = { status: 'fulfilled', value: result };
    } catch (reason) {
      answer = { status: 'rejected', reason };
    }
    this.active = false;
    if (this.pending === batch) {
      if (!batch.current()) this.cancel(batch);
      else {
        batch.plans.set(id, answer.status === 'fulfilled' ? answer.value : null);
        if (answer.status === 'rejected') batch.errors.push(answer.reason);
      }
    }
    this.pump();
  }
}

// The latest Today mounting can wait, but cannot duplicate a costly in-flight plan.
export const todayReclaimReader = new ReclaimReader();
