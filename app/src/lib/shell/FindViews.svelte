<script lang="ts">
  import { singleKeys } from '../stores/keys.svelte';
  import { navGroups } from '../../views';
  import { FILES, pieces, type Finder } from './finder.svelte';

  // `ongo` opens what is chosen. The rows are options of the field, so the focus stays in it while the arrows move.
  let { finder, ongo }: { finder: Finder; ongo: (href: string) => void } = $props();
  let list = $state<HTMLElement>();
  let askHeight = $state(110); // the field stays in sight, so a row that scrolls into view stops below it

  const id = (name: string) => `find-${name === FILES ? 'files' : name}`;
  const count = $derived(finder.hits.size);
  const title = $derived(navGroups.flatMap((g) => g.views).find((v) => v.name === finder.active)?.title);
  const said = $derived(!finder.asking ? '' : count ? `${count === 1 ? '1 view matches' : `${count} views match`}.${title ? ` Enter opens ${title}.` : ''}` : 'No view matches. Enter searches your files.');

  $effect(() => { if (finder.active !== null) list?.querySelector(`#${id(finder.active)}`)?.scrollIntoView({ block: 'nearest' }); });
  function open(name: string): void {
    ongo(name === FILES ? finder.fileHref : `#/${name}`);
  }
  function keys(e: KeyboardEvent): void {
    if (e.isComposing) return;
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); finder.move(e.key === 'ArrowDown' ? 1 : -1); }
    if (e.key === 'Enter' && finder.active !== null) { e.preventDefault(); open(finder.active); }
  }
</script>

<div class="ask" bind:offsetHeight={askHeight}>
<label for="find-q">Go to a view, or find a file</label>
<input id="find-q" type="text" role="combobox" autocomplete="off" spellcheck="false" maxlength="256" aria-expanded="true" aria-controls="find-list" aria-autocomplete="list"
  aria-activedescendant={finder.active === null ? undefined : id(finder.active)} value={finder.typed} oninput={(e) => finder.type(e.currentTarget.value)} onkeydown={keys} />
<p class="said" role="status">{said}</p>
</div>

<!-- The field handles the keys for its options; a click is the same act for a mouse or a finger, and leaves the focus in the field. -->
<!-- svelte-ignore a11y_click_events_have_key_events, a11y_interactive_supports_focus -->
<div id="find-list" role="listbox" aria-label="Views" bind:this={list} style:--ask={`${askHeight}px`} onmousedown={(e) => e.preventDefault()}>
  {#each navGroups as g, n (g.id)}
    <div role="group" aria-labelledby={`find-in-${g.id}`}>
      <p class="group" class:hit={g.views.some((v) => finder.hits.has(v.name))}><span id={`find-in-${g.id}`}>{g.title}</span>{#if singleKeys.on}<kbd aria-hidden="true">{n + 1}</kbd>{/if}</p>
      {#each g.views as v (v.name)}
        {@const hit = finder.hits.get(v.name)}
        {@const off = finder.asking && !hit}
        <div role="option" tabindex="-1" id={id(v.name)} class:hit aria-selected={finder.active === v.name} aria-disabled={off} onclick={() => { if (!off) open(v.name); }}>
          {#each pieces(v.title, hit?.marks ?? []) as p, i (i)}{#if p.lit}<mark>{p.text}</mark>{:else}{p.text}{/if}{/each}
        </div>
      {/each}
    </div>
  {/each}
  {#if finder.asking}
    <div role="option" tabindex="-1" id={id(FILES)} class="files" aria-selected={finder.active === FILES} onclick={() => open(FILES)}>Search your files for <strong>{finder.typed.trim()}</strong></div>
  {/if}
</div>
<div class="single">
  <input id="single-keys" type="checkbox" aria-describedby="single-keys-are" checked={singleKeys.on} onchange={(e) => singleKeys.set(e.currentTarget.checked)} />
  <label for="single-keys">Single keys</label>
  <p id="single-keys-are"><kbd>1</kbd> <kbd>2</kbd> <kbd>3</kbd> open a group, <kbd>J</kbd> <kbd>K</kbd> move on Today, <kbd>M</kbd> shows all views</p>
</div>

<style>
  /* The field stays in sight whatever is scrolled below it: the drawer, or the page when the drawer opens in line. */
  .ask { position: sticky; top: 0; z-index: 1; margin: -8px -8px 0; padding: 8px 8px 1px; background: var(--raised); border-radius: 8px; }
  [role='option'] { scroll-margin: calc(var(--ask) + 4px) 0 8px; }
  label { display: block; margin: 0 12px 8px; font-size: var(--fs-sm); color: var(--muted); }
  input[type='text'] { box-sizing: border-box; width: 100%; padding: 10px 12px; font: inherit; font-size: 1.05rem; color: var(--text); background: color-mix(in srgb, var(--bg) 70%, transparent); border: 1px solid var(--control-line); border-radius: 8px; }
  .said { min-height: 1.5em; margin: 6px 12px 4px; font-size: var(--fs-sm); color: var(--muted); }
  .group { display: flex; justify-content: space-between; margin: 12px 12px 2px; font: var(--head-weight) 1.05rem/1.2 var(--head-font); color: var(--muted); transition: color var(--dur) var(--ease); }
  .group.hit { color: var(--text); }
  [role='option'] { padding: 2px 12px; border-radius: 6px; cursor: pointer; outline: none; transition: opacity var(--dur) var(--ease), background var(--dur) var(--ease); }
  [role='option']:hover { background: color-mix(in srgb, var(--text) 9%, transparent); }
  [role='option'][aria-disabled='true'] { opacity: 0.38; cursor: default; background: none; }
  .hit[role='option'] { background: color-mix(in srgb, var(--accent) 10%, transparent); box-shadow: 0 0 22px color-mix(in srgb, var(--accent) 13%, transparent); }
  [role='option'][aria-selected='true'] { background: color-mix(in srgb, var(--accent) 24%, transparent); box-shadow: inset 3px 0 var(--accent), 0 0 26px color-mix(in srgb, var(--accent) 22%, transparent); }
  mark { color: var(--accent); background: none; font-weight: 600; }
  .files { margin-top: 12px; overflow-wrap: anywhere; }
  .single { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 8px; margin: 18px 12px 0; font-size: var(--fs-sm); color: var(--muted); }
  .single input { width: 24px; height: 24px; margin: 0; }
  .single label { margin: 0; min-height: 24px; line-height: 24px; }
  .single p { flex-basis: 100%; margin: 0; }
  kbd { font: 0.75rem var(--font-mono); padding: 0 4px; border: 1px solid var(--line-strong); border-radius: 3px; color: var(--muted); }
  @media (hover: none) { .group kbd { display: none; } }
  @media (forced-colors: active) { [role='option'][aria-selected='true'] { outline: 2px solid Highlight; outline-offset: -2px; } }
</style>
