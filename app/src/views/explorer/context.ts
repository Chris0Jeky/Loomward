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

/**
 * The context to keep when the view unmounts: only while connected, and only when the view's state was
 * (re-)established on the current connection. After an engine restart the view clears its scoped
 * identifiers and revalidates its trail; once that settles, `established` follows the new connection,
 * so context the reader builds afterwards is kept instead of being rejected for the mount-time epoch.
 */
export function contextToSave(state: Omit<ExplorerContext, 'connection'>, established: number,
  current: number, connected: boolean): ExplorerContext | null {
  return connected && established === current ? { ...state, connection: current } : null;
}
