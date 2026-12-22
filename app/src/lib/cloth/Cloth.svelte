<script lang="ts">
  import { theme } from '../stores/theme.svelte';
  import { drawStill, FellLine, type Cloth, type Threads } from './fell';

  // Decoration: whatever it shows is said in words beside it, so it is hidden from assistive technology.
  let { used, tier, tight = false, large = false }: { used: number | null; tier: number | null; tight?: boolean; large?: boolean } = $props();
  let canvas = $state<HTMLCanvasElement>();
  let line: FellLine | undefined;

  function threads(): Threads {
    const css = getComputedStyle(document.documentElement);
    const v = (name: string) => css.getPropertyValue(name).trim();
    return {
      ground: v('--cloth-ink'), across: v('--undyed'), unknown: v('--unknown'), edge: v(tight ? '--danger' : '--accent'),
      down: tier === null ? null : v(['--weft-hot', '--weft-warm', '--weft-cold'][Math.min(Math.max(tier, 0), 2)]!), // as weftOf in app/viz/colour.js
    };
  }
  function still(c: Cloth): void {
    const box = canvas!.getBoundingClientRect();
    if (!box.width) return;
    const dpr = Math.min(devicePixelRatio || 1, 2);
    canvas!.width = Math.round(box.width * dpr); canvas!.height = Math.round(box.height * dpr);
    const g = canvas!.getContext('2d')!;
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    drawStill(g, box.width, box.height, 5, c);
  }
  $effect(() => {
    if (!large || !canvas) return;
    line = new FellLine(canvas);
    return () => { line?.destroy(); line = undefined; };
  });
  $effect(() => {
    void theme.current;
    if (!canvas) return;
    const c: Cloth = { used, threads: threads() };
    if (line) line.set(c); else still(c);
    const seen = new ResizeObserver(() => (line ? line.resize() : still(c)));
    seen.observe(canvas);
    return () => seen.disconnect();
  });
  const at = (e: PointerEvent): [number, number] => { const b = canvas!.getBoundingClientRect(); return [e.clientX - b.left, e.clientY - b.top]; };
</script>

<!-- The pointer only moves the light and plucks threads; there is nothing here to operate. -->
<canvas bind:this={canvas} class:large aria-hidden="true"></canvas>
<svelte:window onpointermove={large ? (e) => { const [x, y] = at(e); if (x >= 0 && y >= 0 && y <= canvas!.clientHeight) line?.touch(x, y); else line?.leave(); } : undefined} />

<style>
  canvas { display: block; width: 100%; height: 100%; }
</style>
