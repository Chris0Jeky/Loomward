<script lang="ts">
  import { session } from '../stores/session.svelte';

  // The steps of README "The engine over loopback". No address and no token is ever shown or copied from here.
  const START = 'cargo run -p loomward-http --bin loomward-serve -- --state-dir .loomward/dev-state --dataset synthetic --static app/dist';
  let copied = $state('');
  async function copy(): Promise<void> {
    try { await navigator.clipboard.writeText(START); copied = 'Copied.'; } catch { copied = 'The browser did not allow it. Select the command and copy it.'; }
  }
</script>

<section class="panel">
  <!-- Only the message is an alert: the ways out below it must not be read out with every attempt. -->
  <div role="alert">
    <h1>Unavailable</h1>
    <p>Loomward cannot reach its engine, so it shows nothing. Earlier data is not kept on screen and nothing here is sample data.</p>
    {#if session.reason}<p class="muted">{session.reason}</p>{/if}
  </div>
  {#if session.way === 'retry'}
    <p class="act"><button type="button" class="btn primary" onclick={() => session.retry()}>Try again now</button> <span class="muted">{session.state === 'connecting' ? 'Trying.' : 'Loomward also keeps trying by itself.'}</span></p>
  {:else if session.way === 'reload'}
    <p class="act"><button type="button" class="btn primary" onclick={() => location.reload()}>Reload the page</button></p>
  {/if}

  {#if session.mode !== 'tauri'}
    <h2>{session.way === 'address' ? 'Connect this page' : 'If the engine was stopped'}</h2>
    <ol>
      <li>Is the engine running? Open the address it printed when it started. It ends in <code>#token=</code> and a key. The key lets a browser in, so keep it to yourself. Every start prints a new one.</li>
      <li>
        If it is not running, start it from the Loomward folder and leave that window open. It serves the built app, so run <code>npm --prefix app run build</code> once before. This starts a practice session, with none of your folders in it:
        <span class="cmd"><code>{START}</code> <button type="button" class="btn" onclick={copy}>Copy command</button></span>
        <span class="muted" role="status">{copied}</span>
      </li>
    </ol>
    <p class="muted">The desktop app needs none of this: it brings its own engine.</p>
  {/if}
  {#if import.meta.env.DEV && session.way === 'address'}
    <h2>Only looking around?</h2>
    <p><a href="?transport=mock#/today">Open the app with invented data</a>. This development build can show made-up disks and files. Every page says so, and nothing on this computer is read.</p>
  {/if}
</section>

<style>
  .panel { max-width: 860px; }
  h1 { color: var(--danger); }
  h2 { margin: 26px 0 8px; }
  .act { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 14px; margin: 16px 0 0; }
  ol { margin: 0 0 12px; padding-left: 22px; }
  li + li { margin-top: 10px; }
  .cmd { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; margin: 8px 0 4px; }
  .cmd code { flex: 1 1 320px; min-width: 0; padding: 9px 12px; overflow-wrap: anywhere; background: var(--bg); border: 1px solid var(--line-strong); border-radius: 6px; user-select: all; }
</style>
