<script lang="ts">
  import { flushSync, tick } from 'svelte';
  import { route } from '../stores/route.svelte';
  import { session } from '../stores/session.svelte';
  import { FILES_SHOWN } from '../format/marks';
  import { singleKeys } from '../stores/keys.svelte';
  import { navGroups, views } from '../../views';
  import { Drawer, step } from './drawer.svelte';
  import { Finder } from './finder.svelte';
  import FindViews from './FindViews.svelte';
  import type { GroupId } from './groups';

  // `onstay`: the chosen link is the view already on show, so no route change will move the focus.
  let { onstay }: { onstay: () => void } = $props();

  // Beside the three groups' drawers there is one that shows every view at once and finds one by typing.
  type Panel = GroupId | 'find';
  const drawer = new Drawer<Panel>();
  const finder = new Finder(views);
  let before: HTMLElement | null = null; // where Ctrl K was pressed: Escape goes back there
  let nav = $state<HTMLElement>();
  const here = $derived(navGroups.find((g) => g.views.some((v) => v.name === route.name))?.id);

  $effect(() => { void route.name; drawer.close(); });
  $effect(() => { if (drawer.open !== 'find') finder.clear(); });

  const buttons = () => [...(nav?.querySelectorAll<HTMLElement>('.group-btn') ?? [])];
  /** Someone is on a link: a passing mouse must not take the drawer away from under the focus. */
  const inDrawer = () => !!document.activeElement?.closest('.drawer');
  let came: Panel | null = null; // the button the mouse came to and has not yet moved on
  /** The mouse was moved onto a button. A button that came under a still mouse (the window was resized) opens nothing over the page. */
  function rest(id: Panel, e: PointerEvent): void {
    if (came !== id || !(e.movementX || e.movementY)) return;
    came = null;
    if (!inDrawer()) drawer.rest(id, e.pointerType);
  }
  const links = (id: string) => [...(nav?.querySelectorAll<HTMLElement>(`#drawer-${id} a`) ?? [])];
  function enter(id: Panel): void {
    if (id !== 'find') before = null; // only Escape from the finder goes back to where Ctrl K was pressed
    flushSync(() => drawer.show(id)); // hidden links take no focus; the next key must already land in the drawer
    if (id === 'find') { nav?.querySelector<HTMLInputElement>('#find-q')?.select(); return; }
    const all = links(id);
    (all.find((a) => a.hasAttribute('aria-current')) ?? all[0])?.focus();
  }
  function keys(e: KeyboardEvent): void {
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    const at = document.activeElement as HTMLElement;
    if (at.closest('#drawer-find')) return; // the field has its own keys
    const list = drawer.open && at.closest('.drawer') ? links(drawer.open) : buttons();
    const next = step(e.key, list.indexOf(at), list.length);
    if (next !== null) { e.preventDefault(); list[next]!.focus(); return; }
    const own = at.dataset.group as Panel | undefined;
    if (e.key === 'ArrowRight' && own) { e.preventDefault(); enter(own); }
    if (e.key === 'ArrowLeft' && !own && drawer.open) { e.preventDefault(); back(); }
  }
  function back(): void {
    const id = drawer.open;
    const inside = inDrawer();
    drawer.close();
    const from = id === 'find' && before?.isConnected ? before : null;
    before = null;
    if (!inside) return;
    const group = navGroups.find((g) => from?.closest(`#drawer-${g.id}`))?.id;
    if (group) flushSync(() => drawer.show(group)); // Ctrl K was pressed on a link of this drawer
    (from ?? buttons().find((b) => b.dataset.group === id))?.focus();
  }
  /** Close whatever is open, with the focus on something that stays. */
  export function fold(): void { while (drawer.open) back(); }
  function press(id: Panel): void {
    before = null;
    drawer.press(id);
    if (id === 'find' && drawer.open === 'find') enter('find');
  }
  /** What was found. A view already on show, or a new search inside Explorer, changes no route, so the focus is moved here. */
  function go(href: string): void {
    const same = href.slice(2).split('?')[0] === route.name;
    drawer.close();
    location.hash = href;
    if (same) void tick().then(onstay);
  }
  function shortcuts(e: KeyboardEvent): void {
    if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === 'k') {
      if (document.querySelector('dialog[open], [aria-modal="true"]')) return;
      e.preventDefault();
      const at = document.activeElement;
      if (!at?.closest('#drawer-find')) before = at instanceof HTMLElement && at !== document.body ? at : null;
      enter('find');
      return;
    }
    const group = navGroups[['1', '2', '3'].indexOf(singleKeys.of(e) ?? '')];
    if (group) { e.preventDefault(); enter(group.id); }
  }
</script>

<svelte:window onkeydown={shortcuts}
  onkeydowncapture={(e) => { if (e.key === 'Escape' && drawer.open) { e.stopPropagation(); back(); } }}
  onpointerdown={(e) => { if (drawer.open && !nav?.contains(e.target as Node)) drawer.close(); }} />

<!-- The keys are a convenience on top of ordinary buttons and links; Tab alone reaches everything. -->
<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<nav class="rail" aria-label="Views" bind:this={nav} onkeydown={keys}
  onpointerleave={(e) => drawer.leave(e.pointerType)}
  onfocusout={(e) => { if (e.relatedTarget && !nav?.contains(e.relatedTarget as Node)) drawer.close(); }}>
  <span class="mark" aria-hidden="true">Lw<i></i></span>
  <ul class="groups">
    {#each navGroups as g (g.id)}
      <li>
        <button type="button" class="group-btn" class:lit={g.views.some((v) => finder.hits.has(v.name))} data-group={g.id} aria-expanded={drawer.open === g.id} aria-controls={`drawer-${g.id}`}
          aria-current={here === g.id ? 'true' : undefined}
          onclick={() => press(g.id)} onpointerenter={() => { came = g.id; drawer.hold(); }} onpointermove={(e) => rest(g.id, e)}>
          <svg viewBox="0 0 30 30" aria-hidden="true">
            {#if g.id === 'workspace'}<path d="M4 8h22M4 15h22M4 22h22" /><path class="soft" d="M9 5v6M21 5v6M15 12v6M9 19v6M21 19v6" />
            {:else if g.id === 'decisions'}<path d="M15 26V15M15 15C15 9 7 11 6 4M15 15c0-6 8-4 9-11" /><circle cx="15" cy="15" r="2.4" />
            {:else}<path d="M8 4v22M15 4v22M22 4v22" /><path class="thick" d="M5 9h6M12 20h6M19 12h6" />{/if}
          </svg>
          {g.title}
        </button>
        <!-- inert as well as hidden: a closed drawer takes no click and no focus, whatever its style says -->
        <!-- svelte-ignore a11y_no_static_element_interactions -->
        <div class="drawer" id={`drawer-${g.id}`} class:open={drawer.open === g.id} inert={drawer.open !== g.id} onpointerenter={() => drawer.hold()} onfocusin={() => drawer.keep()}>
          <p class="question">{g.question}</p>
          <ul aria-label={g.title}>
            {#each g.views as v (v.name)}
              <li>
                <a href={`#/${v.name}`} aria-current={route.name === v.name ? 'page' : undefined} aria-describedby={`hint-${v.name}`}
                  onclick={() => { if (route.name === v.name) { drawer.close(); void tick().then(onstay); } }}>{v.title}</a>
                <span id={`hint-${v.name}`}>{v.hint}</span>
              </li>
            {/each}
          </ul>
        </div>
      </li>
    {/each}
    <li>
      <button type="button" class="group-btn" data-group="find" aria-expanded={drawer.open === 'find'} aria-controls="drawer-find" aria-keyshortcuts="Control+K" title="Ctrl K"
        onclick={() => press('find')} onpointerenter={() => { came = 'find'; drawer.hold(); }} onpointermove={(e) => rest('find', e)}>
        <svg viewBox="0 0 30 30" aria-hidden="true"><circle class="ring" cx="13" cy="13" r="8" /><path d="M19 19l7 7" /></svg>
        Find
      </button>
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div class="drawer" id="drawer-find" class:open={drawer.open === 'find'} inert={drawer.open !== 'find'} onpointerenter={() => drawer.hold()} onfocusin={() => drawer.keep()}><FindViews {finder} ongo={go} /></div>
    </li>
  </ul>
  <p class="foot"><span class="data" class:warn={session.datasetClass === 'personal'}>Files: {FILES_SHOWN[session.datasetClass ?? 'unknown']}</span> <span class="safe">Deletes nothing</span></p>
</nav>

<style>
  .rail { position: fixed; inset: 0 auto 0 0; z-index: 20; width: var(--spine); display: flex; flex-direction: column; align-items: center; padding: 20px 0; }
  /* The glass is on a layer of its own: a filter on the rail would trap the drawer inside it. */
  .rail::before { content: ''; position: absolute; inset: 0; z-index: 2; background: var(--glass-deep); border-right: 1px solid var(--edge); backdrop-filter: blur(14px); }
  .mark, .groups, .foot { position: relative; z-index: 3; }
  .groups { z-index: auto; }
  .mark { font: var(--head-weight) 1.9rem/1 var(--head-font); margin-bottom: 34px; }
  .mark i { display: block; height: 2px; margin-top: 7px; background: var(--chrome-line); }
  ul { list-style: none; margin: 0; padding: 0; }
  .groups { width: 100%; display: grid; gap: 10px; }

  .group-btn {
    position: relative; z-index: 3; width: 100%; display: grid; justify-items: center; gap: 7px; padding: 12px 4px 10px;
    font: inherit; font-size: 0.8rem; color: var(--muted); background: none; border: 0; cursor: pointer; transition: color var(--dur) var(--ease);
  }
  .group-btn:focus-visible { outline-offset: -3px; }
  svg { width: 30px; height: 30px; fill: none; stroke: currentColor; stroke-width: 1.8; stroke-linecap: round; transition: transform calc(var(--dur) * 2) var(--ease); }
  svg circle { fill: currentColor; }
  svg .ring { fill: none; }
  .soft { opacity: 0.45; }
  .thick { stroke-width: 3; }
  .group-btn:hover, .group-btn[aria-expanded='true'], .group-btn[aria-current], .group-btn.lit { color: var(--text); }
  .group-btn:hover svg, .group-btn[aria-expanded='true'] svg { transform: scale(1.14); }
  .group-btn.lit svg { color: var(--accent); filter: drop-shadow(0 0 9px color-mix(in srgb, var(--accent) 60%, transparent)); }
  .group-btn:hover svg, .group-btn:focus-visible svg { transform-origin: 50% 0; animation: sway calc(var(--dur) * 5) var(--ease); }
  .group-btn:active svg { transform: scale(0.94); }
  .group-btn[aria-current]::before {
    content: ''; position: absolute; inset: 14px auto 14px 0; width: 3px; border-radius: 0 3px 3px 0;
    background: var(--accent); box-shadow: 0 0 16px 1px color-mix(in srgb, var(--accent) 55%, transparent);
  }

  .foot { margin: auto 8px 0; width: 78px; text-align: center; font-size: var(--fs-xs); line-height: 1.35; color: var(--muted); }
  .foot span { display: block; }
  .data::first-letter { text-transform: uppercase; }
  .safe { margin-top: 8px; padding: 6px 4px; border: 1px dashed var(--permission); border-radius: 6px; }

  .drawer {
    position: fixed; z-index: 1; inset: 0 auto 0 var(--spine); width: min(348px, calc(100vw - var(--spine))); padding: 32px 20px; overflow-y: auto;
    background: var(--glass); backdrop-filter: blur(26px) saturate(1.5); border-right: 1px solid var(--edge); box-shadow: 40px 0 90px rgb(0 0 0 / 0.55);
    transform: translateX(-24px); opacity: 0; visibility: hidden;
  }
  /* Only the way in moves. A drawer that closes is gone at once, so what is seen is always what a click reaches. */
  .drawer.open { transform: none; opacity: 1; visibility: visible; transition: transform calc(var(--dur) * 2) var(--ease), opacity var(--dur); }
  .question { margin: 0 12px 20px; font: var(--head-weight) 1.5rem/1.2 var(--head-font); text-wrap: balance; }
  .drawer li { position: relative; display: grid; padding: 9px 12px; border-radius: 8px; transition: background var(--dur) var(--ease); }
  .drawer li + li { margin-top: 2px; }
  .drawer li:hover, .drawer li:focus-within { background: color-mix(in srgb, var(--text) 9%, transparent); }
  .drawer li:active { transform: scale(0.985); }
  .drawer a { min-height: 24px; color: var(--text); text-decoration: none; }
  .drawer a::after { content: ''; position: absolute; inset: 0; border-radius: 8px; } /* the whole row is the target */
  .drawer a:focus-visible { outline: none; }
  .drawer a:focus-visible::after { outline: 2px solid var(--focus); outline-offset: -2px; }
  .drawer a[aria-current='page']::after { box-shadow: inset 3px 0 var(--accent); background: color-mix(in srgb, var(--accent) 12%, transparent); }
  .drawer li span { font-size: var(--fs-sm); color: var(--muted); }

  /* A phone: the groups are a bar under the thumb, the drawer a sheet above it. */
  @media (max-width: 760px) {
    .rail { inset: auto 0 0; width: auto; padding: 0 6px env(safe-area-inset-bottom); }
    .rail::before { border-right: 0; border-top: 1px solid var(--edge); }
    .mark, .foot { display: none; }
    .groups { grid-template-columns: repeat(4, 1fr); gap: 0; }
    .group-btn { padding: 10px 4px 9px; gap: 3px; }
    svg { width: 24px; height: 24px; }
    .group-btn[aria-current]::before { inset: 0 30% auto; width: auto; height: 3px; border-radius: 0 0 3px 3px; }
    .drawer { inset: auto 0 0; width: auto; max-height: calc(100vh - 48px); padding: 22px 10px calc(var(--bar) + 12px + env(safe-area-inset-bottom)); scroll-padding-bottom: calc(var(--bar) + 12px + env(safe-area-inset-bottom)); border-right: 0; border-top: 1px solid var(--edge); border-radius: 18px 18px 0 0; transform: translateY(24px); }
  }
  /* A phone's width with little height (400% zoom): nothing is pinned; the bar sits in the page and its drawer opens in line. */
  @media (max-width: 760px) and (max-height: 500px) {
    .rail { position: relative; }
    .groups { align-items: start; }
    .drawer { position: relative; z-index: 3; inset: auto; display: none; overflow: visible; grid-column: 1 / -1; max-height: none; padding-bottom: 12px; scroll-padding-bottom: 0; border-radius: 0; box-shadow: none; }
    .drawer.open { display: block; }
    .groups, .groups > li { display: contents; }
    .rail { display: grid; grid-template-columns: repeat(4, 1fr); }
    .group-btn { order: 0; }
    .drawer { order: 1; }
  }
  @media (min-width: 761px) and (max-height: 500px) {
    .rail { overflow-y: auto; padding-top: 8px; }
    .mark, .foot { display: none; }
    .group-btn { padding-block: 8px; }
  }
  @media (forced-colors: active) {
    .group-btn[aria-current]::before { background: Highlight; }
    .drawer li:has(a[aria-current='page']) { outline: 2px solid Highlight; }
    .drawer a[aria-current='page'] { forced-color-adjust: none; background: Highlight; color: HighlightText; }
  }
</style>
