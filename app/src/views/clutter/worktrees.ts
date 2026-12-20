import type { WorktreeEntry, WorktreeReport, WorktreeVerdict } from '../../lib/contracts.gen';

/** A verdict is evidence for your decision, never a claim that removing anything is safe. */
export const VERDICT_WORDS: Record<WorktreeVerdict, { word: string; tag: string }> = {
  retire_candidate: { word: 'Looks finished', tag: 'ok' },
  keep: { word: 'Keep', tag: '' },
  review: { word: 'Look first', tag: 'warn' },
  unknown: { word: 'Unknown', tag: 'unk' },
};

const yesNo = (v: boolean | null, yes: string, no: string, unknown: string): string => (v === null ? unknown : v ? yes : no);

/** The facts behind a verdict, each one unknown when it was not read: never "no" in place of "not read". */
export function evidence(w: WorktreeEntry): string[] {
  if (w.outside_scope) return ['outside the granted folder: not read'];
  if (w.primary) return ['the main checkout'];
  return [
    w.idle_days === null ? 'idle time unknown' : w.idle_days === 0 ? 'changed today' : `idle ${w.idle_days} ${w.idle_days === 1 ? 'day' : 'days'}`,
    yesNo(w.pushed, 'pushed', 'not pushed', 'push state unknown'),
    yesNo(w.merged_into_default, 'merged', 'not merged', 'merge state unknown'),
    yesNo(w.dirty, 'has changes', 'no changes', 'changes unknown'),
    ...(w.locked !== null ? ['locked'] : []),
    ...(w.orphaned ? ['folder missing'] : []),
  ];
}

/** Where a worktree is, as the page shows it: relative to the granted folder, or why there is no path. */
export function placeText(w: WorktreeEntry): string {
  return w.path ?? 'Outside this folder';
}

export type WorktreeOutcome = 'none' | 'list' | 'errors-only';

/** An empty report is "no checkout here"; one whose every repository failed says nothing about the folder. */
export function worktreeOutcome(r: WorktreeReport): WorktreeOutcome {
  // Nothing listed because the time ran out is not "no checkout here".
  if (!r.repos.length) return r.budget_hit || r.repos_truncated ? 'errors-only' : 'none';
  return r.repos.some((repo) => repo.error === null) ? 'list' : 'errors-only';
}

export function totalsText(r: WorktreeReport): string {
  const t = r.totals;
  const n = t.retire_candidate + t.keep + t.review + t.unknown;
  const parts = [`${n} ${n === 1 ? 'worktree' : 'worktrees'}`];
  if (t.retire_candidate) parts.push(`${t.retire_candidate} looking finished`);
  if (t.review) parts.push(`${t.review} to look at`);
  if (t.unknown) parts.push(`${t.unknown} unknown`);
  return parts.join(', ');
}
