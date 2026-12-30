import type { EventEnvelope, Job, JobResult } from '../contracts.gen';
import { isActive } from '../scan/model';
import { LoomwardError } from '../transport/client';
import { session } from './session.svelte';

/** Per-view state, ordered by the engine's submission/revision counters. */
export class Duplicates {
  book = $state<Record<string, Job>>({});
  pending = $state(false);
  problem = $state('');
  /** What the last look at a running inspection failed with: it goes with the next look that is answered. */
  private unanswered = '';
  private epoch: string | null = null;
  /** Bumped when the engine restarts: an answer requested before that belongs to the previous lifetime and is dropped (as Explorer's generation does). */
  private generation = 0;
  private sessionStartedAt: string | null = null;

  /** The HTTP hello can show a restart before the stream's hello arrives (as the scan store does). */
  private alignEpoch(): void {
    const startedAt = session.info?.session_started_at;
    if (startedAt && this.sessionStartedAt !== startedAt) {
      if (this.sessionStartedAt !== null) { this.book = {}; this.generation++; this.epoch = null; }
      this.sessionStartedAt = startedAt;
    }
  }
  /** Captured at dispatch: false once the engine lifetime or the client it asked has gone. */
  private capture(): () => boolean {
    this.alignEpoch();
    const generation = this.generation, client = session.client;
    return () => { this.alignEpoch(); return generation === this.generation && client === session.client; };
  }
  apply(job: Job): void {
    if (job.kind !== 'duplicates' || !job.root_id) return;
    const old = this.book[job.root_id];
    // An equal revision can restore evidence withheld while resynchronising.
    if (old && (job.seq < old.seq || (job.job_id === old.job_id && job.rev < old.rev))) return;
    this.book = { ...this.book, [job.root_id]: job };
  }
  onEvent(event: EventEnvelope): void {
    this.alignEpoch();
    if (this.epoch !== null && this.epoch !== event.epoch) { this.book = {}; this.generation++; }
    this.epoch = event.epoch;
    if (event.event === 'job.state') this.apply((event.data as unknown as JobResult).job);
  }
  async sync(): Promise<void> {
    const c = session.client;
    if (!c) return;
    const current = this.capture();
    this.book = Object.fromEntries(Object.entries(this.book).map(([root, job]) => [root, { ...job, duplicates: undefined }]));
    const { result } = await c.call('jobs.list', { kinds: ['duplicates'], limit: 50 });
    if (!current()) return;
    for (const job of result.jobs) this.apply(job);
    for (const job of Object.values(this.book)) {
      if (!current()) return;
      if (isActive(job.state) || !result.jobs.some(listed => listed.job_id === job.job_id)) await this.refresh(job);
    }
  }
  async refresh(job: Job): Promise<void> {
    if (!session.client) return;
    const current = this.capture();
    try {
      const { result } = await session.client.call('jobs.get', { job_id: job.job_id });
      if (!current()) return;
      this.apply(result.job);
      if (this.unanswered && this.problem === this.unanswered) this.problem = '';
      this.unanswered = '';
    } catch (e) {
      const message = session.handle(e); // a transport fault is still a fault; the problem text only for this lifetime
      if (current()) this.problem = this.unanswered = message;
    }
  }
  async start(rootId: string): Promise<void> {
    if (!session.client || this.pending) return;
    this.pending = true; this.problem = '';
    const current = this.capture(); // answers from a previous engine lifetime or client are dropped, as in sync()
    try {
      const { result } = await session.client.call('duplicates.inspect', { root_id: rootId, budget: { max_candidates: 200, max_bytes: '67108864', max_ms: 10000 } });
      if (current()) this.apply(result.job);
    } catch (e) {
      const message = session.handle(e);
      if (current()) this.problem = message;
      if (current() && e instanceof LoomwardError && e.code === 'busy' && typeof e.detail?.job_id === 'string') {
        try {
          const { result } = await session.client.call('jobs.get', { job_id: e.detail.job_id });
          if (current()) this.apply(result.job);
        } catch (follow) {
          const followMessage = session.handle(follow);
          if (current()) this.problem = followMessage;
        }
      }
    } finally { this.pending = false; }
  }
  async cancel(rootId: string): Promise<void> {
    const job = this.book[rootId];
    if (!session.client || !job || this.pending || !isActive(job.state)) return;
    this.pending = true; this.problem = '';
    const current = this.capture();
    try {
      const { result } = await session.client.call('duplicates.cancel', { job_id: job.job_id });
      if (current()) this.apply(result.job);
    } catch (e) {
      const message = session.handle(e);
      if (current()) this.problem = message;
    } finally { this.pending = false; }
  }
}
