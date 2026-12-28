import type { CopyStatus, RestoreAnswer, RestoreCheck, RestorePreview, RestoreRecordId, RestoreRecordProblem, RestoreWhat } from '../contracts.gen';
import { Client, LoomwardError } from '../transport/client';
import type { CopyItem } from './copy.svelte';

const OUT: Record<string, string> = {
  missing: 'It is no longer in the archive.',
  changed: 'Its content is not what the record says: it was damaged or changed.',
  not_the_same_kind: 'A folder stands where a file was recorded, or a file where a folder was.',
  link: 'A link stands in its place. Loomward does not follow it.',
  attributes_not_copied: 'It is compressed, encrypted, a system file or another kind that Loomward does not copy.',
  extended_attributes_not_copied: 'It carries extended attributes, which Loomward cannot copy yet.',
  folder_streams_not_copied: 'This folder carries hidden data streams, which Loomward does not copy.',
  too_many_streams: 'It carries more than 64 hidden data streams.',
  same_name_but_for_case: 'Another recorded name differs only in upper and lower case, so the two cannot stand side by side.',
  its_folder_stays_out: 'Nothing is wrong with it, but the folder it is in stays out.',
  not_read_again: 'It could not be read when it was its turn.',
};
/** Why one entry stays out, as a sentence. */
export const outReason = (why: string): string => OUT[why] ?? `It could not be read (${why.replaceAll('_', ' ')}).`;

const UNREAD: Record<string, string> = {
  archive_not_opened: 'The archive folder cannot be opened now, or a link leads to it.',
  archive_changed: 'Another folder took its place while Loomward was looking. Check it again.',
  time_budget: 'Reading it took longer than a day.',
  entry_budget: 'It holds more than 200,000 entries, more than one restore can bring back.',
  root_identity_changed: 'A folder you gave Loomward access to is not the same folder any more. Add it again.',
  identity_unverified: 'Windows does not say which folder this is, so Loomward cannot be sure of it.',
  record_names_unusable: 'The record holds names that Windows cannot create.',
};
export const unreadReason = (why: string | null): string => (why && UNREAD[why]) ?? `It could not be read to its end${why ? ` (${why.replaceAll('_', ' ')})` : ''}.`;

const NO_RECORD: Record<RestoreRecordProblem, string> = {
  no_record: 'That folder holds no record of this archive, and neither does the place beside the archive. Without a record Loomward cannot tell whether the files are still what they were.',
  disagree: 'There is more than one record of this archive, and they do not say the same. Loomward does not guess.',
  unusable: 'A record is damaged, so Loomward uses none until you say which one to go by.',
  folder_not_read: 'The folder with the record could not be listed. Choose it again, or another one.',
  weaker_copy_not_seen: 'Beside the archive there may be a second copy of the record, but Loomward could not look. It might say something else.',
};
export const recordProblem = (why: RestoreRecordProblem): string => NO_RECORD[why] ?? 'Loomward found no record it can go by.';

export const ANSWERS: Record<RestoreAnswer, { title: string; text: string; tone: 'ok' | 'warn' | 'bad' }> = {
  whole: { title: 'Everything is back', text: 'Every file in the record is in the new folder, and was read back from it and compared with the record.', tone: 'ok' },
  partly: { title: 'What was still good is back', text: 'Every file in the new folder was read back and equals the record. The files below stayed out.', tone: 'warn' },
  not_confirmed: { title: 'Not confirmed', text: 'The new folder is there, but its content was not confirmed. Do not rely on it. Loomward keeps it.', tone: 'bad' },
  not_there: { title: 'Nothing came back', text: 'The restore stopped, and there is no new folder. The archive is as it was.', tone: 'bad' },
  unknown: { title: 'Not known', text: 'Loomward could not see whether the new folder is there. Look at the place yourself, and do not rely on it.', tone: 'bad' },
};

const PROBLEMS: Record<string, string> = {
  destination_around_the_archive: 'The archive is somewhere inside that folder. Choose a folder that does not hold it.',
  not_the_checked_archive: 'The archive is not the folder that was checked any more. Check it again.',
  record_does_not_fit: 'The archive changed after it was checked. Check it again.',
  source_changed: 'The archive changed after it was checked. Check it again.',
  restore_archive_is_a_root: 'Loomward cannot restore a whole folder that you gave it access to. Choose a folder inside it.',
  restore_check_running: 'Loomward is already reading an archive. Stop that first.',
  restore_not_possible: 'The last check does not allow this. Check the archive again.',
  copy_paths_changed: 'A folder was renamed or moved after the question. Nothing was written.',
  digest_mismatch: 'Something changed after the question. Nothing was written. Ask again.',
};

/** Finding the record and looking at a large folder again can take a while; no file's content is read in either. */
const WAIT = { deadlineMs: 60_000 };
const RUNNING = new Set(['preparing', 'copying', 'staged', 'publishing', 'cancelling']);
export type Place = 'archive' | 'records' | 'destination';

/** The page's own state. What may be restored, and every effect, is the engine's to say. */
export class RestoreFlow {
  archive = $state<CopyItem | null>(null);
  records = $state<CopyItem | null>(null);
  destination = $state<CopyItem | null>(null);
  check = $state<RestoreCheck | null>(null);
  /** The question that is open, or the preview that cannot be asked about because it is refused. */
  preview = $state<RestorePreview | null>(null);
  /** What the owner said yes to. */
  begun = $state<RestorePreview | null>(null);
  status = $state<CopyStatus | null>(null);
  busy = $state(false);
  problem = $state('');
  notice = $state('');
  error = $state<unknown>(null);
  /** A yes was sent and no answer came back: only a look at the status can tell. */
  uncertain = $state(false);
  private round = 0;

  get reading(): boolean { return this.check?.state === 'reading'; }
  get asking(): boolean { return !!this.preview && this.preview.preview.state === 'draft'; }
  get running(): boolean { return !!this.begun && (this.uncertain || !this.status || (RUNNING.has(this.status.state) && !this.status.restored)); }
  /** Nothing else can be chosen while one is read or written. */
  get locked(): boolean { return this.reading || this.running; }
  get canCheck(): boolean { return !this.busy && !this.locked && !!this.archive && !!this.records; }
  get canCancel(): boolean { return this.running && !this.uncertain && ['preparing', 'copying', 'staged'].includes(this.status?.state ?? ''); }
  /** It stopped by itself and the engine still counts it as open. */
  get canEnd(): boolean { return !!this.begun && !this.running && ['blocked', 'needs_attention'].includes(this.status?.state ?? '') && !this.ended; }
  private ended = $state(false);

  private forget(): void {
    this.round++; this.preview = null; this.begun = null; this.status = null; this.ended = false;
    this.problem = ''; this.notice = ''; this.error = null;
  }
  choose(place: Place, item: CopyItem): boolean {
    if (this.locked || this.busy) return false;
    this.forget();
    this[place] = item;
    if (place !== 'destination') this.check = null;
    return true;
  }
  private async run(task: () => Promise<void>): Promise<boolean> {
    if (this.busy) return false;
    this.busy = true; this.problem = ''; this.error = null;
    try { await task(); return true; }
    catch (error) {
      this.error = error;
      const reason = error instanceof LoomwardError ? String(error.detail?.reason ?? '') : '';
      this.problem = PROBLEMS[reason] ?? (error instanceof Error ? error.message : 'Unexpected answer.');
      return false;
    } finally { this.busy = false; }
  }

  /** Starts reading. `record` names the one record to go by, from the list that the last check gave. */
  async look(client: Client, record: RestoreRecordId | null = null): Promise<void> {
    if (!this.canCheck) return;
    this.forget();
    await this.run(async () => {
      const { result } = await client.call('restore.check', { archive_node_id: this.archive!.node_id, record_folder_node_id: this.records!.node_id, record_id: record }, WAIT);
      this.check = result;
    });
  }
  /** One read of how it stands. Never starts or repeats anything. */
  async poll(client: Client): Promise<void> {
    if (this.busy) return;
    const round = this.round;
    if (this.reading) {
      await this.run(async () => {
        const { result } = await client.call('restore.report', { check_id: this.check!.check_id });
        if (round === this.round) this.check = result;
      });
      // A restarted engine knows nothing of the reading, which only read.
      if (this.error instanceof LoomwardError && this.error.code === 'not_found') { this.check = null; this.problem = ''; this.notice = 'Loomward restarted, so the reading ended. Check the archive again.'; }
    } else if (this.running) await this.refresh(client);
  }
  async stop(client: Client): Promise<void> {
    if (!this.reading) return;
    await this.run(async () => { this.check = (await client.call('restore.stop', { check_id: this.check!.check_id })).result; });
  }

  /** Builds the question. Asking changes nothing. */
  async ask(client: Client, what: RestoreWhat): Promise<void> {
    if (this.locked || !this.check || !this.destination) return;
    this.forget();
    await this.run(async () => {
      this.preview = (await client.call('restore.preview', { check_id: this.check!.check_id, destination_node_id: this.destination!.node_id, what }, WAIT)).result;
    });
  }
  /** Cancel, Escape and a closed question all come here. */
  no(): void {
    if (!this.asking || this.busy) return;
    this.preview = null;
    this.notice = 'You chose Cancel. Nothing was written.';
  }
  /** The owner's yes to exactly what the question showed: it is used once. */
  async yes(client: Client): Promise<void> {
    if (!this.asking || this.busy) return;
    const asked = this.preview!;
    const consent = { operation_id: asked.preview.operation_id, digest: asked.preview.digest };
    await this.run(async () => {
      this.preview = null; this.notice = '';
      await client.call('copy.approve', consent, WAIT);
      this.begun = asked; this.uncertain = true;
      try { this.accept((await client.call('copy.start', consent, WAIT)).result); }
      catch (error) {
        // A refusal says that nothing started; anything else says nothing.
        if (error instanceof LoomwardError && !['deadline_exceeded', 'internal_error'].includes(error.code)) { this.uncertain = false; this.begun = null; }
        throw error;
      }
    });
  }
  private accept(status: CopyStatus): void {
    if (status.operation_id !== this.begun?.preview.operation_id || status.digest !== this.begun.preview.digest) throw new Error('This answer is about something else. Look again.');
    // Never started: the yes was not used, and nothing was written.
    if (['draft', 'approved', 'expired', 'refused'].includes(status.state)) { this.begun = null; this.status = null; this.uncertain = false; this.notice = 'The restore did not start. Nothing was written.'; return; }
    this.status = status; this.uncertain = false;
  }
  async refresh(client: Client): Promise<void> {
    if (!this.begun) return;
    await this.run(async () => this.accept((await client.call('copy.status', { operation_id: this.begun!.preview.operation_id })).result));
  }
  async cancel(client: Client): Promise<void> {
    if (!this.canCancel) return;
    await this.run(async () => this.accept((await client.call('copy.cancel', { operation_id: this.begun!.preview.operation_id }, WAIT)).result));
  }
  /** Closes a restore that stopped. Nothing is removed. */
  async end(client: Client): Promise<void> {
    if (!this.canEnd) return;
    if (await this.run(async () => this.accept((await client.call('copy.abandon', { operation_id: this.begun!.preview.operation_id }, WAIT)).result))) this.ended = true;
  }
}

/** Kept while the owner looks at other views. A reload never repeats or continues anything. */
export const restore = new RestoreFlow();
