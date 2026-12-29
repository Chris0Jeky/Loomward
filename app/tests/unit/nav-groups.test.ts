import { readdirSync, readFileSync } from 'node:fs';
import { expect, it } from 'vitest';
import { groupOf, GROUPS, navOrder, type GroupId } from '../../src/lib/shell/groups';

const root = new URL('../../src/views/', import.meta.url);
const declared = readdirSync(root, { withFileTypes: true })
  .filter((d) => d.isDirectory())
  .map((d) => {
    const meta = /export const meta = \{([^}]*)\}/.exec(readFileSync(new URL(`${d.name}/View.svelte`, root), 'utf8'))?.[1] ?? '';
    return { name: d.name, group: /group: '([^']*)'/.exec(meta)?.[1], hint: /hint: '([^']+)'/.exec(meta)?.[1], order: Number(/order: (\d+)/.exec(meta)?.[1] ?? 100) };
  });

it('every view declares one of the navigation groups', () => {
  expect(declared.length).toBeGreaterThan(0);
  const known: (string | undefined)[] = GROUPS.map((g) => g.id);
  expect(declared.filter((v) => !known.includes(v.group)).map((v) => v.name)).toEqual([]);
});

// The placement is a product decision (docs/30, "Information architecture"), so moving a view is a deliberate edit here too.
it('each view sits in its group', () => {
  const names = (id: string) => declared.filter((v) => v.group === id).map((v) => v.name).sort().join(' ');
  expect(names('workspace')).toBe('applications ask atlas collections desktop explorer today');
  expect(names('decisions')).toBe('clutter copy duplicates gone reclaim restore review room');
  expect(names('system')).toBe('agent-access alerts backups companion health observatory tiers updates');
});

it('every view says what it is for, short enough for one line of the drawer', () => {
  expect(declared.filter((v) => !v.hint || v.hint.length > 44).map((v) => v.name)).toEqual([]);
});

it('no group is empty, and Today opens the app', () => {
  for (const g of GROUPS) expect(declared.some((v) => v.group === g.id), g.id).toBe(true);
  const sorted = declared.map((v) => ({ ...v, group: v.group as GroupId })).sort(navOrder);
  expect(sorted[0]!.name).toBe('today');
  expect([...new Set(sorted.map((v) => v.group))]).toEqual(GROUPS.map((g) => g.id));
});

it('a view without a known group stays reachable under System', () => {
  expect(groupOf('decisions')).toBe('decisions');
  expect(groupOf(undefined)).toBe('system');
  expect(groupOf('nonsense')).toBe('system');
});
