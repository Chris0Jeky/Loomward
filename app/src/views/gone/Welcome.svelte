<script lang="ts">
  import type { NodeId, Root } from '../../lib/contracts.gen';
  import { formatBytes } from '../../lib/format/bytes';
  import { formatCount } from '../../lib/format/time';
  import AddFolder from '../../lib/ui/AddFolder.svelte';
  import { EXAMPLE, EXAMPLE_COPY, EXAMPLE_FIRST, exampleAnswer } from './example';
  import { outlook, verdict } from './model';
  import Stage from './Stage.svelte';

  /** The first screen: what the app is for, shown on invented folders until there is a real one. */
  let { roots, reload, first = false }: { roots: Root[] | null; reload: () => Promise<void>; first?: boolean } = $props();
  let pressed = $state<NodeId | null>();
  const id = $derived(pressed === undefined ? (first ? EXAMPLE_COPY : EXAMPLE_FIRST) : pressed);
  const report = $derived(id ? exampleAnswer(id) : null);
  const said = $derived(report && verdict(report));
  const tile = $derived(EXAMPLE.tiles.find((t) => t.id === id));
  const own = new Map(EXAMPLE.tiles.map((t) => [t.id, outlook(exampleAnswer(t.id))]));
</script>

<div class="welcome">
  <div class="words">
    {#if first}<h2>Is your disk full?</h2>
    <p>Choose a folder, such as Pictures or Downloads. Loomward shows what takes the room and what could go to another drive, and you move it yourself.</p>
    {:else}<h2>What would you lose if a folder were gone?</h2>
    <p>Choose a folder. Loomward finds the files in it that exist only once, and the ones that have an equal copy.</p>{/if}
    <AddFolder {roots} {reload} label="Choose a folder…" />
    <p class="muted">It only reads. Nothing is moved, changed or deleted, and nothing leaves this PC. It starts with names, sizes and dates, and opens files only when you ask it to compare them.</p>
  </div>
  <figure>
    <figcaption><strong>Made-up example</strong> <span role="status">{#if !tile || !report || !said}Press a folder to pull it out.{:else if !first}Without {tile.name}, {said.before}<em class={said.tone}>{said.strong}</em>.{:else}{tile.name} takes {formatBytes(tile.bytes)}. {#if said.tone === 'safe'}Without it you would lose <em class="safe">nothing</em>: every file in it has an equal copy elsewhere.{:else}Without it you would lose <em class="lost">{formatCount(report.folders[0]!.only_here.files)} files</em>: they exist only there.{/if}{/if}</span></figcaption>
    <div class="picture"><Stage plan={EXAMPLE} out={new Set(id ? [id] : [])} all={false} {report} answered={id ? [id] : []} {own} name="Example with invented folders. Press one to pull it out." press={(t) => { pressed = id === t.id ? null : t.id; }} /></div>
    <p class="muted">These folders are invented. Press another one.</p>
  </figure>
</div>

<style>
  .welcome { display: grid; grid-template-columns: minmax(300px, 5fr) minmax(0, 6fr); gap: 24px clamp(24px, 4vw, 72px); align-items: center; }
  h2 { margin: 0; font-size: clamp(2rem, 1.2rem + 2.6vw, 3.6rem); line-height: 1.05; letter-spacing: -0.02em; text-wrap: balance; }
  .words p { margin: var(--sp-4) 0; max-width: 46ch; font-size: 1.08rem; }
  .words p.muted { font-size: 0.92rem; }
  figure { margin: 0; min-width: 0; }
  figcaption { min-height: 2.6em; margin-bottom: var(--sp-2); font-size: 1.2rem; }
  figcaption strong { margin-right: 6px; padding: 2px 8px; font-size: 0.8rem; vertical-align: 2px; border: 1px solid var(--control-line); border-radius: 999px; }
  figure > p { margin: var(--sp-2) 0 0; font-size: 0.85rem; }
  em { font-style: normal; font-weight: 600; }
  em.lost { color: var(--danger); }
  em.safe { color: var(--accent); }
  .picture { height: min(56vh, 480px); min-height: 340px; }
  @media (max-width: 900px) {
    .welcome { grid-template-columns: minmax(0, 1fr); }
    .picture { height: 360px; }
  }
</style>
