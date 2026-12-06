import { describe, expect, it } from 'vitest';
import { contextToSave, restoreContext, type ExplorerContext } from '../../src/views/explorer/context';

function saved(): ExplorerContext {
  const sent = { text: 'report', extension: 'pdf', min_bytes: null, max_bytes: null,
    modified_after: '2026-10-30T12:00:00Z', modified_before: null, kind: 'file' as const };
  return {
    connection: 7, trail: [{ id: 'nd_root', name: 'Root' }, { id: 'nd_docs', name: 'Docs' }],
    basis: 'allocated', sort: 'name_asc', query: 'unsubmitted draft', extension: 'txt',
    kind: 'dir', minBytes: '1073741824', rootChoice: 'rt_draft', searching: true,
    submittedRootId: 'rt_submitted', submittedCollectionId: null, scopeBlocked: false, sent, ran: 'report modified:<1d',
    shown: { request: sent, chips: ['Extension: .pdf'], notices: [], unconstrained: false, blocked: null },
  };
}

describe('Explorer context for one connection', () => {
  it('retains the draft separately from the frozen submitted scope, time bounds and chips', () => {
    const result = restoreContext(saved(), 7);
    expect(result.needsScope).toBe(false);
    expect(result.context).toMatchObject({ query: 'unsubmitted draft', rootChoice: 'rt_draft',
      submittedRootId: 'rt_submitted', sent: { text: 'report', extension: 'pdf', modified_after: '2026-10-30T12:00:00Z' },
      shown: { chips: ['Extension: .pdf'] }, trail: [{ id: 'nd_root' }, { id: 'nd_docs' }],
      basis: 'allocated', sort: 'name_asc' });
  });

  it('drops every saved identifier after a connection changes and requires a new scoped choice', () => {
    expect(restoreContext(saved(), 8)).toEqual({ context: null, needsScope: true });
  });

  it('keeps the scope-choice requirement even when a revoked root was already cleared', () => {
    const value = saved();
    value.submittedRootId = null; value.rootChoice = null; value.scopeBlocked = true;
    expect(restoreContext(value, 8)).toEqual({ context: null, needsScope: true });
    expect(restoreContext(value, 7).context?.scopeBlocked).toBe(true);
  });

  it('discards a global search or browsing context on reconnect without inventing a scoped search', () => {
    const global = saved(); global.submittedRootId = null;
    expect(restoreContext(global, 8)).toEqual({ context: null, needsScope: false });
    const browsing = saved(); browsing.searching = false;
    expect(restoreContext(browsing, 8)).toEqual({ context: null, needsScope: false });
  });

  it('keeps a submitted collection scope for the same connection and never widens it after a reconnect', () => {
    const value = saved();
    value.submittedRootId = null; value.submittedCollectionId = 'co_submitted'; value.rootChoice = 'co_submitted';
    expect(restoreContext(value, 7).context).toMatchObject({ submittedCollectionId: 'co_submitted', submittedRootId: null, rootChoice: 'co_submitted' });
    expect(restoreContext(value, 8)).toEqual({ context: null, needsScope: true });
  });

  it('starts without a saved context', () => {
    expect(restoreContext(null, 7)).toEqual({ context: null, needsScope: false });
  });
});

describe('Explorer context saved on unmount', () => {
  const state = () => { const { connection: _c, ...rest } = saved(); return rest; };

  it('keeps context established on a connection that replaced the mount-time one', () => {
    const kept = contextToSave(state(), 8, 8, true);
    expect(kept).toMatchObject({ connection: 8, query: 'unsubmitted draft', submittedRootId: 'rt_submitted' });
    expect(restoreContext(kept, 8).context).toMatchObject({ query: 'unsubmitted draft' });
  });

  it('discards context that was not yet re-established after the connection changed', () => {
    expect(contextToSave(state(), 7, 8, true)).toBeNull();
  });

  it('discards context while disconnected', () => {
    expect(contextToSave(state(), 7, 7, false)).toBeNull();
  });
});
