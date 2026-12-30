# Worktree retirement: read-only evidence, the owner's plain remove

Status: **implemented, report-first**, 2026-12-20 (LW-160). Crate `loomward-worktrees`, CLI
`loomward-native worktrees`. It adds **no file effect, no process effect and no execute path**: Loomward never
removes, moves, prunes or locks a worktree, never deletes a branch, folder or remote ref, and never fetches.

## Why

Agent worktrees are the most numerous cleanup candidates on the owner's disks and the hardest to judge
([55](55-real-disk-cleanup-lessons.md), lesson 6: an earlier manual pass found 105 of 202 worktrees dirty). The
reclaim planner ([52](52-reclaim-planner.md)) recognises a worktree by its `.git` file but shows none of the
evidence. On 2026-12-19 the owner dropped the nightly estate reaper (claude-config#1552, agent-hq decision
`cc-estate-reaper-scope-20261219`) in favour of a tailored worktree-retirement feature here, and asked that the
reaper's good ideas come along.

## Commands

```
loomward-native worktrees report REPO... [--idle-days N] [--max-seconds N] [--brief] [--jobs N] [--text]
loomward-native worktrees recheck WORKTREE [--idle-days N]
```

`report` lists every worktree of each named repository (any checkout of it may be named) with a verdict and its
reasons, grouped by repository, as JSON (`loomward.worktrees/1`) or `--text`. `recheck` re-proves one worktree
from scratch and exits 0 only when it is still a retire candidate (1 otherwise, 2 on error).

Three options are for a repository with hundreds of worktrees. None changes a verdict that is given:

- `--max-seconds N` (1 to 86400, for the whole report) ends the work and tells what was judged by then. Every worktree
  not reached is `unknown` with `deadline_hit`, and a repository whose listing was cut off has an `error`. The exit
  status is still 0, so read those two before calling an answer whole. A worktree already found to be `keep` stays
  `keep` when a later check is cut: its `reasons` say so and what was not read is null. Reading a folder's files looks
  at the clock every 1,024 entries, so a report can end a little after the limit.
- `--brief` stops looking at a worktree once something says `keep`. Where that is before its files are walked, its size
  and often its dirty state are null, and `reasons` ends with "not looked at any further (brief)". Candidates are
  looked at in full.
- `--jobs N` (1 to 8, default 1) judges several worktrees at once. The order of the answer stays Git's.

## In the app

The Developer clutter view has a Worktrees panel for the selected granted root. It calls `worktrees.report`
(`contracts/v3/semantics.md`, "Worktrees"), an owner-only, synchronous read that the panel runs only when asked,
with a one-minute deadline:

- It reads the root itself when the root is a checkout, else its direct child checkouts, one per repository
  (a linked worktree beside its primary checkout is not a second repository), at most 32.
- A repository whose git dir lies outside the granted folder is not opened, and neither is one whose git would
  read outside it as far as its files show (a link among the git dir's entries, `alternates`, a configuration
  `[include]`, or `core.excludesFile`, `core.attributesFile` or `core.worktree`). That check is coarse and
  conservative, not a sandbox: git itself is not confined. A worktree outside the
  folder is listed as `unknown` with no path and nothing read: it is shown so it is not mistaken for absent.
- Everything runs under the request deadline, less a margin. A worktree not reached in time is `unknown`, and a
  listing that ran out of time is an error on its repository, never an empty list.
- Paths are relative to the granted root. The owner step is text for the owner to run; the app shows it and
  runs nothing.

## Verdicts

| Verdict | When |
|---|---|
| `retire_candidate` | linked (not primary), not locked, folder present, idle at least `--idle-days` (default 3), HEAD reachable from a remote-tracking ref as of the last fetch, no modified, staged or untracked entry, ignored entries only recognised caches, no link or junction inside, no nested checkout, walk complete |
| `keep` | locked; recent activity; unpushed HEAD; commits only the worktree's own HEAD reflog reaches (a plain remove deletes that reflog); `refs/worktree/*` or `refs/bisect/*`; a rebase, merge, cherry-pick, revert or bisect in progress; dirty; a nested checkout inside |
| `review` | orphaned (folder missing, perhaps on a disconnected drive); ignored files that are not caches (removal deletes them); a file or folder at the top of a `target`, or in a `__pycache__`, that the tool did not make (installed packages and virtual environments are not looked into); files marked assume-unchanged, or skip-worktree and present, whose edits status cannot see; links or junctions inside; submodules; a path a shell could expand inside double quotes |
| `unknown` | anything unreadable: HEAD, push state, activity, a status the guard refused to run, a walk over budget |

Two things more are looked at in a worktree that would be a candidate:

- **Installed packages.** A file or folder at the top of `node_modules`, or of a Python environment, that no install
  made is a `review`. Not seen: a name with a dot in front, since the tools keep records under such names, a folder
  with a `package.json` of its own, what lies in an environment's usual folders, and a change inside a package.
- **The newest time of anything in it.** A build or a test that runs there writes further down and leaves Git's records
  and the folder itself alone. A file or folder written, or copied in, within `--idle-days` is recent activity: `keep`.
  Where the files were not walked (`--brief`), `idle_days` is by the records alone.

Only a candidate gets an owner step, always `git -C "<primary>" worktree remove "<path>"`: no `--force` (so Git
itself still refuses a dirty tree), and the branch is kept. A candidate is never called safe.

## What came over from the reaper

| Reaper idea (claude-config#1522, #1552) | Here |
|---|---|
| Idle clock from the git-dir `HEAD`, `index`, `logs/HEAD` mtimes, floor 3 days | the same, plus the worktree folder's own mtime |
| Pushed means reachable from a live remote-tracking ref | the same, stated as "as of the last fetch" with `FETCH_HEAD`'s time; Loomward does not fetch |
| Re-prove everything right before each removal | `recheck`, which the owner runs right before the remove; the fixture shows a file written after the report flips it to `keep` |
| Plain `git worktree remove`, never `--force`; locked and prunable worktrees only reported | the same |
| Report first, act later | report only; no act mode exists |
| Junctions: git deletes through them on Windows | any reparse point or symlink inside means `review`, and the step says to unlink first |
| Build caches recognised only as real directories with markers | the same rule (`node_modules`, `__pycache__`; `.venv`, `target`, `dist`, `build` with `pyvenv.cfg` or a signed `CACHEDIR.TAG`) |

**Review findings that must not come back** (terra and astra on #1552): the nested-worktree check looked only at
the repository being reaped and skipped caches, so another repository's worktree inside an ignored
`node_modules` was deleted with it. Here every folder holding a `.git`, inside caches too, keeps the worktree,
whatever repository it belongs to. Late junctions and the salvage copy's integrity are moot: nothing is removed
or copied, and `recheck` walks again. Remote-branch deletion, the source of the other findings, is out of scope
for good.

This PR's own review added two more: a worktree whose HEAD is pushed but whose HEAD reflog reaches detached
commits nothing else holds, and edits hidden from `git status` by skip-worktree or assume-unchanged, both of
which a plain `git worktree remove` would lose without refusing. Each has a fixture that failed before the fix. A second round found that `git log` runs `gpg.program` when the
repository sets `log.showSignature`, even with `--format=%H`; that is now off, with a fixture and a control.

**Left behind on purpose:** salvaging ignored files (here they make the worktree `review` instead), remote-branch
deletion, the move-aside rename, a scheduler and an act mode.

## Git runs only as a reader

Loomward has no Git library; it runs the `git` on `PATH` with system and global config not loaded
(`GIT_CONFIG_NOSYSTEM`, `GIT_CONFIG_GLOBAL` pointed at nothing), `GIT_OPTIONAL_LOCKS=0` (status never rewrites the
index), `core.fsmonitor=false`, `log.showSignature=false` (so no `gpg.program` runs), `GIT_NO_LAZY_FETCH=1`, hooks pointed at nothing, no prompt and a 120 s timeout. Commands: `worktree list`,
`rev-parse`, `log -g`, `rev-list`, `ls-files -v`, `symbolic-ref`, `for-each-ref`, `merge-base --is-ancestor`, `config --list` and `status`.
`status` is skipped (dirty `unknown`) when the repository's own config names a filter driver or an fsmonitor,
since status may run a clean filter on a changed file; a fixture proves an ordinary status runs the filter and
the report does not. Dropping global config can make a file the owner ignores globally look untracked; that errs
towards `keep`. One command does load it, `config --get-regexp` for `core.autocrlf` and `core.eol`: without them
`status` calls a file modified that only has the line ends the owner's own Git gives it, as Git for Windows is set up.
Nothing else is taken from it, no trace is written, and it is waited for three seconds, since a settings file can
include one on a drive that does not answer.

## Limits

- A partial clone (`extensions.partialClone` or a promisor remote) is not assessed at all: Git can fetch missing
  objects on demand, even during `status`, and Git before 2.44 cannot be told not to.
- Push state is as of the last fetch. A branch deleted on the remote after a merge commit still counts through
  the default branch; a squash merge would not, so it stays `keep` (the estate does not squash).
- No open-handle check: close any editor, terminal or agent session inside a worktree before removing it, or
  Windows may leave it half removed.
- The walk visits at most 200,000 entries per worktree; beyond that links and nested checkouts are `unknown`.
- Output carries real local paths; it is for the owner's terminal, never for Git (invariant 2).

## Next

A Loomward-run removal would be a file effect and needs its own `LW-*` issue and Windows safety gate
(invariant 1). The report is not yet wired into the reclaim planner.
