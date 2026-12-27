<script lang="ts">
  import { tick, untrack } from 'svelte';
  import { session } from './lib/stores/session.svelte';
  import { route } from './lib/stores/route.svelte';
  import { theme, THEMES, type Theme } from './lib/stores/theme.svelte';
  import { MARKS, FILES_SHOWN } from './lib/format/marks';
  import { views } from './views';
  import Spine from './lib/shell/Spine.svelte';
  import Unreachable from './lib/shell/Unreachable.svelte';
  import Overview from './lib/shell/Overview.svelte';
  import { volumes } from './lib/stores/volumes.svelte';
  import type { VolumeList } from './lib/contracts.gen';

  // Drives are read anew for a new connection. A scan bumps the epoch twice a second: then what is on screen stays, and is read again
  // behind it, at most every three seconds.
  let read = -1, later: ReturnType<typeof setTimeout> | undefined;
  $effect(() => {
    void session.epoch;
    if (session.state !== 'connected') return;
    untrack(() => {
      if (read !== session.connectionEpoch) { read = session.connectionEpoch; void volumes.refresh(); }
      else later ??= setTimeout(() => { later = undefined; if (session.state === 'connected') volumes.again(); }, 3000);
    });
  });
  $effect(() => session.listen((ev) => {
    if (ev.event === 'roots.changed') volumes.again(); // a new folder can bring a new drive
    if (ev.event === 'volumes.changed') volumes.changed((ev.data as unknown as VolumeList).volumes);
  }));

  const themeLabel: Record<Theme, string> = { 'woven-atlas': 'Warm', observatory: 'Cool' }; // a look, not a page: the names of the themes read like places
  const modeLabel = { mock: 'Trial page, all made up', http: 'In your browser, on this PC only', tauri: 'Desktop app', none: 'No link to Loomward' };
  const connLabel = { connecting: 'Waiting for an answer', connected: 'Ready', unavailable: 'No answer' };

  const current = $derived(views.find((v) => v.name === route.name));
  const Current = $derived(current?.component);

  $effect(() => {
    if (!route.name && views[0]) location.replace(`#/${views[0].name}`);
  });
  // A route change moves focus to the new view's heading, so keyboard and screen-reader users land in
  // the new content (the title change alone announces nothing). The first load and the default-route
  // redirect do not steal focus.
  let main = $state<HTMLElement>();
  let overview = $state<Overview>();
  let spine = $state<Spine>();
  let mastheadHeight = $state(74); // a view that starts under the status line leaves this much room for it, however it wraps
  let lastRoute = route.name;
  $effect(() => {
    const name = route.name;
    const was = lastRoute;
    lastRoute = name;
    if (!was || !name || was === name) return;
    void tick().then(land);
  });
  // The engine is back: whoever was on the way back to it (Unreachable.svelte) lands on the view, not on a button that is gone.
  let wasConnected = session.state === 'connected';
  $effect.pre(() => {
    const connected = session.state === 'connected';
    if (connected && !wasConnected && main?.contains(document.activeElement)) void tick().then(land);
    wasConnected = connected;
  });
  // The new view starts at its top, whatever the last one was scrolled to. Where the chrome above it would fill the
  // screen (high zoom), its own top is the start. The focus itself must not scroll.
  function land(): void {
    if (!main) return;
    const top = main.getBoundingClientRect().top + window.scrollY;
    window.scrollTo(0, top > window.innerHeight / 2 ? top : 0);
    const h = main.querySelector('h1');
    if (!h) return;
    h.tabIndex = -1;
    h.focus({ preventScroll: true });
    if (h.getBoundingClientRect().bottom > window.innerHeight) h.scrollIntoView(); // large text in a short window pushes it below
  }
  $effect(() => {
    document.title = `${current?.title ?? 'Loomward'} · Loomward`;
  });
</script>

<a class="skip" href="#main" onclick={(e) => { e.preventDefault(); document.getElementById('main')?.focus(); }}>Skip to content</a>

<Spine bind:this={spine} onstay={land} />
<Overview bind:this={overview} page={() => main} onstay={land} onopen={() => spine?.fold()} />

<div class="page" class:bleed={session.state === 'connected' && current?.bleed} style:--masthead={`${mastheadHeight}px`}>
<header class="masthead" bind:offsetHeight={mastheadHeight}>
  <button type="button" class="wordmark" aria-haspopup="dialog" aria-label="Loomward, all views" title="All views (M)" disabled={session.state !== 'connected'} onclick={() => overview?.open()}>Loomward <i aria-hidden="true"></i></button>

  <!-- role=status on the wrapper, not the list: it would replace the list semantics -->
  <div role="status" aria-label="Session status">
    <ul class="status">
      <li class="chip dataset" data-class={session.datasetClass ?? 'unknown'}>
        Files shown: <strong>{FILES_SHOWN[session.datasetClass ?? 'unknown']}</strong>
      </li>
      <li class="chip sim" title="Loomward never moves or deletes your files. Besides its own records it writes only what you ask for: a copy, or a report you save.">
        <strong>Moves and deletes none of your files</strong> · stops no program
      </li>
      <li class="chip mode" data-mode={session.mode}>{modeLabel[session.mode]}</li>
      <li class="chip conn" data-state={session.state}>{connLabel[session.state]}</li>
    </ul>
  </div>

  <div class="themes" role="group" aria-labelledby="look">
    <span id="look">Colours</span>
    {#each THEMES as t (t)}
      <button class="btn" type="button" aria-pressed={theme.current === t} onclick={() => theme.set(t)}>{themeLabel[t]}</button>
    {/each}
  </div>
</header>

  <main id="main" tabindex="-1" bind:this={main}>
    {#if session.state === 'connected'}
      {#if Current}
        {#key session.info?.session_started_at}
          <Current />
        {/key}
      {:else}
        <section class="panel">
          <h1>No such view</h1>
          <p class="muted">There is no view called <code>{route.name}</code>.</p>
        </section>
      {/if}
    {:else if session.reason || session.state === 'unavailable'}
      <Unreachable />
    {:else}
      <section class="panel" role="alert"><h1>Connecting</h1><p class="muted">Waiting for the engine to answer.</p></section>
    {/if}
  </main>

<footer class="legend" aria-label="What the marks mean">
  <span class="legend-title">Three marks</span>
  <span class="thread"><i class="sign meaning"></i><em>{MARKS.meaning}</em> · your label, or a guess</span>
  <span class="thread"><i class="sign residency"></i><em>{MARKS.residency}</em> · which drive, fast or slow</span>
  <span class="thread"><i class="sign permission"></i><em>{MARKS.permission}</em> · a dashed edge</span>
</footer>
</div>

<style>
  .skip { position: absolute; left: -999px; top: 0; background: var(--accent); color: var(--accent-ink); padding: 8px 12px; z-index: 30; } /* above the navigation */
  .skip:focus { left: 8px; top: 8px; }

  /* Room for the navigation: a column on the left, a bar at the bottom on a phone (lib/shell/Spine.svelte). */
  .page { margin-left: var(--spine); }
  .masthead { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 14px; padding: 16px var(--gutter) 0; max-width: 1560px; }
  .wordmark { display: inline-flex; align-items: center; gap: 10px; padding: 2px 0; color: var(--text); background: none; border: 0; cursor: pointer; margin-right: auto; font-family: var(--head-font); font-size: 1.35rem; font-weight: var(--head-weight); letter-spacing: var(--head-tracking); }

  /* nine small tiles: the way to all views */
  .wordmark:disabled { cursor: default; }
  .wordmark:disabled i { visibility: hidden; }
  .wordmark i { width: 15px; height: 15px; background: conic-gradient(from 90deg at 3px 3px, transparent 75%, currentColor 0) -3px -3px / 6px 6px; opacity: 0.65; transition: opacity var(--dur) var(--ease), transform var(--dur) var(--ease); }
  .wordmark:hover i { opacity: 1; color: var(--accent); transform: scale(1.12); }

  /* One quiet line of facts. Each has a mark of its own shape: hollow is a limit, dotted is unknown, filled is a live state. */
  .status {
    display: flex; flex-wrap: wrap; gap: 2px 16px; list-style: none; margin: 0; padding: 6px 14px; font-size: 0.82rem;
    background: var(--glass); border: 1px solid var(--edge); border-radius: 18px; backdrop-filter: blur(10px);
  }
  .chip { color: var(--muted); }
  .chip strong { font-family: var(--num-font); font-weight: 600; color: var(--text); }
  .chip::before { content: ''; display: inline-block; width: 8px; height: 8px; margin-right: 7px; border: 1.5px solid var(--permission); border-radius: 50%; }
  .dataset::before { border-color: var(--residency); }
  .dataset[data-class='personal'], .dataset[data-class='personal'] strong, .mode[data-mode='mock'] { color: var(--warn); }
  .dataset[data-class='personal']::before, .mode[data-mode='mock']::before { border-color: var(--warn); }
  .dataset[data-class='unknown']::before { border-style: dotted; }
  .conn[data-state='connected']::before { background: var(--ok); border-color: var(--ok); }
  .conn[data-state='unavailable'] { color: var(--danger); }
  .conn[data-state='unavailable']::before { background: var(--danger); border-color: var(--danger); border-radius: 0; }

  .themes { display: flex; align-items: center; gap: 4px; }
  .themes span { margin-right: 4px; font-size: 0.82rem; color: var(--muted); }
  .themes .btn { padding: 4px 12px; font-size: 0.82rem; border-radius: 999px; }
  .bleed .masthead { position: absolute; z-index: 2; left: var(--spine); right: 0; max-width: none; }
  .bleed main { max-width: none; padding-top: 0; }
  main { min-width: 0; max-width: 1560px; padding: 22px var(--gutter) 40px; }
  /* the skip-link target takes focus: keyboard users get the focus ring (2.4.7); a pointer click gets none */
  main:focus:not(:focus-visible) { outline: none; }

  .legend {
    display: flex; flex-wrap: wrap; gap: 8px 22px; justify-content: center; padding: 14px var(--gutter) 24px;
    color: var(--muted); font-size: 0.82rem; border-top: 1px solid var(--line);
  }
  .legend-title { letter-spacing: 0.1em; text-transform: uppercase; }
  .thread { display: inline-flex; align-items: center; gap: 8px; }
  .thread em { font-style: normal; color: var(--text); }

  @media (max-width: 760px) {
    .page { margin-left: 0; padding-bottom: var(--bar); }
    .bleed .masthead { left: 0; }
    :global(html) { scroll-padding-bottom: calc(var(--bar) + 12px); }
    .masthead { padding-top: 12px; }
    .themes { margin-left: auto; }
    .masthead > div[role='status'] { order: 1; flex-basis: 100%; }
  }
  @media (max-width: 760px) and (max-height: 500px) {
    .page { padding-bottom: 0; }
    .page.bleed .masthead { position: static; }
    :global(html) { scroll-padding-bottom: 0; }
  }
</style>
