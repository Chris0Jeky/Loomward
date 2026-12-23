import type { Component } from 'svelte';
import { groupOf, GROUPS, navOrder, type GroupId } from './lib/shell/groups';

export interface ViewMeta {
  title: string;
  /** Sort key inside its navigation group; lower first. */
  order: number;
  /** The navigation group (lib/shell/groups.ts). Every view declares one. */
  group: GroupId;
  /** What the view is for, in a few words: the second line of its entry in the drawer. */
  hint: string;
  /** The view draws to the edges of the page and starts under the status line, instead of below it. */
  bleed: boolean;
}
interface ViewModule {
  default: Component;
  meta?: Partial<ViewMeta>;
}

// The shell never imports a view by name: every `views/<name>/View.svelte` is discovered here, and
// `<name>` is its route (`#/<name>`). A view exports `meta` from `<script module>`.
const modules = import.meta.glob<ViewModule>('./views/*/View.svelte', { eager: true });

export interface View extends ViewMeta {
  name: string;
  component: Component;
}

export const views: View[] = Object.entries(modules)
  .map(([path, m]) => {
    const name = /\/views\/([^/]+)\/View\.svelte$/.exec(path)![1]!;
    return {
      name,
      component: m.default,
      title: m.meta?.title ?? name.charAt(0).toUpperCase() + name.slice(1),
      order: m.meta?.order ?? 100,
      group: groupOf(m.meta?.group),
      hint: m.meta?.hint ?? '',
      bleed: m.meta?.bleed ?? false,
    };
  })
  .sort(navOrder);

export const navGroups = GROUPS.map((g) => ({ ...g, views: views.filter((v) => v.group === g.id) }));
