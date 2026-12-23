// The plain words for the three marks on a box, in one place: what it is (meaning), where it is
// (residency), what was not read (permission and coverage). The engine's own state names stay in the code.
import type { MeaningThread } from '../contracts.gen';

export const MARKS = { meaning: 'What it is', residency: 'Where it is', permission: 'What was not read' } as const;

export const MEANING: Record<MeaningThread['state'], string> = {
  labelled: 'Labelled',
  suggested: 'Loomward’s guess',
  mixed: 'Several kinds',
  none: 'No label',
  pending: 'Not looked at yet',
  no_model: 'No guess: guessing is not set up',
  abstained: 'No guess: looked, but not sure',
  not_eligible: 'No guess is made for this one',
  unknown: 'Not known',
};

/** The drive behind a tier number: 0 is the fastest. Every tier from 2 up is drawn alike. */
export const driveSpeed = (tier: number): string => ['fast drive', 'slower drive', 'slow drive'][Math.min(Math.max(tier, 0), 2)]!;

/** Whether Loomward read this, from the permission state of a node. */
export const READ: Record<string, string> = {
  granted: 'Read', partial: 'May be incomplete', excluded: 'Left out on purpose', denied: 'Loomward was not allowed to look inside', revoked: 'You no longer let Loomward read this', unknown: 'Not known',
};

const REASON: Record<string, string> = {
  sensitive_name: 'Its name suggests something private.', protected_context: 'It is in a protected place.',
  cloud_placeholder: 'It is only online, not on this computer.', reparse_not_followed: 'It is a link to another place, and links are not followed.', not_scanned: 'It has not been scanned yet.',
};
/** Why, in a sentence; nothing when the state has said it already. An unlisted reason is shown as it came. */
export const readReason = (reason: string | null): string =>
  !reason || ['metadata_grant_active', 'access_denied', 'mixed_children'].includes(reason) ? '' : REASON[reason] ?? reason.replaceAll('_', ' ');

/** How far the last scan got, as a sentence; nothing for a complete one. `partial` covers a refusal, a stop and a scan that still runs, so it names no cause. */
export const coverageSentence = (state: string): string =>
  ({ complete: '', partial: 'The last scan did not read everything here.', excluded: 'This was left out on purpose.', denied: 'Loomward was not allowed in.', unscanned: 'This has not been scanned yet.', unknown: 'How much of this was read is not known.', stale: 'This is from an older scan.', cancelled: 'The scan was stopped before the end.' })[state] ?? `State of the scan: ${state.replaceAll('_', ' ')}.`;

/** A coverage state as a short remark; nothing for a complete one. */
export const coverageNote = (state: string): string =>
  ({ complete: '', partial: 'may be incomplete', excluded: 'left out on purpose', denied: 'could not be read', unscanned: 'not scanned yet', unknown: 'not measured', stale: 'from an older scan', cancelled: 'the scan was stopped' })[state] ?? state.replaceAll('_', ' ');

/** The files on the page, as the status line and the navigation say it. Without a connection there are none. */
export const FILES_SHOWN = { personal: 'yours', synthetic: 'invented', unknown: 'none yet' } as const;
