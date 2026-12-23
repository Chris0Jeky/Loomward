<script lang="ts">
  // Details of one node: sizes, counts and the three marks, with every unknown named.
  // Copy opens a separate preview; selecting a region never grants an effect.
  import { entryBytes, uncounted } from '../../lib/format/bytes';
  import { formatCount, formatTime } from '../../lib/format/time';
  import type { Basis, MeaningThread } from '../../lib/contracts.gen';
  import type { NodeInfo, Palette } from '../../../viz/types.js';
  import { drawSwatch, zeroCounts } from '../../../viz/woven-treemap.js';
  import { driveNames, formatApprox, kindLabel, sizeUnknown } from './shared.svelte';
  import { coverageNote, coverageSentence, driveSpeed, MARKS, READ, readReason } from '../../lib/format/marks';
  import { volumes } from '../../lib/stores/volumes.svelte';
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

  const human = (s: string | null | undefined) => (s ? s.replaceAll('_', ' ') : '');

  const z = $derived(node ? zeroCounts(node) : { denied: 0, unmeasured: 0, empty: 0 });
  const src = $derived(node?.src ?? null);
  const where = $derived(src?.threads.residency ?? null);
  const drive = $derived(where?.volume_id ? driveNames[where.volume_id] ?? volumes.items?.find((v) => v.volume_id === where.volume_id)?.display_name : undefined);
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
    if (node.synthetic === 'remainder') out.push('This space is counted, but the map is too full to show what is in it. Open the folder around it to see more.');
    if (node.synthetic === 'fold') out.push(`${node.folded === null ? 'Items' : `${node.folded} items`} too small to draw here${node.folded === null ? ' (how many is not known)' : ''}. Their size is in the total.`);
    if (src?.kind === 'other') out.push(`${src.folded_count === null ? 'Smaller items' : `${formatCount(src.folded_count)} smaller items`} drawn as one box.`);
    if (denied) out.push('Loomward was not allowed to look inside. What is in here, and how big it is, is not known. That does not mean it is empty.');
    else if (src && untotalled) out.push(`Nothing was counted here (${coverageNote(src.coverage)}): size and contents are not known. That does not mean it is empty.`);
    else if (excluded) out.push('Left out on purpose, so nothing here was counted. That does not mean it is empty.');
    else if (src && src.coverage !== 'complete' && !(src.kind === 'file' && src.coverage === 'excluded')) out.push(`${coverageSentence(src.coverage)} ${src.coverage === 'partial' ? 'There may be more than was counted.' : 'These numbers may be out of date or too low.'}`);
    if (z.denied) out.push(`${z.denied} folder${z.denied > 1 ? 's' : ''} in here could not be read, so ${z.denied > 1 ? 'they have' : 'it has'} no box and no size.`);
    if (z.unmeasured) out.push(`${z.unmeasured} item${z.unmeasured > 1 ? 's' : ''} in here ${z.unmeasured > 1 ? 'were' : 'was'} not measured.`);
    if (src && src.size_unknown_files > 0) out.push(`The size on disk of ${formatCount(src.size_unknown_files)} file${src.size_unknown_files > 1 ? 's' : ''} is not known${basis === 'allocated' ? ' (drawn with crossed lines, and left out of the total)' : ''}.`);
    if (src?.live || provisional) out.push('Still scanning: these numbers may change.');
    if (src && !src.modified_at && src.kind === 'file') out.push('When it was last changed was not recorded.');
    return out;
  });
</script>

<!-- the heading names the panel once there is one; before that the panel has a plain name -->
<aside class="inspector" aria-label={node ? undefined : 'Details'} aria-labelledby={node ? 'insp-name' : undefined}>
  <div class="state"><span>Details</span><span class="chip">{status === 'Hover' ? 'Pointing at it' : status}</span></div>
  {#if !node}
    <p class="muted">Point at a box, or press one, to see its size, what it is, where it is and whether all of it was read.</p>
  {:else}
    <div class="head">
      {#if src}<canvas class="swatch" bind:this={swatch} aria-hidden="true"></canvas>{/if}
      <div>
        <h2 id="insp-name"><VisibleName name={node.name} /></h2>
        <p class="path">{#each path as part, i (i)}{#if i > 0} / {/if}<VisibleName name={part} />{/each}</p>
      </div>
    </div>

    {#if src}
      {#if ['file', 'dir', 'root'].includes(src.kind) && status === 'Selected'}<div class="copy"><CopyTo items={[{ node_id: src.node_id, name: src.name }]} /><span>Opens a page to check first. The original stays where it is.</span></div>{/if}
      <dl class="facts">
        <div><dt>Kind</dt><dd class="kind">{kindLabel(src.kind)}{#if src.ext_family} · {src.ext_family}{/if}</dd></div>
        <div><dt>Size</dt><dd class="num">{#if sizeUnknown({ ...src, size_bytes: src.logical_bytes }, false)}<span class="unknown">not known</span>{:else}{entryBytes(src, src.logical_bytes)}{/if}</dd></div>
        <div><dt>Size on disk</dt><dd class="num">{#if sizeUnknown({ ...src, size_bytes: allocated ?? '' }, true)}<span class="unknown">not known</span>{:else}{src.size_unknown_files > 0 ? 'at least ' : ''}{entryBytes(src, allocated)}{/if}</dd></div>
        {#if src.kind !== 'file'}
          <div><dt>Contents</dt><dd class="num">{#if denied}<span class="unknown">not known</span>{:else if untotalled}<span class="unknown">not known</span>{:else if excluded}not counted{:else}{src.coverage === 'complete' ? '' : 'at least '}{formatCount(src.files)} files · {formatCount(src.dirs)} folders{/if}</dd></div>
        {/if}
        <div><dt>Last changed</dt><dd>{formatTime(src.modified_at)}</dd></div>
      </dl>

      <dl class="channels">
        <div class="ch"><dt><i class="sign meaning" aria-hidden="true"></i>{MARKS.meaning}</dt><dd>
          <NodeMeaning nodeId={src.node_id} {meaning} {parent} />
        </dd></div>
        <div class="ch"><dt><i class="sign residency" aria-hidden="true"></i>{MARKS.residency}</dt><dd>
          {#if drive}<VisibleName name={drive} />{:else}<span class="unknown">drive not known</span>{/if}
          {#if src.threads.permission.reason === 'cloud_placeholder'}<span class="sub">Only online, not on this computer</span>{/if}
          <span class="sub">{#if src.threads.residency.tier === null}Fast or slow is not known. <a href="#/tiers">Say which drive is fast</a>{:else}A {driveSpeed(src.threads.residency.tier)} (tier {src.threads.residency.tier}, {src.threads.residency.tier_basis === 'declared' ? 'as you set it' : human(src.threads.residency.tier_basis)}){/if}</span>
          <VolumeStatus id={src.threads.residency.volume_id} />
        </dd></div>
        <div class="ch"><dt><i class="sign permission" aria-hidden="true"></i>{MARKS.permission}</dt><dd>
          {src.threads.permission.state === 'granted' ? 'Nothing, all of it was read' : READ[src.threads.permission.state] ?? src.threads.permission.state}
          {#if readReason(src.threads.permission.reason)}<span class="sub">{readReason(src.threads.permission.reason)}</span>{/if}
        </dd></div>
      </dl>
    {:else}
      <p class="num">{formatApprox(node.size)} <span class="muted">(about, from the total of the folder around it)</span></p>
    {/if}

    {#if unknowns.length}
      <h3>What Loomward does not know</h3>
      <ul class="unknowns">{#each unknowns as u (u)}<li>{u}</li>{/each}</ul>
    {/if}
  {/if}
  <p class="foot">Looking changes nothing. No file is moved, deleted or changed on this page.</p>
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
  .copy { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 12px; margin-top: 12px; font-size: 0.8rem; color: var(--muted); }
  .kind::first-letter { text-transform: uppercase; }
  .ch { display: grid; grid-template-columns: 104px minmax(0, 1fr); gap: 10px; padding: 9px 0; border-top: 1px solid var(--line); }
  .ch dt { font-size: 0.85rem; color: var(--muted); }
  .ch dt .sign { display: block; margin-bottom: 5px; }
  .ch dd { margin: 0; font-size: 0.9rem; overflow-wrap: anywhere; }
  .sub a { display: inline-block; min-height: 24px; line-height: 24px; }
  .sub { display: block; font-size: 0.8rem; color: var(--muted); }
  .unknowns { margin: 0; padding: 0; list-style: none; display: grid; gap: 5px; }
  .unknowns li { position: relative; padding-left: 16px; font-size: 0.84rem; color: var(--muted); }
  .unknowns li::before { content: ''; position: absolute; left: 2px; top: 0.5em; width: 7px; height: 7px; border: 1px dashed var(--unknown); border-radius: 50%; }
  .foot { margin-top: 14px; font-size: 0.8rem; color: var(--faint); }
</style>
