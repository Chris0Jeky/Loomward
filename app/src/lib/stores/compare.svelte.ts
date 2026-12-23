import type { CompareStatus, EventEnvelope, Job, JobResult } from '../contracts.gen';
import { isActive } from '../scan/model';
import { LoomwardError } from '../transport/client';
import { session } from './session.svelte';

/** The one comparison of same-size files over every granted folder: its counts, and the job while it runs. */
export class Compare {
  job = $state<Job | null>(null);
  status = $state<CompareStatus | null>(null);
  pending = $state(false);
  problem = $state('');
  /** Bumped when a run ends: answers built on the comparison are asked for again. */
  settled = $state(0);
  private ticket = 0;
  private connection = -1;

  get active(): boolean { return this.job !== null && isActive(this.job.state); }

  /** Another connection may be another engine: its jobs and counts are not this one's. */
  private align(): number {
    if (this.connection !== session.connectionEpoch) { this.connection = session.connectionEpoch; this.job = null; this.status = null; this.ticket++; }
    return this.connection;
  }
  private apply(job: Job): void {
    const old = this.job;
    if (job.kind !== 'compare' || (old && (job.seq < old.seq || (job.job_id === old.job_id && job.rev < old.rev)))) return;
    const ended = this.active && !isActive(job.state);
    this.job = job;
    if (ended) { this.settled++; void this.count(); }
  }
  onEvent(e: EventEnvelope): void {
    if (e.event === 'job.state') { this.align(); this.apply((e.data as unknown as JobResult).job); }
  }
  /** Reads the last job and the counts, after a reload, a scan or a change of folders. */
  async sync(): Promise<void> {
    const c = session.client;
    if (!c) return;
    const at = this.align();
    try {
      const { result } = await c.call('jobs.list', { kinds: ['compare'], limit: 1 });
      if (at === session.connectionEpoch && result.jobs[0]) this.apply(result.jobs[0]);
    } catch (e) { const said = session.handle(e); if (at === this.connection) this.problem = said; }
    await this.count();
  }
  private async count(): Promise<void> {
    const c = session.client;
    if (!c) return;
    const at = this.align(), mine = ++this.ticket;
    const stands = () => mine === this.ticket && at === session.connectionEpoch;
    try {
      const { result } = await c.call('compare.status', {}, { deadlineMs: 15_000 });
      if (stands()) { this.status = result; this.problem = ''; }
    } catch (e) { const said = session.handle(e); if (stands()) { this.status = null; this.problem = said; } }
  }
  /** Events carry progress; this covers a lost one. */
  async refresh(): Promise<void> {
    const c = session.client, job = this.job;
    if (!c || !job) return;
    const at = this.align();
    try {
      const { result } = await c.call('jobs.get', { job_id: job.job_id });
      if (at === session.connectionEpoch) this.apply(result.job);
    } catch (e) { session.handle(e); }
  }
  async start(): Promise<void> { await this.ask('compare.start', {}); }
  async pause(): Promise<void> { if (this.job && this.active) await this.ask('jobs.cancel', { job_id: this.job.job_id }); }

  private async ask(command: 'compare.start' | 'jobs.cancel', payload: Record<string, never> | { job_id: string }): Promise<void> {
    const c = session.client;
    if (!c || this.pending) return;
    this.pending = true; this.problem = '';
    const at = this.align();
    try {
      const { result } = command === 'compare.start' ? await c.call(command, {}) : await c.call(command, payload as { job_id: string });
      if (at === session.connectionEpoch) this.apply(result.job);
    } catch (e) {
      const said = session.handle(e);
      if (at !== session.connectionEpoch) return;
      // Busy: one runs already. Follow it.
      if (e instanceof LoomwardError && e.code === 'busy') await this.sync(); else this.problem = said;
    } finally { this.pending = false; }
  }
}
