import type { CopyOperationId, CopyRefusal, CopyRefusalCode, CopyStatus, Digest, RestoreAnswer, RestoreCheck, RestoreCheckId, RestorePreview, RestoreRecordId, RestoreRecordProblem, RestoreWhat } from '../contracts.gen';
import { Client, LoomwardError } from '../transport/client';
import { refusalReason, type CopyItem } from './copy.svelte';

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
  no_record: 'The folder you chose holds no record of this archive, and neither does the place beside the archive. Without a record Loomward cannot tell whether the files are still what they were.',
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
  not_there: { title: 'Nothing came back', text: 'The restore stopped, and there is no new folder. Loomward changed nothing in the archive.', tone: 'bad' },
  unknown: { title: 'Not known', text: 'Loomward could not see whether the new folder is there. Look at the place yourself, and do not rely on it.', tone: 'bad' },
};

/** Refusals of the shared writer whose words for a copy do not fit a restore. */
const REFUSED: Partial<Record<CopyRefusalCode, string>> = {
  source_changed: 'The archive changed after it was checked. Check it again.',
  staging_name_taken: 'Something that Loomward did not make has a name that this restore needs. It was left alone: keep it. Ask again, and Loomward uses another name.',
  staging_in_use: 'Another program had one of the new files open. Close it and ask again.',
  changed_after_verification: 'Something in the new folder changed after it was checked. The folder is kept, but do not rely on it.',
  source_in_use: 'Another program is writing to the archive. Close it and check the archive again.',
  access_denied: 'The archive could not be read, or the new place could not be written to. Check who may use them, then ask again.',
  insufficient_space: 'There is not enough room in the new place. Loomward always leaves at least 1 GiB free there, or a hundredth of a large drive. Make room there or choose another place, then ask again.',
  destination_inside_source: 'That place is inside the archive.',
  destination_changed: 'The new place was moved, replaced or removed after your yes. Choose it again.',
  destination_cloud_synced: 'That place is synced to the cloud. Choose a folder that stays on this PC.',
  destination_unsupported_volume: 'That place is on a removable or network drive, on one that is read-only, or on one that is not NTFS or ReFS.',
  destination_protected: 'That place is protected, or it belongs to Loomward.',
  destination_acl_not_inherited: 'The new place gives files permissions of their own. Choose a folder that passes its permissions on.',
  case_collision: 'Two names differ only in upper and lower case, and cannot stand side by side there.',
  name_unrepresentable: 'A name in the archive cannot be made there.',
  path_too_long: 'A name would be too long there. Choose a place with a shorter path.',
  publish_in_use: 'Another program held the new folder open. Close it and ask again.',
  verification_mismatch: 'What was written did not equal what was read, so it is not used.',
  grant_revoked: 'Loomward no longer has access to one of the folders, or an emergency stop was asked for.',
  elevated: 'Loomward runs as administrator. Restoring is refused then.',
  approval_expired: 'Too much time passed after your yes. Ask again.',
  digest_mismatch: 'Something changed after the question. Ask again.',
  manifest_limit: 'It holds more than 200,000 entries, more than one restore can bring back.',
};
export const whyRefused = (code: CopyRefusalCode): string => REFUSED[code] ?? refusalReason(code);
/** Each reason once, with how many entries it is about. */
export function refusalLines(refusals: CopyRefusal[], total: number): { text: string; count: number }[] {
  const by = new Map<CopyRefusalCode, number>();
  for (const { code } of refusals) by.set(code, (by.get(code) ?? 0) + 1);
  const lines = [...by].map(([code, count]) => ({ text: whyRefused(code), count }));
  return total > refusals.length ? [...lines, { text: 'And more that are not listed here.', count: total - refusals.length }] : lines;
}

const PROBLEMS: Record<string, string> = {
  destination_around_the_archive: 'The archive is somewhere inside that folder. Choose a folder that does not hold it.',
  not_the_checked_archive: 'The archive is not the folder that was checked any more. Check it again.',
  record_does_not_fit: 'The archive changed after it was checked. Check it again.',
  source_changed: 'The archive changed after it was checked. Check it again.',
  restore_archive_is_a_root: 'Loomward cannot restore a whole folder that you gave it access to. Choose a folder inside it.',
  restore_check_running: 'The last reading is still coming to its end. Try again in a moment.',
  restore_not_possible: 'The last check does not allow this. Check the archive again.',
  copy_paths_changed: 'A folder was renamed or moved after the question. Nothing was written.',
  digest_mismatch: 'Something changed after the question. Nothing was written. Ask again.',
  preview_expired: 'The question was open for too long. Nothing was written. Ask again.',
  approval_expired: 'Too much time passed after your yes. Nothing was written. Ask again.',
  copy_start_too_late: 'Loomward was busy for too long after your yes, so it did not start. Nothing was written. Ask again.',
  copy_already_started: 'This restore has already begun.',
  copy_fence_pending: 'Loomward is still stopping something else. Try again in a moment.',
  grant_revoked: 'Loomward no longer has access to one of the folders.',
  grant_not_active: 'Loomward no longer has access to one of the folders.',
  pending_in_flight_step: 'It is still finishing the step it was on. It stops after that.',
};
/** After these the last check says nothing about the archive as it is now. */
const OUTDATED = new Set(['not_the_checked_archive', 'record_does_not_fit', 'source_changed', 'grant_revoked', 'restore_not_possible']);

/** Finding the record and looking at a large folder again can take a while; no file's content is read in either. */
const WAIT = { deadlineMs: 60_000 };
/** A start that got no answer may still wait for its turn this long. */
const START_MS = 70_000;
const RUNNING = new Set(['preparing', 'copying', 'staged', 'publishing', 'cancelling']);
const NOT_STARTED = new Set(['draft', 'approved', 'expired']);
/** The receipt comes once nothing runs any more, a little after the last step. So many looks wait for it. */
const LOOKS_FOR_RECEIPT = 20;
export type Place = 'archive' | 'records' | 'destination';
/** A folder out of the catalogue, with the names of the folders it is in. */
export type Picked = CopyItem & { inside?: string[] };
/** What a restore that began is followed by. */
export interface Begun {
  operation_id: CopyOperationId; digest: Digest; archive_name: string;
  /** Where the new folder goes. Of an earlier restore only the last folder's name is known. */
  place: { name: string; inside?: string[] };
  /** The owner named the record. `null`: it began before this page was loaded, and that is not written down. */
  record_named: boolean | null;
}

const reasonOf = (error: unknown): string => error instanceof LoomwardError ? String(error.detail?.reason ?? '') : '';
const isGone = (error: unknown): boolean => error instanceof LoomwardError && error.code === 'not_found';
function words(error: unknown): string {
  const known = PROBLEMS[reasonOf(error)] ?? (error instanceof Error ? PROBLEMS[error.message] : undefined);
  if (known) return known;
  if (error instanceof LoomwardError && error.code === 'deadline_exceeded') return 'Loomward did not answer in time. Try again.';
  return error instanceof Error ? error.message : 'Unexpected answer.';
}

/** The page's own state. What may be restored, and every effect, is the engine's to say. */
export class RestoreFlow {
  archive = $state<Picked | null>(null);
  records = $state<Picked | null>(null);
  destination = $state<Picked | null>(null);
  check = $state<RestoreCheck | null>(null);
  /** The question that is open, or the preview that cannot be asked about because it is refused. */
  preview = $state<RestorePreview | null>(null);
  /** What the owner said yes to, here or before the page was loaded. */
  begun = $state<Begun | null>(null);
  status = $state<CopyStatus | null>(null);
  /** An action of the owner is under way. A look at how it stands is not one: it takes no press away. */
  busy = $state(false);
  problem = $state('');
  notice = $state('');
  error = $state<unknown>(null);
  /** The yes is on its way, and nothing is wrong. */
  starting = $state(false);
  /** The yes was sent and no answer came back: only a look at the status can tell. */
  uncertain = $state(false);
  /** The engine knows nothing of what was begun. */
  lost = $state(false);
  /** A look at how it stands failed. The page stops looking by itself until the owner asks. */
  blind = $state(false);
  /** Whether an earlier restore is still open is being looked up. */
  recalling = $state(false);
  private recalled = false;
  private waited = $state(0);
  private ended = $state(false);
  private startedAt = 0;
  private looking: Promise<void> | null = null;
  private round = 0;

  get reading(): boolean { return this.check?.state === 'reading'; }
  get asking(): boolean { return !!this.preview && this.preview.preview.state === 'draft'; }
  /** It ended, and its receipt is on the way. */
  get settling(): boolean { return !!this.status && !RUNNING.has(this.status.state) && !this.status.restored && this.status.state !== 'refused' && this.waited < LOOKS_FOR_RECEIPT; }
  get running(): boolean { return !!this.begun && !this.lost && (this.starting || this.uncertain || (!!this.status && RUNNING.has(this.status.state) && !this.status.restored) || this.settling); }
  get stopping(): boolean { return this.status?.state === 'cancelling'; }
  /** Nothing else can be chosen while one is read or written. */
  get locked(): boolean { return this.reading || this.running || this.recalling; }
  get canCheck(): boolean { return !this.busy && !this.locked && !!this.archive && !!this.records; }
  get canCancel(): boolean { return this.running && !this.starting && !this.uncertain && ['preparing', 'copying', 'staged'].includes(this.status?.state ?? ''); }
  /** It stopped by itself and the engine still counts it as open. */
  get canEnd(): boolean { return !!this.begun && !this.starting && !this.uncertain && !this.lost && !this.ended && ['blocked', 'needs_attention', 'cancelling'].includes(this.status?.state ?? ''); }

  private forget(): void {
    this.round++; this.preview = null; this.begun = null; this.status = null;
    this.starting = false; this.uncertain = false; this.lost = false; this.ended = false; this.waited = 0;
    this.clear();
  }
  private clear(): void { this.problem = ''; this.notice = ''; this.error = null; this.blind = false; }
  choose(place: Place, item: Picked): boolean {
    if (this.locked || this.busy) return false;
    this.forget();
    this[place] = item;
    if (place !== 'destination') this.check = null;
    return true;
  }
  /** Once for each page load: a restore that began before it, and may still run, is shown again. Only reads. */
  async recall(client: Client): Promise<void> {
    if (this.recalled || this.recalling || this.locked || this.begun || this.busy) return;
    // Nothing can be chosen meanwhile, so the answer pushes nothing aside, also when the owner looks at another view.
    this.recalling = true;
    try {
      const { last } = (await client.call('restore.last', {})).result;
      this.recalled = true;
      if (!last) return;
      this.begun = { operation_id: last.operation_id, digest: last.digest, archive_name: last.archive_name, place: { name: last.destination_name }, record_named: null };
      this.startedAt = Date.now(); this.uncertain = true; // Its yes may still wait for its turn.
      await this.lookAtRestore(client);
      if (this.blind) this.uncertain = false; // Nobody could look: that must not keep the owner from another one.
    } catch (error) { // Asked again when the page is opened again.
      this.error = error; this.problem = `Whether an earlier restore is still open could not be read. ${words(error)}`;
    } finally { this.recalling = false; }
  }
  /** One action at a time. A look that is under way is waited for, so that no press is lost. */
  private async run(task: () => Promise<void>): Promise<boolean> {
    if (this.busy) return false;
    this.busy = true;
    try {
      await this.looking;
      this.problem = ''; this.error = null; this.blind = false;
      await task();
      return true;
    } catch (error) { this.error = error; this.problem = words(error); return false; }
    finally { this.busy = false; }
  }
  private outdated(why: string): void { this.check = null; this.preview = null; this.problem = ''; this.notice = why; }

  /** Starts reading. `record` names the one record to go by, from the list that the last check gave. */
  async look(client: Client, record: RestoreRecordId | null = null): Promise<void> {
    if (!this.canCheck) return;
    this.forget();
    const before = this.check;
    const sent = await this.run(async () => {
      const { result } = await client.call('restore.check', { archive_node_id: this.archive!.node_id, record_folder_node_id: this.records!.node_id, record_id: record }, WAIT);
      this.check = result;
    });
    if (sent) return;
    // Whatever it said before, nobody checked it again. A list of records to choose from stays.
    this.check = before?.state === 'record_needed' ? before : null;
    const other = this.error instanceof LoomwardError ? this.error.detail?.check_id : null;
    if (reasonOf(this.error) === 'restore_check_running' && typeof other === 'string') await this.follow(client, other as RestoreCheckId);
  }
  /** A reading that this page did not begin, for example from before it was loaded again. */
  private async follow(client: Client, id: RestoreCheckId): Promise<void> {
    const said = this.problem;
    await this.run(async () => {
      const { result } = await client.call('restore.report', { check_id: id });
      if (result.state !== 'reading') { this.problem = said; return; }
      this.check = result; this.archive = null; this.records = null;
      this.notice = 'Loomward is already reading an archive. Wait for it, or stop it to check the one you chose.';
    });
  }
  /** One look at how it stands. Never starts or repeats anything, and never overlaps an action. */
  poll(client: Client, asked = false): Promise<void> {
    if (this.busy || this.looking || this.recalling || !(this.locked || (asked && this.begun))) return this.looking ?? Promise.resolve();
    const task = this.reading ? this.lookAtCheck(client) : this.lookAtRestore(client);
    this.looking = task.finally(() => { this.looking = null; });
    return this.looking;
  }
  private async lookAtCheck(client: Client): Promise<void> {
    const round = this.round;
    try {
      const { result } = await client.call('restore.report', { check_id: this.check!.check_id });
      if (round !== this.round) return;
      this.check = result; this.seen();
      if (!this.reading) { this.notice = ''; this.problem = ''; }
    } catch (error) {
      if (round !== this.round) return;
      // It only read, so nothing is left behind.
      if (isGone(error)) this.outdated('Loomward no longer knows this reading. Check the archive again.');
      else this.unseen(error);
    }
  }
  private async lookAtRestore(client: Client): Promise<void> {
    const round = this.round;
    try {
      const { result } = await client.call('copy.status', { operation_id: this.begun!.operation_id });
      if (round !== this.round) return;
      this.accept(result); this.seen();
      if (!this.running) this.problem = ''; // What was said of a press on the way no longer holds.
    } catch (error) {
      if (round !== this.round) return;
      // It was cancelled before the engine wrote it down: then there was no effect either.
      if (isGone(error) && this.status?.state === 'cancelled' && !this.status.restored) { this.forget(); this.notice = 'It was cancelled before it began. Nothing was written.'; }
      else if (isGone(error)) { this.lost = true; this.starting = false; this.uncertain = false; this.seen(); }
      else this.unseen(error);
    }
  }
  private seen(): void { if (this.blind) this.problem = ''; this.blind = false; this.error = null; }
  private unseen(error: unknown): void { this.blind = true; this.error = error; this.problem = words(error); }
  /** The owner asks for a look after the page stopped looking by itself. */
  async again(client: Client): Promise<void> {
    if (this.busy) return;
    this.waited = Math.min(this.waited, LOOKS_FOR_RECEIPT - 1);
    this.lost = false;
    await this.poll(client, true);
  }
  async stop(client: Client): Promise<void> {
    if (!this.reading) return;
    await this.run(async () => { if (this.reading) this.check = (await client.call('restore.stop', { check_id: this.check!.check_id })).result; });
    if (isGone(this.error)) this.outdated('Loomward no longer knows this reading. Check the archive again.');
  }

  /** Builds the question. Asking changes nothing. */
  async ask(client: Client, what: RestoreWhat): Promise<void> {
    if (this.busy || this.locked || !this.check || !this.destination) return;
    this.forget();
    const round = this.round;
    await this.run(async () => {
      const { result } = await client.call('restore.preview', { check_id: this.check!.check_id, destination_node_id: this.destination!.node_id, what }, WAIT);
      if (round === this.round) this.preview = result;
    });
    if (round !== this.round) return;
    if (isGone(this.error)) await this.whatIsGone(client);
    else if (OUTDATED.has(reasonOf(this.error))) this.outdated(this.problem);
  }
  /** Either the check or a folder: only the check can be asked about, and a long reading is not thrown away for a folder. */
  private async whatIsGone(client: Client): Promise<void> {
    await this.run(async () => { await client.call('restore.report', { check_id: this.check!.check_id }); });
    if (isGone(this.error)) this.outdated('Loomward no longer knows this check. Check the archive again.');
    else if (!this.error) { this.destination = null; this.notice = 'Loomward no longer knows that place. Choose it again. If it says this again, check the archive again.'; }
  }
  /** Cancel, Escape and a closed question all come here. */
  no(): void {
    if (!this.asking || this.busy) return;
    this.preview = null;
    this.notice = 'You chose Cancel. Nothing was written.';
  }
  /** The page was left: a question that is open, or on its way, does not come up later by itself. */
  leave(): void { if (this.begun) return; this.round++; if (this.asking) this.preview = null; }
  /** The owner's yes to exactly what the question showed: it is used once. */
  async yes(client: Client): Promise<void> {
    if (!this.asking || this.busy) return;
    const asked = this.preview!;
    const consent = { operation_id: asked.preview.operation_id, digest: asked.preview.digest };
    const round = this.round;
    await this.run(async () => {
      this.preview = null; this.notice = ''; this.starting = true;
      this.recalled = true; // From here on the last one is this one.
      this.begun = { ...consent, archive_name: asked.archive_name, place: this.destination!, record_named: asked.record_named };
      try {
        try { await client.call('copy.approve', consent, WAIT); }
        catch (error) {
          this.begun = null; // An approval alone writes nothing.
          if (error instanceof LoomwardError && error.code !== 'deadline_exceeded') throw error;
          throw new Error('No answer came to your yes, so it was not used. Nothing was written. Ask again.');
        }
        this.startedAt = Date.now();
        try { this.accept((await client.call('copy.start', consent, WAIT)).result); }
        catch (error) {
          // A refusal says that nothing started; anything else says nothing.
          if (error instanceof LoomwardError && !['deadline_exceeded', 'internal_error'].includes(error.code)) { this.begun = null; throw error; }
          this.uncertain = true; this.error = error;
        }
      } finally { this.starting = false; }
    });
    // Nothing began, and what the page shows of the archive is no longer so.
    if (round === this.round && !this.begun && OUTDATED.has(reasonOf(this.error))) this.outdated(this.problem);
  }
  private accept(status: CopyStatus): void {
    if (status.operation_id !== this.begun?.operation_id || status.digest !== this.begun.digest) throw new Error('This answer is about something else. Look again.');
    if (NOT_STARTED.has(status.state)) {
      // The yes may still wait for its turn.
      if (this.uncertain && Date.now() - this.startedAt < START_MS) return;
      this.forget(); this.notice = 'The restore did not start. Nothing was written.'; return;
    }
    const final = !RUNNING.has(status.state) && !status.restored;
    this.waited = final ? this.waited + 1 : 0;
    this.status = status; this.uncertain = false;
  }
  async cancel(client: Client): Promise<void> {
    if (!this.canCancel) return;
    await this.run(async () => { if (this.canCancel) this.accept((await client.call('copy.cancel', { operation_id: this.begun!.operation_id }, WAIT)).result); });
  }
  /** Closes a restore that stopped. Nothing is removed. */
  async end(client: Client): Promise<void> {
    if (!this.canEnd) return;
    await this.run(async () => {
      if (!this.canEnd) return;
      const { result } = await client.call('copy.abandon', { operation_id: this.begun!.operation_id }, WAIT);
      this.waited = 0; this.accept(result); this.ended = true;
    });
  }
}

/** Kept while the owner looks at other views. A reload never repeats or continues anything. */
export const restore = new RestoreFlow();
