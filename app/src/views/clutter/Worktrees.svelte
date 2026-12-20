<script lang="ts">
  import { session } from '../../lib/stores/session.svelte';
  import type { WorktreeReport } from '../../lib/contracts.gen';
  import { evidence, placeText, totalsText, VERDICT_WORDS, worktreeOutcome } from './worktrees';

  let { rootId }: { rootId: string } = $props();

  let report = $state<WorktreeReport | null>(null);
  let loading = $state(false);
  let error = $state('');
  let generation = 0;
  const shape = $derived(report ? worktreeOutcome(report) : null);

  // A report belongs to one root: another root clears it rather than showing that root's worktrees here.
  $effect(() => {
    void rootId;
    generation++;
    report = null; error = ''; loading = false;
  });

  /** Live git under a time budget, so it runs only when asked. A reply for an older request or root is dropped. */
  async function read(): Promise<void> {
    const c = session.client;
    if (!c || !rootId) return;
    const mine = ++generation;
    loading = true; error = ''; report = null;
    try {
      const { result } = await c.call('worktrees.report', { root_id: rootId }, { deadlineMs: 60000 });
      if (mine === generation) report = result;
    } catch (e) {
      if (mine === generation) error = session.handle(e);
    } finally { if (mine === generation) loading = false; }
  }
</script>

<section class="panel" aria-labelledby="worktrees-h" aria-busy={loading}>
  <h2 id="worktrees-h">Worktrees{report && shape === 'list' ? ` (${totalsText(report)})` : ''}</h2>
  <p class="muted">Git worktrees in this folder, read live from Git: whether each is pushed, merged, changed and idle. <strong>You decide what to remove; Loomward removes nothing.</strong> It reads this folder only, never fetches, and treats anything it could not read as unknown.</p>
  <div class="controls">
    <button class="btn" id="worktrees-read" disabled={loading || !rootId} onclick={() => void read()}>{loading ? 'Reading worktrees' : report ? 'Read again' : 'Read worktrees'}</button>
  </div>
  <p id="worktrees-error" class="live bad" class:has={!!error} role="alert">{error}</p>
  {#if report}
    {#if report.budget_hit}
      <p class="note warn" role="status"><strong>The time budget ran out.</strong> Worktrees it did not reach are unknown, not clean. Read again, or grant a smaller folder.</p>
    {/if}
    {#if shape === 'none'}
      <p class="empty">No Git checkout is in this folder or directly inside it.</p>
    {:else}
      {#if shape === 'errors-only'}<p class="empty">No repository here could be read. That is not a clean result.</p>{/if}
      {#each report.repos as repo (repo.path)}
        <h3 class="repo">{repo.path}</h3>
        {#if repo.error}
          <p class="note warn"><span class="tag unk">Not read</span> {repo.error}</p>
        {:else}
          <div class="tbl-wrap">
            <table class="tbl">
              <caption class="sr-only">Worktrees of {repo.path}. Evidence only: nothing here can remove them.</caption>
              <thead><tr><th scope="col">Worktree</th><th scope="col">Verdict</th><th scope="col">Evidence</th><th scope="col">Why</th></tr></thead>
              <tbody>
                {#each repo.worktrees as w, i (i)}
                  <tr>
                    <th scope="row" class:unknown={w.path === null}>{placeText(w)}<small>{w.branch ?? (w.head ? `detached at ${w.head.slice(0, 10)}` : 'no branch')}</small></th>
                    <td><span class="tag {VERDICT_WORDS[w.verdict].tag}">{VERDICT_WORDS[w.verdict].word}</span></td>
                    <td>{evidence(w).join(' · ')}</td>
                    <td>
                      {#each w.reasons as r, j (j)}<small class="reason">{r}</small>{/each}
                      {#if w.ignored_other.length}<small class="reason">Ignored files a removal would delete: {w.ignored_other.join(', ')}</small>{/if}
                      {#if w.owner_step}
                        <small class="reason">If you decide to retire it, run this yourself (it keeps the branch and refuses if anything changed):</small>
                        <pre class="step"><code>{w.owner_step}</code></pre>
                      {/if}
                    </td>
                  </tr>
                {/each}
              </tbody>
            </table>
          </div>
          {#if repo.worktrees_truncated}<p class="muted small">More worktrees exist than are shown; the first {repo.worktrees.length} are listed and counted.</p>{/if}
        {/if}
      {/each}
      {#if report.repos_truncated}<p class="muted small">More repositories are in this folder than one report reads. The first {report.repos.length} are shown.</p>{/if}
    {/if}
    <p class="muted small">Read {new Date(report.observed_at).toLocaleString()}. Push and merge state is as of each repository's last fetch. A worktree can look finished once idle {report.idle_threshold_days} days.</p>
  {/if}
</section>

<style>
  .repo { margin: var(--sp-3) 0 var(--sp-2); font-size: 1rem; overflow-wrap: anywhere; }
  .reason { display: block; }
  .step { max-width: 100%; white-space: pre-wrap; overflow-wrap: anywhere; margin: var(--sp-1) 0 0; }
</style>
