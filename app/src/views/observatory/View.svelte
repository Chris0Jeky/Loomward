<script module lang="ts">
  export const meta = { title: 'Observatory', order: 45, group: 'system', hint: 'Live gauges for this computer' };
</script>

<script lang="ts">
  // Lane L10: the orbitable sunburst plus resource instruments. Telemetry is polled from
  // `telemetry.snapshot` (one call in flight, backoff after a failure, resume on success or on a new
  // session epoch); the mock serves synthetic samples and they are labelled as such. Every scale comes
  // from the sample: disks by their own labels, VRAM against the adapter's total, disk I/O auto-ranged.
  import { onMount, untrack } from 'svelte';
  import { session } from '../../lib/stores/session.svelte';
  import { theme } from '../../lib/stores/theme.svelte';
  import { formatBytes } from '../../lib/format/bytes';
  import { formatCount } from '../../lib/format/time';
  import { LoomwardError } from '../../lib/transport/client';
  import VisibleName from '../../lib/ui/VisibleName.svelte';
  import type { DatasetClass } from '../../lib/contracts.gen';
  import type { TelemetrySample } from '../../lib/contracts.gen';
  import type { NodeInfo } from '../../../viz/types.js';
  import { createSunburst } from '../../../viz/sunburst.js';
  import { createGauge, type GaugeTheme } from '../../../viz/gauges.js';
  import Inspector from '../atlas/Inspector.svelte';
  import RegionList from '../atlas/RegionList.svelte';
  import { SliceNav, announceSlice, canvasLabel, deniedBelow, describeNode, formatApprox, pathTo, readPalette, type SliceKey } from '../atlas/shared.svelte';
  import { Say } from '../../lib/ui/say.svelte';
  import LoadError from '../atlas/LoadError.svelte';
  import { Poller } from './poller';
  import { byteCount, uniqueLabels, vramGiB, vramLabel } from './telemetry';
  import ProcessStrip from './ProcessStrip.svelte';
  import Trends from './Trends.svelte';
  import { ObservatoryFeed, type ProcessReading } from './feed';
  import type { ProcessLens } from './processes';

  const nav = new SliceNav({ depth: 4, maxNodes: 2500, minShare: 0 });
  const reducedMQ = matchMedia('(prefers-reduced-motion: reduce)');

  let canvas = $state<HTMLCanvasElement>();
  let sb: ReturnType<typeof createSunburst> | null = null;
  let palette = $state(readPalette());
  let hovered = $state<NodeInfo | null>(null);
  let selected = $state<NodeInfo | null>(null);
  const say = new Say();
  let shownKey: SliceKey | null = null; // what the last "Showing ..." announced: a refetch of the same view stays silent
  const shown = $derived(hovered ?? selected);
  const provisional = $derived(nav.slice?.aggregate_state === 'provisional_live');
  const denied = $derived(deniedBelow(nav.slice));
  const pathNames = $derived(shown ? pathTo(shown, nav.slice, nav.trail.map((c) => c.name)) : []);

  // --- telemetry ---------------------------------------------------------------------------
  type TelState = 'waiting' | 'live' | 'unavailable';
  let tel = $state<TelemetrySample | null>(null);
  let telState = $state<TelState>('waiting');
  let telClass = $state<DatasetClass | null>(null);
  let telNote = $state('');
  let ioScale = $state(100); // MB/s; auto-ranged from recent samples
  const gaugeEls: Record<'cpu' | 'gpu' | 'vram' | 'io', HTMLCanvasElement | undefined> = $state({ cpu: undefined, gpu: undefined, vram: undefined, io: undefined });
  let gauges: Record<string, ReturnType<typeof createGauge>> = {};
  const sparks = new Map<string, ReturnType<typeof createGauge>>();
  const recentIo: number[] = [];
  let diskKeys = $state<string[]>([]); // unique per disk even when the engine repeats a label
  const lastRate = new Map<string, number | null>(); // a new disk's canvas mounts after its first sample: replay it
  let poller: Poller<Awaited<ReturnType<ObservatoryFeed['read']>>> | null = null;
  let feed: ObservatoryFeed | null = null;
  let processLens = $state<ProcessLens>('cpu_desc');
  let processReading = $state<ProcessReading | null>(null);
  const processesAvailable = $derived(session.info?.capabilities.observation.process_observation === true);
  let paused = $state(false); // WCAG 2.2.2: the 1 s polling can be paused

  function gaugeTheme(): GaugeTheme {
    const cs = getComputedStyle(document.documentElement);
    const t = (k: string) => cs.getPropertyValue(k).trim();
    const num = t('--num-font') || t('--font-ui');
    return { track: t('--gauge-track'), value: t('--gauge-value'), glow: t('--gauge-glow'), text: t('--text'), dim: t('--muted'), unknown: t('--unknown'), fontNum: `500 19px ${num}`, fontSmall: `400 10.5px ${num}` };
  }
  const frac = (f: number | null | undefined) => (typeof f === 'number' ? f * 100 : null);
  const num = byteCount;
  const mbps = (v: number | null) => (v === null ? 'unknown' : `${(v / 1e6).toFixed(v >= 1e8 ? 0 : 1)} MB/s`);
  const rateOf = (d: { read_bytes_per_s: number | null; write_bytes_per_s: number | null }) =>
    d.read_bytes_per_s === null || d.write_bytes_per_s === null ? null : d.read_bytes_per_s + d.write_bytes_per_s;
  /** The smallest step that clears the recent peak; it only shrinks when the peak falls far below it. */
  const STEPS = [10, 25, 50, 100, 250, 500, 1000, 2500, 5000, 10000, 25000, 50000];
  function rangeFor(peak: number, current: number): number {
    const want = STEPS.find((s) => s >= peak * 1.1) ?? STEPS[STEPS.length - 1]!;
    return want > current || peak < current / 4 ? want : current;
  }

  function apply(s: TelemetrySample) {
    tel = s;
    const gpu = s.gpu?.adapters[0];
    gauges.cpu?.push(frac(s.system?.cpu.busy_fraction));
    gauges.gpu?.push(frac(gpu?.engine_busy_fraction));
    const vram = vramGiB(gpu?.dedicated_used_bytes, gpu?.dedicated_total_bytes);
    if (vram.totalGiB !== null) gauges.vram?.setRange(0, vram.totalGiB);
    gauges.vram?.push(vram.value); // no total (or a total of 0), no scale: unknown
    const disks = s.disks?.disks ?? [];
    const rates = disks.map(rateOf);
    const sum = rates.length && rates.every((r) => r !== null) ? (rates as number[]).reduce((a, b) => a + b, 0) / 1e6 : null;
    if (sum !== null) {
      recentIo.push(sum); if (recentIo.length > 30) recentIo.shift();
      ioScale = rangeFor(Math.max(...recentIo), ioScale);
      gauges.io?.setRange(0, ioScale);
    }
    gauges.io?.push(sum);
    diskKeys = uniqueLabels(disks.map((d) => d.disk_label));
    lastRate.clear();
    diskKeys.forEach((k, i) => { const r = rates[i] ?? null, mb = r === null ? null : r / 1e6; lastRate.set(k, mb); sparks.get(k)?.push(mb); });
  }

  function fail(e: unknown) {
    telState = 'unavailable';
    telNote = e instanceof LoomwardError ? e.message : session.handle(e);
    tel = null;
    processReading = { list: null, dataset: null, error: e instanceof LoomwardError ? e.code : 'unavailable', note: telNote, lens: processLens };
    // nothing stale stays drawn: every dial reads unknown and every trace starts again
    for (const g of Object.values(gauges)) g.push(null);
    for (const g of sparks.values()) g.clear();
    recentIo.length = 0;
    lastRate.clear();
  }

  /** Svelte action: a sparkline per disk, keyed by the disk's unique key (its label, marked when repeated). */
  function sparkline(node: HTMLCanvasElement, key: string) {
    const g = createGauge(node, { kind: 'spark', unit: 'MB/s', theme: gaugeTheme() });
    sparks.set(key, g);
    if (lastRate.has(key)) g.push(lastRate.get(key) ?? null);
    return { destroy() { g.destroy(); sparks.delete(key); } };
  }

  const memory = $derived.by(() => {
    const m = tel?.system?.memory;
    const total = num(m?.total_bytes), avail = num(m?.available_bytes);
    return { m, total, avail, inUse: total !== null && avail !== null ? total - avail : null };
  });

  onMount(() => {
    if (!canvas) return;
    const s = createSunburst(canvas, { palette, reducedMotion: () => reducedMQ.matches, format: formatApprox, label: canvasLabel });
    sb = s;
    const off = [
      s.on('hover', (e: { node: NodeInfo | null; viaKeyboard: boolean }) => { hovered = e.node; if (e.node && e.viaKeyboard) say.say(describeNode(e.node, denied)); }),
      s.on('select', (n: NodeInfo) => { selected = n; say.say(describeNode(n, denied)); }),
      s.on('drill', (n: NodeInfo) => { hovered = null; void nav.drill(n.id, n.name); }),
      s.on('back', () => {
        hovered = null;
        if (nav.trail.length < 2) say.say(`Already at the top: ${canvasLabel(nav.here?.name ?? '')}.`);
        void nav.back();
      }),
    ];
    const th = gaugeTheme();
    const fmtPct = (v: number) => v.toFixed(0);
    gauges = {
      cpu: createGauge(gaugeEls.cpu!, { kind: 'arc', unit: '%', min: 0, max: 100, theme: th, format: fmtPct }),
      gpu: createGauge(gaugeEls.gpu!, { kind: 'arc', unit: '%', min: 0, max: 100, theme: th, format: fmtPct }),
      vram: createGauge(gaugeEls.vram!, { kind: 'arc', unit: 'GiB', min: 0, max: 1, theme: th }),
      io: createGauge(gaugeEls.io!, { kind: 'arc', unit: 'MB/s', min: 0, max: ioScale, theme: th, format: (v) => (v >= 1000 ? `${(v / 1000).toFixed(1)}k` : v.toFixed(0)) }),
    };
    const p = new Poller({
      call: async () => {
        const c = session.client;
        if (!c) throw new Error('no session');
        feed = feed?.forSession(c, processesAvailable, session.epoch) ?? new ObservatoryFeed(c, processesAvailable, Date.now, session.epoch);
        return feed.read(processLens);
      },
      onSample: ({ result, meta, processes }) => {
        telClass = meta.dataset_class; telState = 'live'; telNote = ''; apply(result);
        if (processes) processReading = processes;
        else if (!processesAvailable) processReading = { list: null, dataset: null, error: 'capability_unavailable', note: '', lens: processLens };
      },
      onError: (e) => fail(e),
      intervalMs: 1000,
      backoffMs: [2000, 4000, 8000, 15000, 30000],
      isHidden: () => document.hidden,
    });
    poller = p;
    p.start();
    return () => {
      p.stop(); poller = null;
      feed?.close(); feed = null;
      off.forEach((f) => f());
      s.destroy(); sb = null;
      Object.values(gauges).forEach((g) => g.destroy());
    };
  });

  // Stale data reads the slice again, in the folder on show. Telemetry is not made stale by tree or root events, so the
  // sample stays and the poller is left alone: only another connection drops the one and kicks the other (below).
  let sampled = session.connectionEpoch;
  $effect(() => {
    void session.epoch;
    untrack(() => { if (sampled !== session.connectionEpoch) { sampled = session.connectionEpoch; tel = null; } });
    if (session.client) untrack(() => void nav.refresh());
  });
  $effect(() => {
    if (session.state === 'connected') untrack(() => poller?.kick());
  });
  $effect(() => {
    const s = nav.slice;
    if (!sb) return;
    const b = sb;
    if (!s) { untrack(() => { b.clear(); hovered = null; selected = null; shownKey = null; }); return; }
    untrack(() => {
      b.setSlice(s);
      hovered = null;
      selected = selected ? b.info(selected.id) : null; // the old info is from the previous slice
      const a = announceSlice(shownKey, s, nav.here?.name ?? '');
      shownKey = a.key;
      if (a.text) say.say(a.text);
    });
  });
  $effect(() => {
    void theme.current;
    const p = readPalette();
    palette = p;
    untrack(() => {
      sb?.setTheme(p);
      const th = gaugeTheme();
      Object.values(gauges).forEach((g) => g.setTheme(th));
      sparks.forEach((g) => g.setTheme(th));
    });
  });

  function inspectById(id: string) {
    const n = sb?.info(id) ?? null;
    if (n) { selected = n; hovered = null; say.say(describeNode(n, denied)); }
  }

  function togglePause() {
    paused = !paused;
    if (paused) { poller?.stop(); feed?.close(); feed = null; } else poller?.start();
  }

  function changeProcessLens() { if (!paused) poller?.kick(); }

  function basisKey(e: KeyboardEvent) {
    if (!['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown'].includes(e.key)) return;
    e.preventDefault();
    const next = nav.basis === 'logical' ? 'allocated' : 'logical';
    void nav.setBasis(next);
    (e.currentTarget as HTMLElement).querySelector<HTMLButtonElement>(`[data-basis="${next}"]`)?.focus();
  }
</script>

<div class="top">
  <h1>Observatory</h1>
  <nav class="crumbs" aria-label="Location">
    <ol>
      {#each nav.trail as c, i (c.id)}
        <li><button type="button" class="crumb" aria-current={i === nav.trail.length - 1 ? 'location' : undefined} onclick={() => void nav.jump(i)}><VisibleName name={c.name} /></button></li>
      {/each}
    </ol>
  </nav>
  <div class="seg" role="radiogroup" aria-label="Size of an arc" tabindex="-1" onkeydown={basisKey}>
    <button type="button" role="radio" data-basis="logical" aria-checked={nav.basis === 'logical'} tabindex={nav.basis === 'logical' ? 0 : -1} onclick={() => void nav.setBasis('logical')}>Size</button>
    <button type="button" role="radio" data-basis="allocated" aria-checked={nav.basis === 'allocated'} tabindex={nav.basis === 'allocated' ? 0 : -1} onclick={() => void nav.setBasis('allocated')}>Size on disk</button>
  </div>
</div>

<LoadError {nav} />

<div class="stage">
  <section class="orbit" aria-label="Sunburst">
    <div class="well">
      <canvas
        bind:this={canvas}
        tabindex="0"
        aria-label="Your folders as rings: a wider arc takes more space. Drag to orbit. Arrow keys move between arcs, Enter opens one, Escape goes back, [ and ] rotate."
        onblur={() => say.clear()}
      ></canvas>
    </div>
    <p id="obs-live" class="sr-only" aria-live="polite">{say.text}</p>
    <p class="help">
      Drag to orbit · click an arc to open it · the centre goes back · <kbd>[ ]</kbd> rotate
      <button type="button" class="btn rot" onclick={() => sb?.rotateBy(-0.25)}>Rotate left</button><button type="button" class="btn rot" onclick={() => sb?.rotateBy(0.25)}>Rotate right</button>
      {#if nav.slice} · <span class="num">{formatCount(nav.slice.nodes.length)}</span> files and folders{#if provisional} · <span class="warn">still scanning: sizes may change</span>{/if}{/if}
    </p>
    <RegionList slice={nav.slice} onopen={(id, name) => void nav.drill(id, name)} oninspect={inspectById} />
  </section>

  <div class="side">
    <section class="resources" aria-labelledby="res-h">
      <div class="res-top">
        <h2 id="res-h">Resources</h2>
        <button type="button" class="btn rot" onclick={togglePause}>{paused ? 'Resume updates' : 'Pause updates'}</button>
        <p class="res-note">
          <span role="status">
            {#if paused}<span class="warn">Paused, showing the last sample</span>
            {:else if telState === 'unavailable'}<span class="warn">Telemetry unavailable, retrying</span>
            {:else if telState === 'waiting'}Waiting for a sample
            {:else}<span class="dot" aria-hidden="true"></span>{telClass === 'synthetic' ? 'Synthetic telemetry' : 'Observed telemetry'}{/if}
          </span>
          {#if telState === 'live' && tel}<span class="seq num" aria-hidden="true">· sample {tel.sample_seq}</span>{/if}
        </p>
      </div>
      {#if telState === 'unavailable'}<p class="muted small">{telNote} Nothing is shown in its place: every reading is unknown until a sample arrives.</p>{/if}
      <div class="gauges" class:off={telState === 'unavailable'}>
        <figure><figcaption>CPU</figcaption><!-- svelte-ignore a11y_no_interactive_element_to_noninteractive_role --><canvas bind:this={gaugeEls.cpu} role="img" aria-label={`CPU busy ${frac(tel?.system?.cpu.busy_fraction)?.toFixed(0) ?? 'unknown'} percent`}></canvas></figure>
        <figure><figcaption>GPU</figcaption><!-- svelte-ignore a11y_no_interactive_element_to_noninteractive_role --><canvas bind:this={gaugeEls.gpu} role="img" aria-label={`GPU busy ${frac(tel?.gpu?.adapters[0]?.engine_busy_fraction)?.toFixed(0) ?? 'unknown'} percent`}></canvas></figure>
        <figure><figcaption>VRAM</figcaption><!-- svelte-ignore a11y_no_interactive_element_to_noninteractive_role --><canvas bind:this={gaugeEls.vram} role="img" aria-label={vramLabel(tel?.gpu?.adapters[0]?.dedicated_used_bytes, tel?.gpu?.adapters[0]?.dedicated_total_bytes)}></canvas></figure>
        <figure><figcaption>Disk I/O <span class="scale num">0–{ioScale >= 1000 ? `${ioScale / 1000}k` : ioScale}</span></figcaption><!-- svelte-ignore a11y_no_interactive_element_to_noninteractive_role --><canvas bind:this={gaugeEls.io} role="img" aria-label={`Disk read plus write rate, scale 0 to ${ioScale} MB/s`}></canvas></figure>
      </div>
      <div class="disks">
        {#each tel?.disks?.disks ?? [] as d, i (diskKeys[i] ?? i)}
          <div class="disk">
            <span class="dl"><VisibleName name={diskKeys[i] ?? d.disk_label} /></span>
            <canvas use:sparkline={diskKeys[i] ?? String(i)} aria-hidden="true"></canvas>
            <span class="dv num">r {mbps(d.read_bytes_per_s)} · w {mbps(d.write_bytes_per_s)}</span>
          </div>
        {/each}
      </div>
      <dl class="mem">
        <div><dt>In use</dt><dd class="num">{memory.inUse === null ? 'unknown' : formatBytes(String(memory.inUse))}</dd></div>
        <div><dt>Available</dt><dd class="num">{formatBytes(memory.m?.available_bytes)}</dd></div>
        <div><dt>Total</dt><dd class="num">{formatBytes(memory.m?.total_bytes)}</dd></div>
        <div class="wide"><dt>Commit</dt><dd class="num">{formatBytes(memory.m?.commit_bytes)} of {formatBytes(memory.m?.commit_limit_bytes)}</dd></div>
      </dl>
      {#if memory.inUse !== null && memory.avail !== null}
        <div class="membar" role="img" aria-label={`Physical memory: ${formatBytes(String(memory.inUse))} in use, ${formatBytes(String(memory.avail))} available`}>
          <span style:flex-grow={memory.inUse} class="use"></span><span style:flex-grow={memory.avail} class="avail"></span>
        </div>
      {:else}
        <div class="membar unknown-bar" role="img" aria-label="Physical memory split unknown"><span>unknown</span></div>
      {/if}
      <p class="fine">Read-only. There is no memory cleaner, trim or kill control here, by design. Available already includes the standby cache.</p>
    </section>

    <ProcessStrip reading={processReading} {paused} bind:lens={processLens} onchange={changeProcessLens} />

    <Trends sample={tel} {paused} rows={processReading?.list?.rows ?? []} />

    <Inspector node={shown} status={hovered ? 'Hover' : selected ? 'Selected' : 'Nothing selected'} basis={nav.basis} {provisional} {palette} path={pathNames} />
  </div>
</div>

<style>
  .top { display: flex; align-items: baseline; gap: 12px 18px; flex-wrap: wrap; }
  h1 { margin: 0; }
  .crumbs { flex: 1 1 12rem; min-width: 0; }
  .crumbs ol { list-style: none; display: flex; flex-wrap: wrap; gap: 2px; margin: 0; padding: 0; }
  .crumbs li + li::before { content: '/'; margin: 0 8px; color: var(--faint); }
  .crumb { font: 500 0.95rem/1.3 var(--num-font); color: var(--muted); background: none; border: 0; padding: 2px; cursor: pointer; overflow-wrap: anywhere; text-align: left; }
  .crumb:hover { color: var(--text); }
  .crumb[aria-current='location'] { color: var(--text); cursor: default; }
  @media (forced-colors: active) {
    .crumb[aria-current='location'] { text-decoration: underline; text-underline-offset: 3px; }
    .seg button[aria-checked='true'] { forced-color-adjust: none; background: Highlight; color: HighlightText; }
  }
  .seg { display: inline-flex; padding: 2px; border: 1px solid var(--control-line); border-radius: 999px; }
  .seg button { font: inherit; font-size: 0.85rem; border: 0; background: none; color: var(--muted); padding: 4px 12px; border-radius: 999px; cursor: pointer; }
  .seg button[aria-checked='true'] { background: var(--raised); color: var(--text); box-shadow: inset 0 0 0 1px var(--control-line); }
  .warn { color: var(--warn); }
  .stage { display: grid; grid-template-columns: minmax(0, 1fr) minmax(300px, 380px); gap: 24px; margin-top: 12px; }
  .orbit { min-width: 0; }
  .well { position: relative; height: clamp(420px, 70vh, 720px); border-radius: var(--radius); background: radial-gradient(closest-side, var(--bg-weave), var(--cloth-ink)); box-shadow: 0 0 0 1px var(--line); overflow: hidden; }
  .well canvas { position: absolute; inset: 0; width: 100%; height: 100%; display: block; touch-action: none; }
  .well canvas:focus-visible { outline-offset: -2px; }
  .help { margin: 8px 0 0; font-size: 0.8rem; color: var(--faint); }
  kbd { font: 0.75rem var(--font-mono); padding: 0 4px; border: 1px solid var(--line-strong); border-radius: 3px; color: var(--muted); }
  .side { display: grid; gap: 22px; align-content: start; min-width: 0; }
  .res-top { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: baseline; gap: 10px; }
  .res-top h2 { margin: 0; }
  .res-note { margin: 0; font-size: 0.8rem; color: var(--muted); display: inline-flex; gap: 6px; align-items: center; }
  .seq { color: var(--faint); }
  .rot { font-size: 0.8rem; padding: 1px 10px; margin-left: 8px; }
  .scale { color: var(--faint); font-size: 0.72rem; }
  .unknown-bar { align-items: center; justify-content: center; height: 16px; font-size: 0.72rem; color: var(--unknown); border: 1px dashed var(--unknown); background: none; }
  .dot { width: 7px; height: 7px; border-radius: 50%; background: var(--gauge-value); }
  .gauges { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 4px; margin-top: 8px; }
  .gauges.off { opacity: 0.35; }
  figure { margin: 0; text-align: center; }
  figcaption { font-size: 0.78rem; color: var(--muted); }
  figure canvas { width: 100%; height: 86px; display: block; }
  .disks { display: grid; gap: 4px; margin: 10px 0; }
  .disk { display: grid; grid-template-columns: minmax(0, 6.5rem) minmax(60px, 1fr) auto; gap: 8px; align-items: center; }
  .dl { font-size: 0.8rem; color: var(--muted); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .disk canvas { width: 100%; height: 24px; display: block; }
  .dv { font-size: 0.75rem; color: var(--muted); text-align: right; white-space: nowrap; }
  .mem { display: grid; grid-template-columns: 1fr 1fr; gap: 3px 16px; margin: 6px 0; }
  .mem div { display: flex; justify-content: space-between; gap: 8px; font-size: 0.82rem; }
  .mem dt { color: var(--muted); }
  .mem dd { margin: 0; }
  .mem .wide { grid-column: 1 / -1; }
  .membar { display: flex; height: 10px; gap: 2px; border-radius: 1px; overflow: hidden; background: var(--raised); }
  .membar .use { background: var(--dye-2); }
  .membar .avail { background: var(--dye-1); opacity: 0.6; }
  .fine, .small { font-size: 0.78rem; color: var(--faint); margin-top: 8px; }
  @media (max-width: 1100px) { .stage { grid-template-columns: 1fr; } }
  @media (max-width: 760px) {
    .well { height: 380px; }
    .gauges { grid-template-columns: repeat(2, minmax(0, 1fr)); }
    .disk { grid-template-columns: minmax(0, 6.5rem) minmax(0, 1fr); }
    .dv { grid-column: 2; text-align: left; }
    .mem { grid-template-columns: 1fr; }
  }
</style>
