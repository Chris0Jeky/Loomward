<script lang="ts">
  import { tick } from 'svelte';
  import type { CopyItem } from '../stores/copy.svelte';
  import type { Picked } from '../stores/restore.svelte';
  import { session } from '../stores/session.svelte';
  import { LoomwardError } from '../transport/client';
  import { escapedName } from '../format/names';
  import VisibleName from './VisibleName.svelte';

  /** One folder out of the catalogue. `what` names it in every control, so that several of these can share a page. */
  let { what, hint, roots, picked, disabled = false, onpick }: { what: string; hint: string; roots: CopyItem[]; picked: Picked | null; disabled?: boolean; onpick: (item: Picked) => void } = $props();
  const uid = $props.id();
  let open = $state(false);
  let trail = $state<CopyItem[]>([]);
  let folders = $state<CopyItem[]>([]);
  let cursor = $state<string | null>(null);
  let busy = $state(false);
  let problem = $state('');
  let budgetHit = $state(false);
  /** By name, unless the folder holds more entries than the catalogue sorts by name. */
  let sort = $state<'name_asc' | 'size_desc'>('name_asc');
  let toggle = $state<HTMLButtonElement>();
  let use = $state<HTMLButtonElement>();
  let generation = 0;
  const here = $derived(trail.at(-1));

  async function browse(next: CopyItem[], more = false): Promise<void> {
    const current = next.at(-1);
    if (!current || !session.client) return;
    const mine = ++generation;
    busy = true; problem = '';
    if (!more) { trail = next; folders = []; cursor = null; budgetHit = false; sort = 'name_asc'; }
    const client = session.client;
    const read = () => client.call('tree.children', { node_id: current.node_id, sort, basis: 'logical', limit: 100, cursor: more ? cursor : null });
    try {
      const { result } = await read().catch((e) => {
        if (mine !== generation || more || !(e instanceof LoomwardError) || e.detail?.reason !== 'sort_requires_index') throw e;
        sort = 'size_desc';
        return read();
      });
      if (mine !== generation) return;
      const dirs = result.items.filter((i) => i.kind === 'dir').map((i) => ({ node_id: i.node_id, name: i.name }));
      folders = more ? [...folders, ...dirs] : dirs;
      cursor = result.next_cursor; budgetHit = result.budget_hit;
    } catch (e) { if (mine === generation) problem = session.handle(e); }
    finally { if (mine === generation) busy = false; }
    if (!more && mine === generation) { await tick(); use?.focus(); }
  }
  /** Back to the list of folders; an answer that is still on its way is not for this list. */
  function close(): void { generation++; trail = []; folders = []; cursor = null; budgetHit = false; problem = ''; busy = false; }
  async function choose(): Promise<void> {
    if (!here) return;
    onpick({ node_id: here.node_id, name: here.name, inside: trail.slice(0, -1).map((part) => part.name) });
    close(); open = false;
    await tick(); toggle?.focus();
  }
</script>

<div class="pick" role="group" aria-labelledby={`${uid}-l`}>
  <h3 id={`${uid}-l`}>{what}</h3>
  <p class="muted small">{hint}</p>
  <div class="row">
    {#if picked}<span><strong><VisibleName name={picked.name} /></strong>{#if picked.inside?.length}{' '}<span class="muted">in {#each picked.inside as part, i (i)}{#if i}{' › '}{/if}<VisibleName name={part} />{/each}</span>{/if}</span>{:else}<span class="unknown">Nothing chosen yet</span>{/if}
    <button class="btn" type="button" bind:this={toggle} {disabled} aria-expanded={open && !disabled} aria-label={`${picked ? 'Change' : 'Choose'}: ${what}`} onclick={() => { open = !open; close(); }}>{picked ? 'Change' : 'Choose…'}</button>
  </div>
  {#if open && !disabled}
    <div class="box">
      {#if here}
        <nav class="row" aria-label={`Path: ${what}`}>
          <button class="btn" type="button" disabled={busy} aria-label={`All folders: ${what}`} onclick={close}>All</button>
          {#each trail as part, i (part.node_id)}<span aria-hidden="true">›</span><button class="btn" type="button" disabled={busy} aria-current={i === trail.length - 1 ? 'location' : undefined} aria-label={`Back to ${escapedName(part.name)}: ${what}`} onclick={() => void browse(trail.slice(0, i + 1))}><VisibleName name={part.name} /></button>{/each}
        </nav>
        <ul aria-label={`Folders in it: ${what}`} aria-busy={busy}>
          {#each folders as folder (folder.node_id)}<li><button class="btn" type="button" disabled={busy} aria-label={`Open ${escapedName(folder.name)}: ${what}`} onclick={() => void browse([...trail, folder])}><VisibleName name={folder.name} /></button></li>{/each}
        </ul>
        {#if !busy && !problem && !folders.length}<p class="muted">{cursor || budgetHit ? 'No folder among the entries read so far.' : 'No folders in it.'}</p>{/if}
        {#if cursor}<button class="btn" type="button" disabled={busy} aria-label={`More folders: ${what}`} onclick={() => void browse(trail, true)}>More</button>{/if}
        {#if sort === 'size_desc' && !problem}<p class="muted">This folder holds very many entries, so they are listed by size, the largest first.</p>{/if}
        {#if budgetHit}<p class="unknown">The listing was cut short; more folders may exist.</p>{/if}
        <button class="btn primary" type="button" bind:this={use} disabled={busy || !!problem} aria-label={`Use ${escapedName(here.name)}: ${what}`} onclick={() => void choose()}>Use this folder</button>
      {:else}
        <ul aria-label={`Folders Loomward can see: ${what}`}>
          {#each roots as root (root.node_id)}<li><button class="btn" type="button" disabled={busy} aria-label={`Open ${escapedName(root.name)}: ${what}`} onclick={() => void browse([root])}><VisibleName name={root.name} /></button></li>{/each}
        </ul>
        {#if !roots.length}<p class="muted">Loomward has not read any folder yet. <a href="#/explorer">Explorer</a> shows how to add one.</p>{/if}
      {/if}
      {#if problem}<p class="bad" role="alert">{problem}</p>{/if}
    </div>
  {/if}
</div>

<style>
  .pick + :global(.pick) { margin-top: var(--sp-4); }
  h3 { font-size: 1rem; margin-bottom: 2px; }
  .small { margin-bottom: var(--sp-2); max-width: var(--measure); }
  .row { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2) var(--sp-3); overflow-wrap: anywhere; }
  .box { margin-top: var(--sp-2); padding: var(--sp-3); border: 1px solid var(--line); border-radius: var(--radius); background: var(--bg); }
  .box ul { list-style: none; margin: var(--sp-3) 0; padding: 0; display: flex; flex-wrap: wrap; gap: var(--sp-2); }
</style>
