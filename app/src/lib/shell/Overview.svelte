<script lang="ts">
  import { flushSync, tick, untrack } from 'svelte';
  import { route } from '../stores/route.svelte';
  import { session } from '../stores/session.svelte';
  import { singleKeys } from '../stores/keys.svelte';
  import { navGroups } from '../../views';
  import { nearest, type Box } from './nearest';

  // `page` is the view on show: it shrinks into its tile, and the chosen tile grows into it. `onstay`: no route change will move the focus.
  // `onopen`: a navigation drawer folds away first and gives its focus to something that stays.
  let { page, onstay, onopen }: { page: () => HTMLElement | undefined; onstay: () => void; onopen: () => void } = $props();
  let dialog = $state<HTMLDialogElement>();
  const tile = (name: string) => dialog?.querySelector<HTMLElement>(`[data-view="${CSS.escape(name)}"]`) ?? null;

  /** Where a tile stands in the layout. Its drawn box moves while the tile lifts or swings. */
  function place(el: HTMLElement): Box {
    let left = 0, top = 0;
    for (let at: HTMLElement | null = el; at && at !== dialog; at = at.offsetParent as HTMLElement | null) { left += at.offsetLeft; top += at.offsetTop; }
    return { left, top, right: left + el.offsetWidth, bottom: top + el.offsetHeight };
  }

  // One element at a time carries the name the browser pairs the two pictures by.
  let marked: HTMLElement | null = null;
  function mark(el: HTMLElement | null | undefined): void {
    marked?.style.removeProperty('view-transition-name');
    marked = el ?? null;
    marked?.style.setProperty('view-transition-name', 'stage');
  }
  let running: ViewTransition | null = null;
  /** `from` turns into `to` while `change` happens. Without motion, or without the browser's help, the change just happens. */
  async function morph(from: HTMLElement | null | undefined, to: () => HTMLElement | null | undefined, change: () => void | Promise<void>): Promise<void> {
    if (!document.startViewTransition || matchMedia('(prefers-reduced-motion: reduce)').matches) { await change(); return; }
    mark(from);
    const run = document.startViewTransition(async () => { mark(null); await change(); mark(to()); });
    running = run;
    // A second key press cuts the first movement short; that rejects `ready`, and is not an error.
    run.ready.catch(() => {});
    await run.finished.catch(() => {});
    if (running === run) { running = null; mark(null); } // else a newer movement has the mark
  }
  // The engine going away must be seen: no picture of old figures, and nothing on top of the message.
  $effect(() => {
    if (session.state === 'connected') return;
    untrack(() => { opening = false; running?.skipTransition(); dialog?.close(); });
  });

  // The browser takes its picture of the page before a change happens. What is pressed in that moment counts:
  // Escape takes an opening back, and a second Enter does not choose twice.
  let opening = false;
  let leaving = false;

  export function open(): void {
    if (!dialog || dialog.open || opening || session.state !== 'connected') return; // it would cover the message
    opening = true;
    onopen();
    void morph(page(), () => tile(route.name), () => {
      if (!opening) return;
      opening = false;
      dialog!.showModal();
      (tile(route.name) ?? dialog!.querySelector<HTMLElement>('a'))?.focus();
    });
  }
  function close(): void {
    if (leaving) return;
    leaving = true;
    void morph(tile(route.name), page, () => { leaving = false; dialog?.close(); }); // the browser gives the focus back to where it was
  }
  function choose(name: string): void {
    if (leaving) return;
    leaving = true;
    void morph(tile(name), page, async () => {
      leaving = false;
      dialog?.close();
      if (name === route.name) { onstay(); return; }
      const turned = new Promise((done) => window.addEventListener('hashchange', done, { once: true, signal: AbortSignal.timeout(500) }));
      const late = new Promise((done) => setTimeout(done, 500)); // no event comes when the address already is this one
      location.hash = `#/${name}`;
      await Promise.race([turned, late]);
      flushSync();
      await tick();
    });
  }
  function shortcut(e: KeyboardEvent): void {
    const m = singleKeys.of(e) === 'm';
    if (opening && (m || e.key === 'Escape')) { e.preventDefault(); opening = false; } else if (m) { e.preventDefault(); open(); }
  }
  function keys(e: KeyboardEvent): void {
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    if (singleKeys.on && !e.repeat && e.key.toLowerCase() === 'm') { e.preventDefault(); close(); return; }
    const all = [...dialog!.querySelectorAll<HTMLElement>('a')];
    const at = all.indexOf(document.activeElement as HTMLElement);
    const to = nearest(e.key, at, all.map((a) => place(a.closest('li')!)));
    if (to !== null) { e.preventDefault(); all[to]!.focus(); }
  }
</script>

<svelte:window onkeydown={shortcut} />

<!-- Escape is the dialog's own; it only waits for the way back. -->
<dialog bind:this={dialog} aria-labelledby="all-views" onkeydown={keys} oncancel={(e) => { e.preventDefault(); close(); }}>
  <header>
    <h2 id="all-views">All views</h2>
    <button type="button" class="btn" onclick={close}>Back</button>
  </header>
  {#each navGroups as g (g.id)}
    <section aria-labelledby={`all-${g.id}`}>
      <h3 id={`all-${g.id}`}>{g.title} <span>{g.question}</span></h3>
      <ul class={g.id}>
        {#each g.views as v (v.name)}
          <li>
            <a href={`#/${v.name}`} data-view={v.name} aria-current={route.name === v.name ? 'page' : undefined} aria-describedby={`all-hint-${v.name}`}
              onclick={(e) => { if (e.ctrlKey || e.metaKey || e.shiftKey) return; e.preventDefault(); choose(v.name); }}>{v.title}</a>
            <span id={`all-hint-${v.name}`}>{v.hint}</span>
          </li>
        {/each}
      </ul>
    </section>
  {/each}
</dialog>

<style>
  dialog { width: 100vw; height: 100dvh; max-width: none; max-height: none; margin: 0; padding: 22px clamp(16px, 4vw, 56px) 32px; border: 0; color: var(--text); background: var(--bg); overflow-y: auto; }
  dialog::backdrop { background: var(--bg); }
  header { display: flex; align-items: center; justify-content: space-between; gap: 16px; }
  h2 { margin: 0; font-size: clamp(1.8rem, 1.4rem + 1.6vw, 2.8rem); }
  h3 { margin: 22px 0 10px; font-size: 1.3rem; }
  h3 span { margin-left: 8px; font: 0.95rem var(--font-ui); letter-spacing: 0; color: var(--muted); }
  ul { list-style: none; margin: 0; padding: 0; display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 148px), 1fr)); gap: 8px; }
  /* Eight tiles stand in two rows of four, and none is left alone. */
  .decisions, .system { grid-template-columns: repeat(auto-fit, minmax(min(100%, max(148px, 22%)), 1fr)); }

  /* One undyed cloth in three weaves, one for each group: colour is kept for what the engine knows. */
  li {
    --t: color-mix(in srgb, var(--undyed) 36%, transparent); --u: color-mix(in srgb, var(--undyed) 14%, transparent);
    position: relative; display: flex; flex-direction: column; justify-content: flex-end; min-height: 112px; padding: 12px 14px; border-radius: 6px; overflow: hidden; isolation: isolate;
    background: var(--cloth-ink); border: 1px solid var(--line); transition: transform calc(var(--dur) * 1.5) var(--ease), border-color var(--dur) var(--ease), box-shadow var(--dur) var(--ease);
  }
  li::before { content: ''; position: absolute; inset: 0; z-index: -1; -webkit-mask: linear-gradient(200deg, #000, rgb(0 0 0 / 0.5) 40%, transparent 74%); mask: linear-gradient(200deg, #000, rgb(0 0 0 / 0.5) 40%, transparent 74%); }
  .workspace li::before { background: conic-gradient(var(--t) 25%, var(--u) 0 50%, var(--t) 0 75%, var(--u) 0) 0 0 / 10px 10px; }
  .decisions li::before { background: repeating-linear-gradient(135deg, var(--t) 0 4px, var(--u) 4px 8px); }
  .system li::before { background: repeating-linear-gradient(90deg, var(--t) 0 4px, var(--u) 4px 8px); }
  li:hover, li:focus-within { transform: translateY(-3px); border-color: var(--accent); box-shadow: 0 14px 38px color-mix(in srgb, var(--accent) 14%, transparent); }
  li { --sway: 0.9deg; transform-origin: 50% 0; }
  li:hover, li:has(a:focus-visible) { animation: sway calc(var(--dur) * 5) var(--ease); }
  /* Pressed in and held where it is, not smaller: a press at the edge still lands. `ul` outweighs the :has() above. */
  ul li:active { animation-play-state: paused; box-shadow: inset 0 3px 16px rgb(0 0 0 / 0.45); }
  a { font: var(--head-weight) 1.25rem/1.2 var(--head-font); color: var(--text); text-decoration: none; }
  a::after { content: ''; position: absolute; inset: 0; border-radius: 6px; } /* the whole tile is the target */
  a:focus-visible { outline: none; }
  a:focus-visible::after { outline: 2px solid var(--focus); outline-offset: -3px; }
  li:has([aria-current='page']) { border-color: var(--accent); }
  li:has([aria-current='page'])::after { content: ''; position: absolute; inset: 0 auto 0 0; width: 3px; background: var(--accent); }
  li span { font-size: var(--fs-sm); color: var(--muted); }

  @media (max-width: 760px) {
    ul, .decisions, .system { grid-template-columns: repeat(auto-fill, minmax(min(100%, 142px), 1fr)); }
    li { min-height: 96px; }
    h3 span { display: block; margin: 2px 0 0; }
  }
  @media (forced-colors: active) { li:has([aria-current='page']) { outline: 2px solid Highlight; } }

  :global(::view-transition-group(stage)) { animation-duration: 0.5s; animation-timing-function: var(--ease); }
  :global(::view-transition-old(root)), :global(::view-transition-new(root)) { animation-duration: 0.28s; }
</style>
