<script lang="ts">
  import { untrack } from 'svelte';
  import { Meaning } from '../stores/meaning.svelte';
  import { session } from '../stores/session.svelte';
  import MeaningThread from './MeaningThread.svelte';
  import type { MeaningThread as Thread } from '../contracts.gen';
  let { nodeId, meaning, parent }: { nodeId: string; meaning?: Thread; parent?: Meaning } = $props();
  const own = new Meaning();
  // Another node starts afresh. The same one, read again because the catalogue changed, keeps what it says until the answer.
  $effect(() => { void nodeId; return () => own.clear(); });
  $effect(() => {
    const id = nodeId, supplied = meaning, client = session.client, covered = parent?.covers(id);
    void session.epoch;
    untrack(() => { if (!supplied && !covered && client) void own.load(client, [id]); else own.clear(); });
  });
</script>

{#if own.busy && !own.items[nodeId]}<p class="muted" role="status">Looking at what it is…</p>{/if}
{#if own.message}<p class="muted" role="status">{own.message}</p>{/if}
<MeaningThread meaning={meaning ?? own.items[nodeId]} />
