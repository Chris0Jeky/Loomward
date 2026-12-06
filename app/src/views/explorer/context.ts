import type { Basis } from '../../lib/contracts.gen';
import type { FindControls, FindPlan, FindRequest } from '../../lib/search/find';
import type { Crumb } from './refetch';

export type Sort = 'size_desc' | 'name_asc' | 'modified_desc';

/** One view's controls and submitted request; never result rows or effect selections. */
export interface ExplorerContext extends FindControls {
  connection: number;
  trail: Crumb[];
  basis: Basis;
  sort: Sort;
  query: string;
  rootChoice: string | null;
  searching: boolean;
  submittedRootId: string | null;
  /** The collection a submitted direct-member search was scoped to; exclusive with `submittedRootId`. */
  submittedCollectionId: string | null;
  scopeBlocked: boolean;
  sent: FindRequest | null;
  ran: string;
  shown: FindPlan | null;
}

export function restoreContext(saved: ExplorerContext | null, connection: number) {
  const context = saved?.connection === connection ? saved : null;
  // Reconnecting while another view is open must not widen a previously scoped search (root or collection).
  const needsScope = !context && !!saved?.searching
    && (saved.submittedRootId !== null || saved.submittedCollectionId !== null || saved.scopeBlocked);
  return { context, needsScope };
}
