<script lang="ts">
  import { untrack } from 'svelte';
  import { Meaning } from '../stores/meaning.svelte';
  import { session } from '../stores/session.svelte';
  import MeaningThread from './MeaningThread.svelte';
  import type { Client } from '../transport/client';
  import type { MeaningThread as Thread } from '../contracts.gen';
  let { nodeId, meaning, parent }: { nodeId: string; meaning?: Thread; parent?: Meaning } = $props();
  const own = new Meaning();
  // Another node starts afresh. The same one, read again because the catalogue changed, keeps what it says until the answer.
  $effect(() => { void nodeId; return () => { asking = null; own.clear(); }; });
  $effect(() => {
    const id = nodeId, supplied = meaning, client = session.client, covered = parent?.covers(id);
    void session.epoch;
    untrack(() => { if (!supplied && !covered && client) void ask(client, id); else { asking = null; own.clear(); } });
  });
  /** Changes can come faster than answers: one that comes while this node is asked for is followed up once, after it. */
  let asking: { client: Client; connection: number; id: string; again: boolean } | null = null;
  async function ask(client: Client, id: string): Promise<void> {
    const connection = session.connectionEpoch;
    if (own.busy && asking?.client === client && asking.connection === connection && asking.id === id) { asking.again = true; return; }
    const mine = asking = { client, connection, id, again: false };
    await own.load(client, [id]);
    if (mine === asking && mine.again && !own.busy && session.client === client) void ask(client, id);
  }
</script>

{#if own.busy && !own.items[nodeId]}<p class="muted" role="status">Looking at what it is…</p>{/if}
{#if own.message}<p class="muted" role="status">{own.message}</p>{/if}
<MeaningThread meaning={meaning ?? own.items[nodeId]} />
