import { describe, expect, it } from 'vitest';
import { emptyExplorerMessage, searchCoverage } from '../../src/views/explorer/page-coverage';

const current = { index_state: 'current', partial: false, substring_searched: true } as const;
const empty = { searching: true, scopeBlocked: false, busy: false, error: '', budgetHit: false,
  scope: null, collectionPartial: false, more: false };

describe('claims made about retained Explorer results', () => {
  it.each(['building', 'stale'] as const)('a %s index cannot prove an empty result, even with complete folder coverage', index_state => {
    const first = searchCoverage({ ...current, index_state }, null);
    expect(emptyExplorerMessage({ ...empty, scope: first })).toContain('not proof of absence');
    const second = searchCoverage(current, first);
    expect(second.earlierIncomplete).toBe(true);
    expect(searchCoverage(current, second).earlierIncomplete).toBe(true);
    expect(searchCoverage(current, null).earlierIncomplete).toBe(false);
  });
  it('preserves observed partial pages without making a new clean query permanently partial', () => {
    expect(searchCoverage(current, searchCoverage({ ...current, partial: true }, null)).earlierIncomplete).toBe(true);
    expect(emptyExplorerMessage({ ...empty, scope: searchCoverage(current, null) })).toBe('No matches.');
  });
  it('does not treat a short query as an interrupted result', () => {
    const first = searchCoverage({ ...current, substring_searched: false }, null);
    expect(searchCoverage(current, first).earlierIncomplete).toBe(false);
  });
  it('distinguishes an unfinished collection scan, unavailable members and zero matches', () => {
    expect(emptyExplorerMessage({ ...empty, more: true })).toContain('more remain');
    expect(emptyExplorerMessage({ ...empty, collectionPartial: true })).toContain('not proof of absence');
    expect(emptyExplorerMessage(empty)).toBe('No matches.');
  });
  it('never labels refusals, in-flight work or a stopped search a clean empty result', () => {
    expect(emptyExplorerMessage({ ...empty, scopeBlocked: true, busy: true })).toContain('choose an available scope');
    expect(emptyExplorerMessage({ ...empty, busy: true })).toBe('Loading');
    expect(emptyExplorerMessage({ ...empty, error: 'stale' })).toContain('request failed');
    expect(emptyExplorerMessage({ ...empty, budgetHit: true })).toContain('work budget');
    expect(emptyExplorerMessage({ ...empty, searching: false, more: true })).toBe('Nothing to show.');
  });
});
