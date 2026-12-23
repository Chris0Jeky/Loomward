<script module lang="ts">
  export const meta = { title: 'Folder map', order: 40, group: 'workspace', hint: 'What fills your drives, box by box' };
</script>

<script lang="ts">
  // Lane L10: the woven atlas over a bounded TreeSlice. Layout is client-side (app/viz).
  import { onMount, untrack } from 'svelte';
  import { session } from '../../lib/stores/session.svelte';
  import { theme } from '../../lib/stores/theme.svelte';
  import { formatCount } from '../../lib/format/time';
  import type { NodeInfo, ThreadToggles } from '../../../viz/types.js';
  import { createWovenTreemap, drawSwatch } from '../../../viz/woven-treemap.js';
  import Inspector from './Inspector.svelte';
  import { isHumanMeaning, Meaning, overlayMeaning } from '../../lib/stores/meaning.svelte';
  import MeaningThread from '../../lib/ui/MeaningThread.svelte';
  import RegionList from './RegionList.svelte';
  import { SliceNav, announceSlice, canvasLabel, deniedBelow, describeNode, describeSize, formatApprox, isDenied, pathTo, readPalette, type SliceKey } from './shared.svelte';
  import { driveSpeed, MARKS } from '../../lib/format/marks';
  import { Say } from '../../lib/ui/say.svelte';
  import LoadError from './LoadError.svelte';
  import VisibleName from '../../lib/ui/VisibleName.svelte';

  // 2,500 nodes is the P9 budget (docs/41 section 15); the renderer nests three levels and folds the rest.
  const nav = new SliceNav({ depth: 6, maxNodes: 2500, minShare: 0 });
  const reducedMQ = matchMedia('(prefers-reduced-motion: reduce)');

  let canvas = $state<HTMLCanvasElement>();
  let tm: ReturnType<typeof createWovenTreemap> | null = null;
  let palette = $state(readPalette());
  let hovered = $state<NodeInfo | null>(null);
  let selected = $state<NodeInfo | null>(null);
  const say = new Say();
  let tip = $state<{ x: number; y: number; name: string; sub: string } | null>(null);
  let show = $state<ThreadToggles>({ meaning: true, residency: true, permission: true });
  const meaning = new Meaning();
  let visibleIds = $state<string[]>([]);
  let meaningTextOpen = $state(false);
  const clothSlice = $derived(nav.slice ? overlayMeaning(nav.slice, meaning.items) : null);
  const human = $derived(new Map((nav.slice?.nodes ?? []).filter((n) => isHumanMeaning(n.threads.meaning)).map((n) => [n.node_id, n.threads.meaning])));
  const humanOf = (id: string) => human.get(id);
  const visibleNodes = $derived.by(() => {
    const ids = new Set(visibleIds);
    return clothSlice?.nodes.filter(n => ids.has(n.node_id)) ?? [];
  });
  // The state of each mark on this map, in a line of its own: colours by name, drives by speed, unread folders by name.
  const COLOURED = new Set(['labelled', 'suggested', 'mixed']);
  const labels = $derived([...new Set(visibleNodes.flatMap((n) => COLOURED.has(n.threads.meaning.state) && n.threads.meaning.label ? [n.threads.meaning.label] : []))].sort());
  const speeds = $derived.by(() => {
    const seen = new Set((nav.slice?.nodes ?? []).filter((n) => n.kind !== 'atlas').map((n) => n.threads.residency.tier));
    const known = [...seen].filter((t) => t !== null).sort((a, b) => a - b).map((t) => `${driveSpeed(t)} (tier ${t})`);
    return { known, missing: seen.has(null) };
  });
  const unread = $derived((nav.slice?.nodes ?? []).filter(isDenied));
  let revealed = false;
  let shownKey: SliceKey | null = null; // what the last "Showing ..." announced: a refetch of the same view stays silent
  let well = $state<HTMLDivElement>();

  const shown = $derived(hovered ?? selected);
  const provisional = $derived(nav.slice?.aggregate_state === 'provisional_live');
  const denied = $derived(deniedBelow(nav.slice));
  const pathNames = $derived(shown ? pathTo(shown, nav.slice, nav.trail.map((c) => c.name)) : []);

  onMount(() => {
    if (!canvas) return;
    const t = createWovenTreemap(canvas, { palette, reducedMotion: () => reducedMQ.matches, format: formatApprox, marks: 'loomward:atlas', label: canvasLabel });
    tm = t;
    const off = [
      t.on('hover', (e: { node: NodeInfo | null; clientX: number; clientY: number; viaKeyboard: boolean }) => {
        hovered = e.node;
        if (e.node && e.viaKeyboard) say.say(describeNode(e.node, denied));
        if (e.node && !e.viaKeyboard && well) {
          const r = well.getBoundingClientRect();
          tip = { x: e.clientX - r.left, y: e.clientY - r.top, name: e.node.name, sub: describeSize(e.node, denied) };
        } else tip = null;
      }),
      t.on('select', (n: NodeInfo) => { selected = n; say.say(describeNode(n, denied)); }),
      t.on('drill', (n: NodeInfo) => { hovered = null; tip = null; void nav.drill(n.id, n.name); }),
      t.on('back', () => {
        hovered = null;
        if (nav.trail.length < 2) say.say(`Already at the top: ${canvasLabel(nav.here?.name ?? '')}.`);
        void nav.back();
      }),
      t.on('resize', () => {
        const ids = t.visibleNodeIds;
        if (ids.join(',') === visibleIds.join(',')) return;
        visibleIds = ids;
        if (show.meaning && !nav.busy && session.client) meaning.loadSoon(session.client, ids);
      }),
      t.on('edge', (e: { dir: string; node: NodeInfo }) => say.say(`Nothing further ${e.dir}. Still on ${canvasLabel(e.node.name)}.`)),
    ];
    return () => { off.forEach((f) => f()); t.destroy(); tm = null; };
  });

  // (Re)start whenever the session starts or the engine says data may be stale.
  $effect(() => {
    void session.epoch;
    if (session.client) untrack(() => void nav.start());
  });

  // Hand every new slice to the renderer; the first one is woven in.
  $effect(() => {
    const s = clothSlice;
    if (!tm) return;
    const t = tm;
    if (!s) {
      // a failed load: drop the cloth so nothing stale stays drawn or clickable
      untrack(() => { t.clear(); hovered = null; selected = null; tip = null; shownKey = null; });
      return;
    }
    untrack(() => {
      t.setSlice(s);
      hovered = null;
      tip = null;
      if (!revealed) { revealed = true; t.reveal(); }
      // the selection follows the new slice: re-read it from the renderer (its old info is from the previous slice)
      selected = selected ? t.info(selected.id) : null;
      const a = announceSlice(shownKey, s, nav.here?.name ?? '');
      shownKey = a.key;
      if (a.text) say.say(a.text);
    });
  });

  $effect(() => {
    void theme.current;
    const p = readPalette();
    palette = p;
    untrack(() => tm?.setTheme(p));
  });
  $effect(() => {
    const slice = nav.slice, enabled = show.meaning, navigating = nav.busy, client = session.client;
    untrack(() => {
      visibleIds = tm?.visibleNodeIds ?? [];
      if (slice && enabled && !navigating && client) void meaning.load(client, visibleIds);
      else { meaning.clear(); if (!enabled) meaningTextOpen = false; }
    });
    return () => meaning.clear();
  });
  $effect(() => { tm?.setThreads({ ...show }); });
  $effect(() => { tm?.setBasis(nav.basis); });

  function dismissTip(e: KeyboardEvent) {
    if (e.key !== 'Escape' || !tip) return;
    tip = null;
    e.stopImmediatePropagation();
  }

  function inspectById(id: string) {
    const n = tm?.info(id) ?? null;
    if (!n) return;
    selected = n;
    hovered = null;
    say.say(describeNode(n, denied));
  }

  // Basis radiogroup: arrow keys move the choice.
  function basisKey(e: KeyboardEvent) {
    if (!['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown'].includes(e.key)) return;
    e.preventDefault();
    const next = nav.basis === 'logical' ? 'allocated' : 'logical';
    void nav.setBasis(next);
    (e.currentTarget as HTMLElement).querySelector<HTMLButtonElement>(`[data-basis="${next}"]`)?.focus();
  }

  // Legend swatches, drawn by the same renderer as the cloth.
  const legend = {
    meaning: [
      { label: 'Labelled, for example by you', threads: { meaning: { state: 'labelled', label: 'Projects' } } },
      { label: 'Loomward’s guess', threads: { meaning: { state: 'suggested', label: 'Projects' } } },
      { label: 'Several kinds in one folder', threads: { meaning: { state: 'mixed', label: 'Media' } } },
      { label: 'No label', threads: { meaning: { state: 'none', label: null } } },
      { label: 'Not looked at yet, or not known', threads: { meaning: { state: 'pending', label: null } } },
      { label: 'Guessing is not set up', threads: { meaning: { state: 'no_model', label: null } } },
      { label: 'Loomward looked, but was not sure', threads: { meaning: { state: 'abstained', label: null } } },
      { label: 'No guess is made: folders, some files', threads: { meaning: { state: 'not_eligible', label: null } } },
    ],
    residency: [
      { label: 'Fast drive (tier 0)', threads: { residency: { volume_id: 'v', tier: 0, tier_basis: 'declared' } } },
      { label: 'Slower drive (tier 1)', threads: { residency: { volume_id: 'v', tier: 1, tier_basis: 'declared' } } },
      { label: 'Slowest drive (tier 2 and up)', threads: { residency: { volume_id: 'v', tier: 2, tier_basis: 'declared' } } },
      { label: 'Only online, not on this computer', threads: { residency: { volume_id: 'v', tier: 0, tier_basis: 'declared' }, permission: { state: 'granted', reason: 'cloud_placeholder' } } },
      { label: 'Not known', threads: { residency: { volume_id: null, tier: null, tier_basis: 'unknown' } } },
    ],
    selvedge: [
      { label: 'Loomward was not allowed in', stitch: 'band' },
      { label: 'May be incomplete', stitch: 'running' },
      { label: 'Left out on purpose: private or protected', stitch: 'cross' },
      { label: 'You no longer let Loomward read it', stitch: 'double' },
      { label: 'Not known', stitch: 'dotted' },
    ],
  } as const;
  const base = { meaning: { state: 'none', label: null }, residency: { volume_id: null, tier: null, tier_basis: 'unknown' }, permission: { state: 'granted', reason: null } } as const;
  let swatches: HTMLCanvasElement[] = $state([]);
  let dyed: HTMLCanvasElement[] = $state([]);
  $effect(() => {
    const p = palette;
    const items = [
      ...legend.meaning.map((l) => ({ threads: { ...base, ...l.threads }, only: 'warp' as const })),
      ...legend.residency.map((l) => ({ threads: { ...base, ...l.threads }, only: 'weft' as const })),
      ...legend.selvedge.map((l) => ({ only: 'selvedge' as const, stitch: l.stitch })),
    ];
    items.forEach((o, i) => { const c = swatches[i]; if (c) drawSwatch(c, p, o as never); });
    labels.forEach((label, i) => { const c = dyed[i]; if (c) drawSwatch(c, p, { threads: { ...base, meaning: { state: 'labelled', label } }, only: 'warp' } as never); });
  });
</script>

<!-- WCAG 1.4.13: the hover tooltip can be dismissed without moving the pointer. On the canvas, Escape that dismisses a tooltip
     is spent on that: it does not also go back up a level (the canvas's own handler never sees it). -->
<svelte:window onkeydown={(e) => { if (e.key === 'Escape' && tip) tip = null; }} />

<div class="top">
  <h1>Folder map</h1>
  <nav class="crumbs" aria-label="Location">
    <ol>
      {#each nav.trail as c, i (c.id)}
        <li><button type="button" class="crumb" aria-current={i === nav.trail.length - 1 ? 'location' : undefined} onclick={() => void nav.jump(i)}><VisibleName name={c.name} /></button></li>
      {/each}
    </ol>
  </nav>
</div>

<p class="lede"><strong>See what fills your drives.</strong> Every box is a folder or a file, and a bigger box takes more space. Press a box to look inside. Looking changes nothing.</p>

<div class="bar">
  <span id="basis">Size of a box</span>
  <div class="seg" role="radiogroup" aria-labelledby="basis" aria-describedby="basis-means" tabindex="-1" onkeydown={basisKey}>
    <button type="button" role="radio" data-basis="logical" aria-checked={nav.basis === 'logical'} tabindex={nav.basis === 'logical' ? 0 : -1} onclick={() => void nav.setBasis('logical')}>Size</button>
    <button type="button" role="radio" data-basis="allocated" aria-checked={nav.basis === 'allocated'} tabindex={nav.basis === 'allocated' ? 0 : -1} onclick={() => void nav.setBasis('allocated')}>Size on disk</button>
  </div>
  <span id="basis-means">{nav.basis === 'logical' ? 'How much the files hold.' : 'The room they take on the drive, which can be more or less than their size.'}</span>
  <p class="status num" aria-live="polite">
    {#if nav.slice}
      {formatCount(nav.slice.nodes.length)} files and folders{#if nav.slice.truncated}, <span class="warn">and there are more</span>{/if}
      {#if provisional} · <span class="warn">still scanning: sizes may change</span>{/if}
      · {session.datasetClass === 'personal' ? 'your data' : session.datasetClass === 'synthetic' ? 'invented data' : 'data of unknown origin'}
    {:else if nav.busy}Loading{/if}
  </p>
</div>

<LoadError {nav} />
<fieldset class="marks">
  <legend class="sr-only">Marks on the boxes</legend>
  <div>
    <label><input type="checkbox" bind:checked={show.meaning} /><i class="sign meaning" aria-hidden="true"></i>{MARKS.meaning}</label>
    <p>Colour: a label you gave, or Loomward’s guess.</p>
    {#if show.meaning}<p class="now"><span role="status">{meaning.busy ? 'Looking at what things are.' : meaning.message}</span>{#if !meaning.busy && meaning.untaught}{' '}<a href="#/review">Label some files</a>{/if}</p>{/if}
  </div>
  <div>
    <label><input type="checkbox" bind:checked={show.residency} /><i class="sign residency" aria-hidden="true"></i>{MARKS.residency}</label>
    <p>Stripes: bright on a fast drive, dark on a slow one.</p>
    {#if show.residency && nav.slice}<p class="now">{#if speeds.known.length}Here: {speeds.known.join(', ')}.{/if}{#if speeds.missing}{speeds.known.length ? ' For some boxes it is not known.' : 'Not known yet.'}{' '}<a href="#/tiers">Say which drive is fast</a>{/if}</p>{/if}
  </div>
  <div>
    <label><input type="checkbox" bind:checked={show.permission} /><i class="sign permission" aria-hidden="true"></i>{MARKS.permission}</label>
    <p>Dashed edge: Loomward could not see all of it.</p>
    {#if show.permission && nav.slice}<p class="now">{#if unread.length}{unread.length === 1 ? 'Not allowed into the folder' : 'Not allowed into the folders'} {#each unread.slice(0, 3) as n, i (n.node_id)}{#if i > 0}{', '}{/if}<b>“<VisibleName name={n.name} />”</b>{/each}{#if unread.length > 3}{' '}and {nav.slice.truncated ? 'at least ' : ''}{formatCount(unread.length - 3)} more{/if}.{:else if nav.slice.nodes[0]?.coverage === 'complete'}Everything here was read.{:else}The last scan could not read everything here.{/if}</p>{/if}
  </div>
</fieldset>

<div class="stage">
  <section class="map" aria-label="Folder map">
    <div class="well" bind:this={well}>
      <canvas
        bind:this={canvas}
        tabindex="0"
        aria-label="Map of your folders: a bigger box takes more space. Arrow keys move between boxes, Enter opens one, Escape goes back."
        onblur={() => say.clear()}
        onkeydowncapture={dismissTip}
      ></canvas>
      {#if tip}
        <div class="tip" style:left={`${Math.min(tip.x + 16, (well?.clientWidth ?? 0) - 240)}px`} style:top={`${tip.y + 18}px`}>
          <b><VisibleName name={tip.name} /></b><span class="num">{tip.sub}</span>
        </div>
      {/if}
    </div>
    <p id="atlas-live" class="sr-only" aria-live="polite">{say.text}</p>
    <p class="help">Press a box to look inside · point at it for details · <kbd>Arrows</kbd> move · <kbd>Enter</kbd> opens · <kbd>Esc</kbd> goes back</p>
    {#if show.meaning && clothSlice}
      <details class="meaning-list" bind:open={meaningTextOpen}>
        <summary>What each box is, in words ({visibleIds.length})</summary>
        {#if meaningTextOpen}<ul aria-label="What each box is">
          {#each visibleNodes as n (n.node_id)}
            <li><b><VisibleName name={n.name} /></b><MeaningThread meaning={n.threads.meaning} /></li>
          {/each}
        </ul>{/if}
      </details>
    {/if}
    <RegionList slice={clothSlice} onopen={(id, name) => void nav.drill(id, name)} oninspect={inspectById} />
  </section>

  <Inspector meaning={shown ? humanOf(shown.id) ?? meaning.items[shown.id] : undefined} parent={meaning} node={shown} status={hovered ? 'Hover' : selected ? 'Selected' : 'Nothing selected'} basis={nav.basis} {provisional} {palette} path={pathNames} />
</div>

<section class="legend" aria-labelledby="threads-h">
  <h2 id="threads-h">What the marks mean</h2>
  <div class="groups">
    <div>
      <h3><i class="sign meaning" aria-hidden="true"></i>{MARKS.meaning}</h3>
      <p>Each label has a colour; with many labels, two can share one. A guess can be wrong: the stronger its colour, the higher Loomward ranked it. Nothing is done to your files because of a guess.</p>
      {#if show.meaning && labels.length}
        <p>Colours on this map now:</p>
        <ul class="labels">{#each labels as l, i (l)}<li><canvas bind:this={dyed[i]} aria-hidden="true"></canvas><VisibleName name={l} /></li>{/each}</ul>
      {/if}
      <p>How a box is drawn, by what is known:</p>
      <ul class="states">{#each legend.meaning as l, i (l.label)}<li><canvas bind:this={swatches[i]} aria-hidden="true"></canvas>{l.label}</li>{/each}</ul>
    </div>
    <div>
      <h3><i class="sign residency" aria-hidden="true"></i>{MARKS.residency}</h3>
      <p>The brighter the stripes, the faster the drive. You say which drive is fast on the <a href="#/tiers">Tiers page</a>: tier 0 is the fastest, and a higher number is slower. Press a box to see which drive it is on.</p>
      <ul class="states">{#each legend.residency as l, i (l.label)}<li><canvas bind:this={swatches[legend.meaning.length + i]} aria-hidden="true"></canvas>{l.label}</li>{/each}</ul>
    </div>
    <div>
      <h3><i class="sign permission" aria-hidden="true"></i>{MARKS.permission}</h3>
      <p>The edge is drawn once, around the outermost box it is true for; the boxes inside share it. No edge means all of it was read.</p>
      <ul class="states">{#each legend.selvedge as l, i (l.label)}<li><canvas bind:this={swatches[legend.meaning.length + legend.residency.length + i]} aria-hidden="true"></canvas>{l.label}</li>{/each}</ul>
    </div>
  </div>
  <p class="muted small">Three more things you may see: a box called “Not shown here” is space that is counted, but the map was too full to show what is in it. A box called “12 smaller” holds that many items too small to draw. Crossed lines mean the size on disk is not known. None of them is empty.</p>
</section>

<style>
  .top { display: flex; align-items: baseline; gap: 18px; flex-wrap: wrap; }
  h1 { margin: 0; }
  .crumbs ol { list-style: none; display: flex; flex-wrap: wrap; gap: 2px; margin: 0; padding: 0; }
  .crumbs li + li::before { content: '/'; margin: 0 8px; color: var(--faint); }
  .crumb { font: 400 1.05rem/1.3 var(--head-font); color: var(--muted); background: none; border: 0; padding: 2px; cursor: pointer; overflow-wrap: anywhere; text-align: left; }
  .crumb:hover { color: var(--text); }
  .crumb[aria-current='location'] { color: var(--text); cursor: default; }
  @media (forced-colors: active) {
    .crumb[aria-current='location'] { text-decoration: underline; text-underline-offset: 3px; }
    .seg button[aria-checked='true'] { forced-color-adjust: none; background: Highlight; color: HighlightText; }
  }
  .bar { display: flex; flex-wrap: wrap; align-items: center; gap: 10px 18px; margin: 12px 0; }
  .seg { display: inline-flex; padding: 2px; border: 1px solid var(--control-line); border-radius: 999px; }
  .seg button { font: inherit; font-size: 0.85rem; border: 0; background: none; color: var(--muted); padding: 4px 12px; border-radius: 999px; cursor: pointer; }
  .seg button[aria-checked='true'] { background: var(--raised); color: var(--text); box-shadow: inset 0 0 0 1px var(--control-line); }
  .top + .lede { margin: 6px 0 0; max-width: none; }
  .bar > span { font-size: 0.85rem; color: var(--muted); }
  .bar { column-gap: 12px; }
  .lede strong { color: var(--text); font-weight: 600; }
  .marks { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 8px 24px; margin: 0 0 14px; padding: 0; border: 0; font-size: 0.85rem; }
  .marks label { display: flex; align-items: center; gap: 8px; min-height: 24px; font-weight: 600; font-size: 0.92rem; cursor: pointer; }
  .marks input { accent-color: var(--accent); margin: 0; }
  .marks p { margin: 2px 0 0; color: var(--muted); overflow-wrap: anywhere; }
  .marks a, .groups a { display: inline-block; min-height: 24px; line-height: 24px; }
  .marks .now { min-height: 2lh; color: var(--text); }
  .status { margin: 0 0 0 auto; font-size: 0.85rem; color: var(--muted); }
  .warn { color: var(--warn); }
  .stage { display: grid; grid-template-columns: minmax(0, 1fr) minmax(260px, 340px); gap: 24px; }
  .map { min-width: 0; }
  .well { position: relative; height: clamp(380px, 62vh, 640px); border-radius: var(--radius); background: var(--cloth-ink); box-shadow: 0 0 0 1px var(--line); overflow: hidden; }
  canvas { display: block; }
  .well canvas { position: absolute; inset: 0; width: 100%; height: 100%; touch-action: none; }
  .well canvas:focus-visible { outline-offset: -2px; }
  .tip { position: absolute; z-index: 2; pointer-events: none; max-width: 260px; padding: 7px 10px; background: color-mix(in srgb, var(--surface) 94%, transparent); border: 1px solid var(--line-strong); border-radius: var(--radius); font-size: 0.82rem; box-shadow: 0 6px 14px -6px rgba(0, 0, 0, 0.7); }
  .tip b { display: block; overflow-wrap: anywhere; }
  .tip span { color: var(--muted); }
  .meaning-list { margin-top: 10px; font-size: 0.85rem; }
  .meaning-list summary { cursor: pointer; color: var(--muted); }
  .meaning-list ul { max-height: 280px; overflow: auto; padding-left: 1.4em; }
  .meaning-list li { padding: 8px 0; }
  .help { margin: 8px 0 0; font-size: 0.8rem; color: var(--faint); }
  kbd { font: 0.75rem var(--font-mono); padding: 0 4px; border: 1px solid var(--line-strong); border-radius: 3px; color: var(--muted); }
  .legend { margin-top: 24px; padding-top: 14px; border-top: 1px solid var(--line); }
  .groups { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 24px; }
  .groups h3 { display: flex; align-items: center; gap: 8px; font: 600 0.95rem var(--font-ui); margin: 0 0 5px; }
  .groups p { font-size: 0.84rem; color: var(--muted); margin: 0 0 8px; }
  .groups ul { list-style: none; margin: 0; padding: 0; display: flex; flex-wrap: wrap; gap: 6px 14px; }
  .groups .states { display: grid; }
  .groups .labels { margin-bottom: 10px; }
  .groups li { display: inline-flex; align-items: center; gap: 7px; font-size: 0.84rem; color: var(--muted); }
  .groups canvas { flex: none; width: 28px; height: 18px; border-radius: 1.5px; }
  .small { font-size: 0.82rem; margin-top: 10px; }
  @media (max-width: 1100px) { .stage { grid-template-columns: 1fr; } .groups { grid-template-columns: 1fr; gap: 14px; } }
  @media (max-width: 760px) { .well { height: 420px; } .status { margin-left: 0; } .marks { grid-template-columns: 1fr; } .marks p:has(+ .now) { display: none; } .marks .now { min-height: 0; } }
</style>
