<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import type { Root } from '../contracts.gen';
  import { grantPicker as picker } from '../stores/grant.svelte';
  import { scans } from '../stores/scan.svelte';
  import { session } from '../stores/session.svelte';

  /** `roots`: what is on screen, or null before the first read. `reload` reads them again after the dialog closed. */
  let { roots, reload, label = 'Add a folder…' }: { roots: Root[] | null; reload: () => Promise<void>; label?: string } = $props();
  let button = $state<HTMLButtonElement>();

  untrack(() => picker.resume());
  onMount(() => () => picker.dismiss()); // a request still waiting for its reply finishes offscreen
  $effect(() => { const r = roots; if (r) untrack(() => picker.sync(r)); }); // only a new roots read speaks, never a change of the picker's own state

  /** The native picker exists only where the service says so; elsewhere the page says where folders are added. */
  const canPick = $derived(session.info?.features.grant_picker === true);
  const note = $derived(
    !session.info || canPick ? ''
    : session.info.adapter === 'http' ? 'Folders are added in the desktop app.'
    : session.info.dataset_class === 'synthetic' ? 'A synthetic session scans registered lab folders only; it cannot add a folder.'
    : 'This session has no folder picker.');

  /** What became of the reading that starts by itself: worded from the scan, so it never says more than happened. */
  const reading = $derived.by(() => {
    const id = picker.phase === 'granted' ? picker.rootId : null;
    if (!id) return '';
    if (scans.problems[id]) return `Reading did not start. ${scans.problems[id]}`;
    switch (scans.book[id]?.state) {
      case undefined: return '';
      case 'completed': return 'It has been read.';
      case 'failed': case 'cancelled': return 'Reading it stopped before the end.';
      default: return 'Reading its names, sizes and dates now.';
    }
  });

  /**
   * One native dialog at a time. The roots are read again afterwards. The button stays in the page (aria-disabled, never
   * disabled) so it keeps focus while the dialog is open; if focus was lost meanwhile it comes back, but it is never
   * pulled away from wherever the owner moved it.
   */
  async function add(): Promise<void> {
    if (picker.phase === 'waiting' || !roots) return;
    await picker.ask(roots.map((r) => r.root_id));
    await reload();
    await tick();
    const a = document.activeElement;
    if (!a || a === document.body || !a.isConnected) button?.focus();
  }
</script>

{#if canPick}
  <div class="add">
    <button class="btn primary" type="button" bind:this={button} aria-disabled={picker.phase === 'waiting' || !roots ? 'true' : undefined} onclick={() => void add()}>{label}</button>
    <p class="live" class:has={!!picker.text} role="status">{picker.text}{reading && ` ${reading}`}</p>
  </div>
{:else if note}<p class="note">{note}</p>{/if}

<style>
  .add { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 16px; margin-bottom: 12px; }
  .add .live { margin: 0; flex: 1 1 18rem; }
</style>
