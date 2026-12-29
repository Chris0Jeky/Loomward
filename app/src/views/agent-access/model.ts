import { CLIENT_FIELDS, type ClientField, type ClientGrantList, type ClientGrantRequest, type Root } from '../../lib/contracts.gen';
import type { Client } from '../../lib/transport/client';

const EXPLANATIONS: Partial<Record<ClientField, string>> = {
  path: 'Where things are (paths); names are always visible', size: 'Sizes and the space tools', modified: 'Modified times and ages',
  attributes: 'File attributes', volumes: 'Drive labels, capacity and free space (all drives)',
};

export function fieldOptions(available: readonly ClientField[]) {
  return CLIENT_FIELDS.filter(field => available.includes(field))
    .map(field => ({ field, explanation: EXPLANATIONS[field] ?? field }));
}

export interface GrantDraft { name: string; roots: string[]; fields: ClientField[]; expiry: string }

export function createPayload(draft: GrantDraft): ClientGrantRequest {
  if (!/^[A-Za-z0-9._-]{1,64}$/.test(draft.name)) throw new Error('Use 1–64 letters, digits, dots, underscores or hyphens for the client name.');
  if (!draft.roots.length) throw new Error('Choose at least one folder.');
  return {
    client: `mcp:${draft.name}`, roots: [...draft.roots], fields: [...draft.fields],
    ...(draft.expiry ? { expires_at: new Date(draft.expiry).toISOString() } : {}),
  };
}

export interface AccessState {
  list: ClientGrantList | null;
  roots: Root[] | null;
  busy: boolean;
  /** What the owner did went wrong: it stays until the next step. */
  error: string;
  /** Grants or folders could not be read: it goes with the next reading that could. */
  unread: string;
  notice: string;
  pendingRevoke: string | null;
}
export const accessState = (): AccessState => ({ list: null, roots: null, busy: false, error: '', unread: '', notice: '', pendingRevoke: null });
type ShowError = (e: unknown) => string;

/** Only the newest reading is shown: a quiet one that was asked for before a grant or a revocation is older than either. */
const newest = new WeakMap<AccessState, object>();
async function load(s: AccessState, c: Client): Promise<void> {
  const mine = {};
  newest.set(s, mine);
  const [list, roots] = await Promise.all([c.call('clients.list', {}), c.call('roots.list', {})]);
  if (newest.get(s) !== mine) return;
  s.list = list.result;
  s.roots = roots.result.roots;
  s.unread = '';
}

export async function refreshAccess(s: AccessState, c: Client, showError: ShowError): Promise<void> {
  s.busy = true; s.error = ''; s.unread = ''; s.list = null; s.roots = null; s.pendingRevoke = null;
  try { await load(s, c); }
  catch (e) { s.unread = showError(e); }
  finally { s.busy = false; }
}

/** The catalogue changed: grants and folders are read again behind what is on show, and what the owner is filling in stays. */
export async function followAccess(s: AccessState, c: Client, showError: ShowError): Promise<void> {
  try {
    await load(s, c);
    if (s.pendingRevoke && s.list && !s.list.grants.some(g => g.client === s.pendingRevoke && !g.revoked_at)) s.pendingRevoke = null;
  } catch (e) { s.unread = showError(e); }
}

export async function grantAccess(s: AccessState, c: Client, draft: GrantDraft, showError: ShowError): Promise<void> {
  s.busy = true; s.error = ''; s.notice = '';
  try {
    await c.call('clients.grant', createPayload(draft));
    s.list = null; s.roots = null;
    s.notice = 'Grant saved. Any earlier grant for this client was replaced.';
  } catch (e) { s.list = null; s.roots = null; s.error = showError(e); }
  if (!s.error) try { await load(s, c); } catch (e) { s.unread = showError(e); }
  s.busy = false;
}

export async function revokeAccess(s: AccessState, c: Client, showError: ShowError): Promise<void> {
  if (!s.pendingRevoke) return;
  s.busy = true; s.error = ''; s.notice = '';
  try {
    await c.call('clients.revoke', { client: s.pendingRevoke });
    s.pendingRevoke = null; s.list = null; s.roots = null;
    s.notice = 'Access revoked. The agent is refused from its next call.';
  } catch (e) { s.list = null; s.roots = null; s.error = showError(e); }
  if (!s.error) try { await load(s, c); } catch (e) { s.unread = showError(e); }
  s.busy = false;
}
