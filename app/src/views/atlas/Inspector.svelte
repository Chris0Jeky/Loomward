<script lang="ts">
  // Evidence for one node: sizes, counts and the three threads, with every unknown named.
  // Copy opens a separate preview; selecting a region never grants an effect.
  import { entryBytes, uncounted } from '../../lib/format/bytes';
  import { formatCount, formatTime } from '../../lib/format/time';
  import type { Basis, MeaningThread } from '../../lib/contracts.gen';
  import type { NodeInfo, Palette } from '../../../viz/types.js';
  import { drawSwatch, zeroCounts } from '../../../viz/woven-treemap.js';
  import { formatApprox, sizeUnknown } from './shared.svelte';
  import type { Meaning } from '../../lib/stores/meaning.svelte';
  import NodeMeaning from '../../lib/ui/NodeMeaning.svelte';
  import VisibleName from '../../lib/ui/VisibleName.svelte';
  import CopyTo from '../../lib/ui/CopyTo.svelte';
  import VolumeStatus from '../../lib/ui/VolumeStatus.svelte';

  interface Props {
    node: NodeInfo | null;
    meaning?: MeaningThread;
    parent?: Meaning;
    status: string;
    basis: Basis;
    provisional: boolean;
    palette: Palette;
    /** Every name from the top of the trail down to `node` (see pathTo). */
    path: string[];
  }
  let { node, meaning, parent, status, basis, provisional, palette, path }: Props = $props();

  let swatch = $state<HTMLCanvasElement>();
  $effect(() => {
    const n = node, p = palette;
    if (swatch && n?.src) drawSwatch(swatch, p, { threads: n.src.threads });
  });

  const PERM: Record<string, string> = {
    granted: 'Observed under the grant', partial: 'Partly observable', excluded: 'Excluded from observation', denied: 'Access denied', revoked: 'Grant revoked', unknown: 'Unknown',
  };
  const TIER = ['hot', 'warm', 'cold'];
  const human = (s: string | null | undefined) => (s ? s.replaceAll('_', ' ') : '');

  const z = $derived(node ? zeroCounts(node) : { denied: 0, unmeasured: 0, empty: 0 });
  const src = $derived(node?.src ?? null);
  // With some allocation unknown, the catalogue leaves allocated_bytes null but an allocated-basis
  // slice still carries the known subtotal in size_bytes: a lower bound, not nothing.
  const allocated = $derived(src ? src.allocated_bytes ?? (basis === 'allocated' ? src.size_bytes : null) : null);
  // The engine never established totals for this node: no count to call a lower bound.
  const untotalled = $derived(!!src && (src.files === null || src.dirs === null));
  // Left out by rule: its zeros mean that nothing was counted.
  const excluded = $derived(!!src && uncounted(src) && !src.files && !src.dirs);
  const denied = $derived(src?.coverage === 'denied' || src?.threads.permission.state === 'denied');
  const unknowns = $derived.by(() => {
    const out: string[] = [];
    if (!node) return out;
    if (node.synthetic === 'remainder') out.push('These bytes are counted by the parent but not listed in this slice. Open the parent to see them.');
    if (node.synthetic === 'fold') out.push(`${node.folded === null ? 'Some' : node.folded} items too small to draw at this scale${node.folded === null ? ' (the count is unknown)' : ''}; their bytes are kept in the total.`);
    if (src?.kind === 'other') out.push(`${formatCount(src.folded_count)} items folded by the engine into one node.`);
    if (denied) out.push('Access denied: contents, file count and size below here are unknown, not zero.');
    else if (src && untotalled) out.push(`Coverage is ${human(src.coverage)} and nothing was counted here: size and contents are unknown, not zero.`);
    else if (excluded) out.push('Excluded: nothing here was counted. That does not mean it is empty.');
    else if (src && src.coverage !== 'complete') out.push(`Coverage is ${human(src.coverage)}: counts are at least these.`);
    if (z.denied) out.push(`${z.denied} folder${z.denied > 1 ? 's' : ''} below here denied access: no area, no count.`);
    if (z.unmeasured) out.push(`${z.unmeasured} item${z.unmeasured > 1 ? 's' : ''} below here unmeasured.`);
    if (src && src.size_unknown_files > 0) out.push(`${formatCount(src.size_unknown_files)} file${src.size_unknown_files > 1 ? 's have' : ' has'} unknown allocation${basis === 'allocated' ? ' (hatched; counted as 0 under this basis)' : ''}.`);
    if (src && src.threads.residency.tier === null) out.push('Residency unknown: no tier thread is drawn.');
    if (src?.live || provisional) out.push('Provisional: these sums come from a running scan and may still change.');
    if (src && !src.modified_at && src.kind === 'file') out.push('Modification time not recorded.');
    return out;
  });
</script>

<!-- the heading names the panel once there is one; before that the panel has a plain name -->
<aside class="inspector" aria-label={node ? undefined : 'Inspector'} aria-labelledby={node ? 'insp-name' : undefined}>
  <div class="state"><span>Inspector</span><span class="chip">{status}</span></div>
  {#if !node}
    <p class="muted">Hover or move the keyboard cursor over the cloth to inspect a region.</p>
  {:else}
    <div class="head">
      {#if src}<canvas class="swatch" bind:this={swatch} aria-hidden="true"></canvas>{/if}
      <div>
        <h2 id="insp-name"><VisibleName name={node.name} /></h2>
        <p class="path">{#each path as part, i (i)}{#if i > 0} / {/if}<VisibleName name={part} />{/each}</p>
      </div>
    </div>

    {#if src}
      {#if ['file', 'dir', 'root'].includes(src.kind) && status === 'Selected'}<CopyTo items={[{ node_id: src.node_id, name: src.name }]} />{/if}
      <dl class="facts">
        <div><dt>Kind</dt><dd>{src.kind}{#if src.ext_family} · {src.ext_family}{/if}</dd></div>
        <div><dt>Logical</dt><dd class="num">{#if sizeUnknown({ ...src, size_bytes: src.logical_bytes }, false)}<span class="unknown">unknown</span>{:else}{entryBytes(src, src.logical_bytes)}{/if}</dd></div>
        <div><dt>Allocated</dt><dd class="num">{#if sizeUnknown({ ...src, size_bytes: allocated ?? '' }, true)}<span class="unknown">unknown</span>{:else}{src.size_unknown_files > 0 ? 'at least ' : ''}{entryBytes(src, allocated)}{/if}</dd></div>
        {#if src.kind !== 'file'}
          <div><dt>Contents</dt><dd class="num">{#if denied}<span class="unknown">access denied: unknown</span>{:else if untotalled}<span class="unknown">unknown</span>{:else if excluded}not counted{:else}{src.coverage === 'complete' ? '' : 'at least '}{formatCount(src.files)} files · {formatCount(src.dirs)} folders{/if}</dd></div>
        {/if}
        <div><dt>Modified</dt><dd>{formatTime(src.modified_at)}</dd></div>
      </dl>

      <dl class="channels">
        <div class="ch"><dt>Weft<small>meaning</small></dt><dd>
          <NodeMeaning nodeId={src.node_id} {meaning} {parent} />
        </dd></div>
        <div class="ch"><dt>Warp<small>residency</small></dt><dd>
          {#if src.threads.residency.tier === null}<span class="unknown">unknown</span>
          {:else}Tier {src.threads.residency.tier} · {TIER[Math.min(src.threads.residency.tier, 2)]}{#if src.threads.permission.reason === 'cloud_placeholder'} · online-only placeholder{/if}
            <span class="sub">{src.threads.residency.volume_id ?? 'volume unknown'} · {human(src.threads.residency.tier_basis)}</span>{/if}
          <VolumeStatus id={src.threads.residency.volume_id} />
        </dd></div>
        <div class="ch"><dt>Selvedge<small>permission</small></dt><dd>
          {PERM[src.threads.permission.state] ?? src.threads.permission.state}
          {#if src.threads.permission.reason}<span class="sub">{human(src.threads.permission.reason)}</span>{/if}
        </dd></div>
      </dl>
    {:else}
      <p class="num">{formatApprox(node.size)} <span class="muted">(approximate, from the parent's total)</span></p>
    {/if}

    {#if unknowns.length}
      <h3>Unknown, kept visible</h3>
      <ul class="unknowns">{#each unknowns as u (u)}<li>{u}</li>{/each}</ul>
    {/if}
  {/if}
  <p class="foot">Describes only. Nothing here moves, deletes or changes a file.</p>
</aside>

<style>
  .inspector { min-width: 0; }
  .state { display: flex; justify-content: space-between; align-items: center; font-size: 0.8rem; color: var(--faint); margin-bottom: 10px; }
  .chip { padding: 1px 8px; border: 1px solid var(--line-strong); border-radius: 999px; color: var(--muted); }
  .head { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 12px; align-items: center; }
  .swatch { width: 48px; height: 48px; border-radius: 2px; display: block; }
  h2 { margin: 0; font-size: 1.45rem; overflow-wrap: anywhere; }
  h3 { font-size: 0.95rem; margin: 14px 0 6px; }
  .path { margin: 2px 0 0; font: 0.8rem/1.4 var(--font-mono); color: var(--muted); overflow-wrap: anywhere; }
  .facts, .channels { margin: 12px 0 0; }
  .facts div { display: flex; justify-content: space-between; gap: 12px; padding: 3px 0; font-size: 0.88rem; }
  .facts dt { color: var(--muted); }
  .facts dd { margin: 0; text-align: right; }
  .ch { display: grid; grid-template-columns: 78px minmax(0, 1fr); gap: 10px; padding: 9px 0; border-top: 1px solid var(--line); }
  .ch dt { font: italic 400 0.95rem/1.3 var(--font-serif-text); color: var(--muted); }
  :global([data-theme='observatory']) .ch dt { font: 500 0.8rem/1.4 var(--font-mono); }
  .ch dt small { display: block; font: 400 0.75rem var(--font-ui); color: var(--faint); }
  .ch dd { margin: 0; font-size: 0.9rem; overflow-wrap: anywhere; }
  .sub { display: block; font-size: 0.8rem; color: var(--muted); }
  .unknowns { margin: 0; padding: 0; list-style: none; display: grid; gap: 5px; }
  .unknowns li { position: relative; padding-left: 16px; font-size: 0.84rem; color: var(--muted); }
  .unknowns li::before { content: ''; position: absolute; left: 2px; top: 0.5em; width: 7px; height: 7px; border: 1px dashed var(--unknown); border-radius: 50%; }
  .foot { margin-top: 14px; font-size: 0.8rem; color: var(--faint); }
</style>
