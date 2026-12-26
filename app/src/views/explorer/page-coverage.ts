import type { SearchPage } from '../../lib/contracts.gen';

type Current = Pick<SearchPage, 'index_state' | 'partial' | 'substring_searched'>;
type Scope = Current & { earlierIncomplete: boolean };

/** A clean live page cannot retroactively certify the pages already on screen. Pass null for
 * a fresh search; do not retain a budget interruption after its continuation was consumed. */
export function searchCoverage(page: Current, previous: Scope | null): Scope {
  return { index_state: page.index_state, partial: page.partial, substring_searched: page.substring_searched,
    earlierIncomplete: !!previous && (previous.earlierIncomplete || previous.partial || previous.index_state !== 'current') };
}

export function emptyExplorerMessage(s: {
  searching: boolean; scopeBlocked: boolean; busy: boolean; error: string; budgetHit: boolean;
  scope: Scope | null; collectionPartial: boolean; more: boolean;
}): string {
  if (s.searching && s.scopeBlocked) return 'No results are shown until you choose an available scope and search again.';
  if (s.busy) return 'Loading';
  if (s.error) return 'Nothing is shown because the last request failed.';
  if (!s.searching) return 'Nothing to show.';
  if (s.budgetHit) return 'Nothing found yet: the engine stopped at its work budget before finding a match.';
  if (s.collectionPartial || (s.scope && (s.scope.partial || s.scope.earlierIncomplete || s.scope.index_state !== 'current'))) {
    return 'No matches in what is catalogued so far; coverage is partial, so this is not proof of absence.';
  }
  return s.more ? 'No matches on the loaded pages; more remain to be searched.' : 'No matches.';
}
