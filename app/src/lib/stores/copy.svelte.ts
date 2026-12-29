import type { CopyApproval, CopyKeptReason, CopyLeftover, CopyLeftoverBlock, CopyPreview, CopyRefusalCode, CopyStatus, NodeId } from '../contracts.gen';
import { Client, LoomwardError } from '../transport/client';
import { session } from './session.svelte';

export interface CopyItem { node_id: NodeId; name: string }

const REASONS: Record<CopyRefusalCode, string> = {
  identity_unverified: 'The source or destination has no verified NTFS or ReFS identity.',
  cloud_placeholder: 'This item would need a cloud download. Loomward will not recall it.',
  reparse_point: 'A link, junction or other redirected entry is inside the selection.',
  unsupported_attribute: 'System, temporary, compressed, sparse, encrypted or integrity-stream items are not supported.',
  extended_attributes: 'Extended attributes cannot yet be preserved and verified.',
  alternate_streams_unsupported: 'Named data streams cannot be preserved on this destination.',
  too_many_streams: 'An item exceeds the limit of 64 named data streams.',
  special_file: 'This item is not an ordinary disk file.',
  source_changed: 'The source changed. Abandon this operation and make a new preview.',
  staging_name_taken: 'Something Loomward did not create already has a name this copy needs, or lies in its temporary folder. It is not part of this copy and is left untouched: keep it. Abandon this copy and make a new preview, which uses a new temporary folder.',
  staging_in_use: 'Another program has a staged file open for writing. Close it, abandon this copy and make a new preview.',
  changed_after_verification: 'The published copy changed after verification. It is kept, but is not verified.',
  source_in_use: 'Another program is writing to the source. Close it, abandon this copy and make a new preview.',
  access_denied: 'The source cannot be read or the destination cannot be written. Check access, abandon this copy and make a new preview.',
  insufficient_space: 'The destination lacks the required space and reserve. Make room, abandon this copy and make a new preview.',
  destination_inside_source: 'The destination parent is inside a selected source folder.',
  destination_cloud_synced: 'The destination is cloud synced; this operation requires a local destination.',
  destination_unsupported_volume: 'The destination is removable, networked, read-only, or not on a supported NTFS or ReFS volume.',
  destination_protected: 'The destination is protected or belongs to Loomward’s state.',
  destination_changed: 'The destination folder was moved, replaced or removed after approval. Nothing was written. Choose the destination again and make a new preview.',
  destination_acl_not_inherited: 'The staged destination had protected or explicit permissions instead of inherited permissions. Copying stopped before publication; staging was kept when this refusal occurred. A new copy needs a destination with inherited permissions and a new preview.',
  case_collision: 'Two source names collide under the destination’s case rules.',
  name_unrepresentable: 'A source name cannot be represented safely at the destination.',
  path_too_long: 'A final destination path exceeds the supported path length.',
  publish_in_use: 'Another program is holding the staged copy open. Close it, abandon this copy and make a new preview.',
  verification_mismatch: 'Bytes or metadata failed verification. The copy is not verified.',
  grant_revoked: 'Permission was revoked or emergency stop was requested. A new grant needs a new preview.',
  elevated: 'Copying is refused while Loomward is running with elevated privileges.',
  approval_expired: 'Approval expired. Make a new preview and confirm it again.',
  digest_mismatch: 'The manifest no longer matches the approved digest. Make a new preview.',
  manifest_limit: 'The selection exceeds the limit of 200,000 entries. Select fewer items.',
  record_mismatch: 'What was read from this file is not what the record of the archive says. The new folder did not get its name. Keep the archive as it is and compare it with its record.',
};
export const refusalReason = (code: CopyRefusalCode): string => REASONS[code] ?? 'The engine refused this operation. No verified result is available.';
const EDITABLE = new Set(['draft', 'approved', 'committed', 'cancelled', 'refused', 'expired']);
/** States that prove nothing was started. */
const NOT_STARTED = new Set(['draft', 'approved', 'refused', 'expired']);
/** Every folder and file is looked at again, and approval may wait for the owner's Windows question. */
const COPY_WAIT = { deadlineMs: 60_000 };

/** UI consent only: native identities, authority and every effect remain the engine's responsibility. */
export class CopyFlow {
  items = $state<CopyItem[]>([]);
  parent = $state<CopyItem | null>(null);
  preview = $state<CopyPreview | null>(null);
  approval = $state<CopyApproval | null>(null);
  status = $state<CopyStatus | null>(null);
  busy = $state(false);
  /** The status read under way: a second refresh joins it and Cancel waits for it, so no press is swallowed. */
  reading = $state.raw<Promise<void> | null>(null);
  problem = $state('');
  notice = $state('');
  gated = $state(false);
  error = $state<unknown>(null);
  uncertain = $state(false);
  private missing = $state(false);
  /** A start was requested for this preview: only then can its outcome be unknown. */
  private asked = false;
  /** The engine answered an abandon and keeps the published folder: this page is free again. */
  private kept = $state(false);
  private engineRestarts = 0;
  private generation = 0;
  private action = '';
  private epoch: number | null = null;

  get locked(): boolean { return this.uncertain || (!!this.status && !EDITABLE.has(this.status.state) && !this.kept); }
  get canApprove(): boolean {
    if (this.busy || this.uncertain || this.gated || this.approval || !this.preview || this.preview.refusal_count !== 0 || this.preview.refusals.length) return false;
    // A stopped copy never continues (#526): abandon it and make a new preview.
    if (this.status && !['draft', 'approved'].includes(this.status.state)) return false;
    return this.preview.state === 'draft';
  }
  get canStart(): boolean {
    return !this.busy && !!this.approval && !!this.preview && this.approval.digest === this.preview.digest
      && this.approval.operation_id === this.preview.operation_id && Date.parse(this.approval.expires_at) > Date.now();
  }
  get canCancel(): boolean { return !this.uncertain && !!this.status && ['approved', 'preparing', 'copying', 'staged', 'blocked'].includes(this.status.state); }
  get canAbandon(): boolean {
    return !this.busy && !!this.preview && !this.kept && (this.missing || (!this.uncertain && (!this.status || ['draft', 'approved', 'refused', 'expired', 'blocked', 'needs_attention', 'cancelling'].includes(this.status.state))));
  }

  private invalidate(): void {
    if (this.preview || this.approval || this.busy) this.notice = 'Approval invalidated: the selection or destination changed. Build a new preview.';
    this.generation++; this.preview = null; this.approval = null; this.status = null;
    this.problem = ''; this.error = null; this.gated = false;
    this.missing = false; this.asked = false; this.kept = false;
  }
  select(items: CopyItem[]): boolean {
    if (this.locked || (this.busy && this.action !== 'preview')) return false;
    this.invalidate();
    this.items = [...new Map(items.map(item => [item.node_id, item])).values()];
    return true;
  }
  destination(parent: CopyItem): boolean {
    if (this.locked || (this.busy && this.action !== 'preview')) return false;
    this.invalidate(); this.parent = parent; return true;
  }
  invalidateObservations(): void {
    // The new folder is itself a change in a watched folder. What an ended copy came to stays on screen until the next one.
    if (this.asked && this.status && ['committed', 'cancelled', 'needs_attention'].includes(this.status.state)) return;
    this.generation++;
    this.approval = null;
    if (this.locked) this.notice = 'Observations changed. Refresh status; nothing resumes automatically.';
    else { this.invalidate(); this.notice = 'Observations changed. Approval invalidated; build a new preview.'; }
  }
  observe(epoch: number): void {
    if (this.epoch !== null && this.epoch !== epoch) this.invalidateObservations();
    this.epoch = epoch;
  }
  /** `stale` tells whether the observation this call answers has changed; such a failure is dropped with its text. */
  private async run(action: string, task: () => Promise<void>, stale: () => boolean = () => false): Promise<void> {
    if (this.busy) return;
    this.busy = true; this.action = action; this.problem = ''; this.error = null; this.gated = false;
    try { await task(); }
    catch (error) {
      if (stale()) return;
      this.error = error;
      this.problem = error instanceof Error ? error.message : 'Unexpected copy response.';
      if (error instanceof LoomwardError) {
        this.problem = `${error.code}: ${this.problem}${error.detail?.reason ? ` (${String(error.detail.reason)})` : ''}`;
        this.gated = error.code === 'capability_unavailable' || error.detail?.reason === 'copy_effect_gated';
        if (this.gated) this.uncertain = false;
      }
    } finally { this.busy = false; this.action = ''; }
  }
  async review(client: Client): Promise<void> {
    if (this.locked || !this.items.length || !this.parent) return;
    await this.run('preview', async () => {
      this.approval = null; this.preview = null; this.status = null; this.asked = false; this.kept = false;
      const generation = ++this.generation;
      const engineRestarts = session.engineRestarts;
      const { result } = await client.call('copy.preview', { sources: this.items.map(i => i.node_id), destination_node_id: this.parent!.node_id }, COPY_WAIT);
      if (generation === this.generation) { this.preview = result; this.engineRestarts = engineRestarts; this.notice = 'Preview ready. Review every refusal before approving.'; }
    });
  }
  async approve(client: Client): Promise<void> {
    if (!this.canApprove) return;
    await this.run('approve', async () => {
      this.approval = null;
      const p = this.preview!;
      const generation = this.generation;
      const { result } = await client.call('copy.approve', { operation_id: p.operation_id, digest: p.digest }, COPY_WAIT).catch(error => {
        // Approving never copies, so a late answer has a known outcome for the owner's files.
        if (error instanceof LoomwardError && error.code === 'deadline_exceeded') throw new Error('No answer came within a minute. Nothing was copied. Build a new preview to try again.');
        throw error;
      });
      if (generation !== this.generation) return;
      if (result.operation_id !== p.operation_id || result.digest !== p.digest || !(Date.parse(result.expires_at) > Date.now())) throw new Error('Approval does not match this preview or has expired. Preview and approve again.');
      this.approval = result; this.notice = 'Approved for this digest only. Start copying when ready; approval is single use.';
    });
  }
  private accept(status: CopyStatus): void {
    if (status.operation_id !== this.preview?.operation_id || status.digest !== this.preview.digest) throw new Error('Status does not match this operation and preview. Outcome unknown; refresh status.');
    this.status = status; this.uncertain = false; this.approval = null; this.missing = false;
    this.notice = `Engine reports ${status.state.replaceAll('_', ' ')}. Nothing resumes automatically.`;
  }
  async start(client: Client): Promise<void> {
    if (!this.canStart) return;
    const generation = this.generation;
    await this.run('start', async () => {
      const p = this.preview!;
      this.approval = null; this.uncertain = true; this.asked = true;
      try {
        const { result } = await client.call('copy.start', { operation_id: p.operation_id, digest: p.digest }, COPY_WAIT);
        if (generation === this.generation) this.accept(result);
      } catch (error) {
        // The engine answered with a refusal: ask it whether anything started instead of leaving the outcome unknown.
        if (error instanceof LoomwardError && error.code !== 'capability_unavailable' && generation === this.generation) {
          try {
            const { result } = await client.call('copy.status', { operation_id: p.operation_id });
            if (generation === this.generation) {
              this.accept(result);
              const late = error.code === 'deadline_exceeded';
              if (!NOT_STARTED.has(result.state)) { if (late) return; }
              else if (late) { this.uncertain = true; this.notice = 'The engine did not answer in time, so whether the copy starts is not known yet. Refresh status before anything else.'; }
              else this.notice = 'The copy did not start and nothing was written. Build a new preview.';
            }
          } catch { /* Still unknown: the start's own refusal is shown. */ }
        }
        throw error;
      }
    }, () => generation !== this.generation);
  }
  refresh(client: Client): Promise<void> {
    this.reading ??= this.readStatus(client).finally(() => { this.reading = null; });
    return this.reading;
  }
  private async readStatus(client: Client): Promise<void> {
    if (!this.preview) return;
    const generation = this.generation;
    const restarted = this.engineRestarts !== session.engineRestarts;
    await this.run('status', async () => {
      const { result } = await client.call('copy.status', { operation_id: this.preview!.operation_id });
      if (generation === this.generation) this.accept(result);
    }, () => generation !== this.generation);
    if (generation === this.generation && restarted && this.uncertain && this.error instanceof LoomwardError && this.error.code === 'not_found') {
      this.missing = true; this.status = null; this.approval = null;
      this.notice = 'The restarted engine has no record of this operation. Its outcome is not verified. Abandon operation to reset this selection locally; no files will be changed.';
    }
  }
  async cancel(client: Client): Promise<void> {
    if (this.reading) await this.reading;
    if (this.canCancel) await this.stop(client, 'copy.cancel');
  }
  async abandon(client: Client): Promise<void> {
    if (!this.canAbandon) return;
    if (this.missing) {
      this.uncertain = false; this.invalidate(); this.items = []; this.parent = null;
      this.notice = 'Selection reset locally. The missing operation was not verified; no files were changed by this reset. Select again and build a new preview.';
      return;
    }
    const generation = this.generation;
    await this.stop(client, 'copy.abandon');
    if (generation !== this.generation) return;
    if (!this.asked && this.error instanceof LoomwardError && this.error.code === 'not_found') {
      this.invalidate(); this.notice = 'This copy was never started; nothing was written. Build a new preview.';
    } else if (!this.error && this.status?.state === 'needs_attention') {
      this.kept = true;
      this.notice = 'Loomward leaves what it wrote in place and has not confirmed it. Look inside in Explorer, with hidden items shown: delete it only if it holds nothing but copies. You can prepare another copy here.';
    }
  }
  private async stop(client: Client, command: 'copy.cancel' | 'copy.abandon'): Promise<void> {
    if (this.busy) return;
    const generation = this.generation;
    await this.run('stop', async () => {
      this.approval = null; this.uncertain = this.asked;
      const { result } = await client.call(command, { operation_id: this.preview!.operation_id }, COPY_WAIT);
      if (generation === this.generation) this.accept(result);
    }, () => generation !== this.generation);
    // A refused stop does not confirm the last status, so it is cleared rather than shown as current (as a refused start is).
    if (this.gated) {
      this.status = null;
      this.notice = 'The engine refused this stop. The last status it reported is no longer shown; refresh status to see the current state.';
    }
  }
}

// Kept for view navigation only; reload never silently resumes an operation.
export const copy = new CopyFlow();

const KEPT: Record<CopyKeptReason, string> = {
  not_ours: 'Loomward has no record of making it',
  changed: 'it is not the same as your original, or it was changed after the copy stopped',
  original: 'your original is gone or changed, so this may be the only copy',
  unreadable: 'it cannot be read now, for example because a program has it open',
};
export const keptReason = (why: CopyKeptReason): string => KEPT[why] ?? 'it could not be checked';
const BLOCKED: Record<CopyLeftoverBlock, string> = {
  not_stopped: 'This copy was interrupted and has not been ended. End it first; that removes nothing.',
  gone: 'The temporary folder is no longer there. There is nothing to remove.',
  access_ended: 'Loomward no longer has access to the originals or the destination, so it did not look inside. The folder stays.',
  unreachable: 'The folder cannot be opened, or something else has its name now. Loomward leaves it alone.',
};
export const blockedReason = (why: CopyLeftoverBlock): string => BLOCKED[why] ?? 'Loomward cannot look inside. The folder stays.';
/** One sentence for a person: how far the copy came and why it ended there. */
export function whatHappened(status: CopyStatus): string {
  const cause = status.disposition?.stop_cause ?? status.refusal?.code;
  const why = !cause || cause === 'cancelled' ? '' : cause === 'emergency_stop' ? ' It was stopped by an emergency stop.' : ` It stopped for this reason: ${refusalReason(cause)}`;
  return `The copy ended before it was finished. ${status.items_verified} of ${status.items_total} items had been checked.${why}`;
}

/** The folder a stopped copy left (docs/47 section 4): look, say what is there, and only then ask Windows. */
export class LeftoverFlow {
  seen = $state<CopyLeftover | null>(null);
  status = $state<CopyStatus | null>(null);
  busy = $state(false);
  notice = $state('');
  problem = $state('');
  error = $state<unknown>(null);

  private async run(task: () => Promise<void>, late: string): Promise<void> {
    if (this.busy) return;
    this.busy = true; this.problem = ''; this.notice = ''; this.error = null;
    try { await task(); }
    catch (error) {
      // One report allows one question: whatever went wrong, the next step is a new look.
      this.seen = null; this.error = error;
      const reason = error instanceof LoomwardError ? error.detail?.reason : null;
      if (reason === 'copy_no_leftover') { this.status = null; this.notice = 'No stopped copy has left a folder that Loomward can find.'; }
      else if (reason === 'copy_not_confirmed') this.notice = 'You chose Cancel. Nothing was removed.';
      else if (error instanceof LoomwardError && error.code === 'deadline_exceeded') this.problem = late;
      else this.problem = error instanceof Error ? error.message : 'Unexpected answer. Look again.';
    } finally { this.busy = false; }
  }
  private async read(client: Client, operation_id: string | null): Promise<void> {
    this.seen = null; this.status = null;
    const { result } = await client.call('copy.leftover', { operation_id }, COPY_WAIT);
    this.status = (await client.call('copy.status', { operation_id: result.operation_id })).result;
    this.seen = result;
  }
  /** `null` looks for the newest stopped copy whose folder still stands. */
  look(client: Client, operation_id: string | null = null): Promise<void> {
    return this.run(() => this.read(client, operation_id), 'Looking took longer than a minute, so there is no answer. Nothing was removed.');
  }
  end(client: Client): Promise<void> {
    const id = this.seen?.blocked === 'not_stopped' ? this.seen.operation_id : null;
    if (!id) return Promise.resolve();
    return this.run(async () => {
      await client.call('copy.abandon', { operation_id: id }, COPY_WAIT);
      await this.read(client, id);
    }, 'No answer came within a minute. Nothing was removed. Look again.');
  }
  tidy(client: Client): Promise<void> {
    const seen = this.seen;
    if (!seen?.may_go) return Promise.resolve();
    return this.run(async () => {
      const { result } = await client.call('copy.tidy', { operation_id: seen.operation_id, digest: seen.digest }, COPY_WAIT);
      this.seen = null;
      this.notice = result.outcome === 'removed' ? 'The temporary folder was removed. Your originals were not touched.'
        : result.outcome === 'nothing' ? 'Something changed since you looked. Nothing was removed. Look again to see what.'
          : 'Something changed while the folder was being removed, so Loomward stopped. What it had not removed yet is still there. Look again to see what.';
    }, 'No answer came within a minute. If you said yes just before, the removal may still be going on. Look again to see what is there.');
  }
}
export const leftover = new LeftoverFlow();

/** Older counts cannot establish an evidence label. */
export function receiptText(status: CopyStatus): string {
  return status.receipt?.explanation ?? 'Unverified: this service supplied no evidence-qualified receipt.';
}
