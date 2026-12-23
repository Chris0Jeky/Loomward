<script lang="ts">
  import type { GoneReport, NodeId } from '../../lib/contracts.gen';
  import { escapedName } from '../../lib/format/names';
  import { formatBytes } from '../../lib/format/bytes';
  import { formatCount } from '../../lib/format/time';
  import { theme } from '../../lib/stores/theme.svelte';
  import VisibleName from '../../lib/ui/VisibleName.svelte';
  import { boxes, fates, type Box, type Outlook, type Pieces, type Tile } from './model';
  import { Threads, type Dyes } from './threads';

  /** `all`: everything read is out, and every tile with it. `report` is the answer for `answered`. */
  let { plan, out, all, report, answered, press, own, name = 'Folders. Press one to pull it out.' }: {
    plan: Pieces; out: ReadonlySet<NodeId>; all: boolean; report: GoneReport | null; answered: readonly NodeId[]; press: (t: Tile) => void;
    /** What each folder comes to by itself, as far as it is known. */
    own?: ReadonlyMap<NodeId, Outlook | null>; name?: string;
  } = $props();

  let stage = $state<HTMLElement>(), canvas = $state<HTMLCanvasElement>();
  let size = $state({ w: 0, h: 0 });
  let threads: Threads | undefined;
  const narrow = $derived(size.w < 600);
  const places = $derived<Box[]>(boxes(plan.tiles, narrow ? 0 : 8, 4, size.w - (narrow ? 0 : 16), size.h * (narrow ? 0.72 : 0.74)).map((b) => {
    const gap = narrow ? 3 : 5;
    return { x: b.x + gap / 2, y: b.y + gap / 2, w: b.w - gap, h: b.h - gap };
  }));
  const gone = (t: Tile) => all || out.has(t.id);
  const havens = $derived((report?.kept ?? []).map((k) => {
    const at = plan.tiles.findIndex((t) => t.id === plan.tileOf.get(k.node_id));
    return { patch: at < 0 ? null : at, files: k.files };
  }));
  const keeps = $derived(new Set(havens.map((h) => h.patch)));
  const patches = $derived(plan.tiles.map((t, i) => {
    const at = answered.indexOf(t.id);
    const own = !report ? null : plan.whole.every((x) => answered.includes(x.id)) ? report.folders : at < 0 ? null : [report.folders[at]!];
    return { box: places[i] ?? { x: 0, y: 0, w: 0, h: 0 }, out: gone(t), fates: own && ((n: number) => fates(own, n)) };
  }));
  const falls = $derived(!!report?.folders.some((f) => f.only_here.files > 0));

  function dyes(): Dyes {
    const css = getComputedStyle(document.documentElement), v = (name: string) => css.getPropertyValue(name).trim();
    return { warp: v('--line'), cloth: v('--undyed'), danger: v('--danger'), accent: v('--accent'), unknown: v('--unknown') };
  }
  $effect(() => {
    if (!stage) return;
    const seen = new ResizeObserver(() => { size = { w: stage!.clientWidth, h: stage!.clientHeight }; });
    seen.observe(stage);
    return () => seen.disconnect();
  });
  $effect(() => {
    if (!canvas) return;
    threads = new Threads(canvas);
    return () => { threads?.destroy(); threads = undefined; };
  });
  let laid: Box[] | undefined;
  $effect(() => {
    void theme.current;
    const p = patches, h = havens;
    if (!threads || !size.w) return;
    if (laid === places) threads.set(p, h, dyes());
    else { laid = places; threads.lay(size.w, size.h, narrow ? 6 : 9, p, h, dyes()); }
  });
  const label = (t: Tile) => `${escapedName(t.name)}${t.within ? `, in ${escapedName(t.within)}` : ''}, ${t.files === null ? 'files not counted' : `${formatCount(t.files)} ${t.files === 1 ? 'file' : 'files'}`}, ${t.bytes === null ? 'size unknown' : formatBytes(t.bytes)}${own?.get(t.id) ? `, by itself ${own.get(t.id)!.text}` : ''}`;
</script>

<div class="stage" bind:this={stage} role="group" aria-label={name}>
  <canvas bind:this={canvas} aria-hidden="true"></canvas>
  {#each plan.tiles as t, i (t.id)}
    {@const b = places[i]}
    {#if b}
      <button type="button" class:keeps={keeps.has(i)} aria-pressed={gone(t)} aria-label={label(t)} title={t.within ? `${escapedName(t.within)} / ${escapedName(t.name)}` : undefined}
        style:left={`${b.x}px`} style:top={`${b.y}px`} style:width={`${b.w}px`} style:height={`${b.h}px`} onclick={() => press(t)}><span><b><VisibleName name={t.name} /></b>{#if own?.get(t.id)}<small class={own.get(t.id)!.tone}>{own.get(t.id)!.text}</small>{/if}</span></button>
    {/if}
  {/each}
  <p class:hide={falls}>{report?.verdict === 'nothing_lost' ? 'Nothing falls: every file with something in it has an equal one elsewhere.' : report?.verdict === 'not_known' ? 'Not all of it is known, so nothing is called safe.' : 'What exists only once falls down here.'}</p>
</div>

<style>
  .stage { position: relative; height: 100%; overflow: hidden; }
  canvas { position: absolute; inset: 0; width: 100%; height: 100%; }
  button {
    position: absolute; display: flex; align-items: flex-start; padding: 4px; overflow: hidden; text-align: left; font: inherit; font-size: 0.8rem; line-height: 1.2; color: var(--text);
    background: none; border: 1px solid transparent; border-radius: 3px; cursor: pointer; touch-action: manipulation;
  }
  button span { max-width: 100%; max-height: 100%; overflow: hidden; padding: 2px 4px; border-radius: 3px; background: color-mix(in srgb, var(--bg) 88%, transparent); }
  b { font-weight: inherit; }
  small { display: block; font-size: 0.74rem; color: var(--muted); }
  small.lost { color: var(--danger); }
  small.safe { color: var(--accent); }
  button:hover { border-color: var(--control-line); }
  button:focus-visible { outline-offset: -2px; }
  button[aria-pressed='true'] { border: 1px dashed var(--control-line); }
  button[aria-pressed='true'] b { color: var(--muted); text-decoration: line-through; text-decoration-color: var(--danger); }
  button.keeps { border: 1px solid var(--accent); }
  p { position: absolute; inset: auto 0 6px; margin: 0; padding: 0 12px; text-align: center; font-size: 0.82rem; color: var(--muted); pointer-events: none; }
  .hide { visibility: hidden; }
  @media (max-width: 760px) {
    button { padding: 2px 1px; font-size: 0.7rem; }
    button span { padding: 1px 3px; }
  }
  @media (forced-colors: active) {
    button { border-color: ButtonBorder; }
    button[aria-pressed='true'] { border-color: Highlight; }
  }
</style>
