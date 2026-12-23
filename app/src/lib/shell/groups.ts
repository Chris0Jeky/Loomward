/** The three navigation groups of docs/30 "Information architecture", in the order they are shown. */
export const GROUPS = [
  { id: 'workspace', title: 'Workspace', question: 'What do I have, and where is it?' },
  { id: 'decisions', title: 'Decisions', question: 'What could change, and what would it cost?' },
  { id: 'system', title: 'System', question: 'Is everything healthy and allowed?' },
] as const;
export type GroupId = (typeof GROUPS)[number]['id'];

export interface Grouped { name: string; order: number; group: GroupId }

const rank = (id: GroupId): number => GROUPS.findIndex((g) => g.id === id);

/** Navigation order: by group, then by the view's own order. */
export function navOrder(a: Grouped, b: Grouped): number {
  return rank(a.group) - rank(b.group) || a.order - b.order || a.name.localeCompare(b.name);
}

/** The group a view declares. A view without a known one stays reachable under System (tests/unit/nav-groups.test.ts fails on it). */
export function groupOf(declared: unknown): GroupId {
  return GROUPS.find((g) => g.id === declared)?.id ?? 'system';
}
