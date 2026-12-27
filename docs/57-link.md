# The link: Loomward answers another program on this PC

Status: **implemented, first version**, 2026-12-26. Command `loomward-native link`, contract `loomward.link/1`. It adds
**no file effect, no process effect, no port and no network**: the worktree look is the one of [56](56-worktree-retirement.md),
and the look at build output and caches only names what a person could clear.

## Why

A program that watches over a PC (a dashboard, an agent's tool server) can use what Loomward knows without being part of
it, and Loomward stays whole without that program ([29](29-estate-interoperability.md): exchange evidence, not databases).
The MCP host ([48](48-external-disk-and-agent-storage.md)) serves an agent from the owner's catalogue under a grant. The
link serves a program that the owner runs, on folders that program names, and needs no catalogue and no installation.

## How it runs

```
loomward-native link [--idle-seconds N]
```

The other program starts it and talks over its standard input and output: one JSON object per line, UTF-8, at most 64 KiB
for a question. Nothing is kept between runs. To ask once, write the questions and close the pipe: what was asked is still
answered, then it ends. To stay in touch, keep the pipe open. It ends by itself when nobody has asked for `N` seconds (120,
or 1 to 86400), when the pipe closes, or when the other program closes the end it reads from.

## Questions

Every question has an `id`, a text of 1 to 64 bytes, and every line that belongs to it carries it in `re`.

| `ask` | Answer |
|---|---|
| `hello` | `program`, `contract`, `version`, `commit` (null with `commit_unknown` when the build did not record it), `platform`, `asks`, `effects` and `looks`: each kind of look with its `schema`, what it needs (`with`), what it `reads`, its limits and its `effects` |
| `health` | `state` (`ok` or `limited`), `checks[]` with `id`, `state`, `say` and the looks `needed_by` it, the counts of `looks`, `up_seconds` |
| `look` | With `kind`, `with` and `deadline_ms` (1 to 600000, which is also what holds without it) |

```
{"id":"1","ask":"look","kind":"worktrees","with":{"repos":["C:/work/project"],"idle_days":3},"deadline_ms":60000}
```

A look tells its findings as it goes, one `part` per repository in the order asked (for `caches` then one per store), so
what was found survives one that is cut short:

| Line | Meaning |
|---|---|
| `{"re":"1","progress":{"done":0,"of":1}}` | Before each part |
| `{"re":"1","part":{...}}` | One repository, as in the schema of the look, or one store |
| `{"re":"1","answer":{...}}` | The end: `schema`, `totals`, `repos_unread`, `complete`, `seconds`, `note`. `complete` is false when the time ran out or something that was asked for could not be read |

Looks run one at a time. Four more may wait, the next is refused as `busy`. `hello` and `health` are answered while one runs.

A refusal is `{"re":"1","error":{"code":"...","say":"..."}}`. Codes: `bad_message` (then `re` is null), `unknown_ask`,
`unknown_kind`, `bad_request`, `busy`, `failed`. A line without `re` is an `event`; the only one now is `asleep`, before it
ends for want of questions.

## Build output and caches

```
{"id":"2","ask":"look","kind":"caches","with":{"repos":["C:/work/project"],"idle_days":7,"stores":true}}
```

`loomward.caches/1` tells what the checkouts of each repository, the primary one too, hold that a tool can make again:
`node_modules`, `__pycache__`, and a `target`, `.venv`, `build` or `dist` with the tool's own mark inside. A folder is never
taken for a cache because of its size or its name alone. A nested checkout is read with its own repository; links are not followed.

| Field of a cache | Meaning |
|---|---|
| `size_bytes`, `files` | The files in it, added up, without those of a checkout in it, which is listed for itself if it is one of the repository's; null when it was not read to its end. A file with several names in it counts once for each, so clearing a Rust `target` frees somewhat less |
| `idle_days` | Since the newest change in it, null when it was not read to its end. An installed package is only read, so there it is since the last work in its checkout when that is later |
| `verdict` | `clear_candidate`, `keep` (used within `idle_days`, 7 when left out, or Git tracks files in it), `review` (it holds a checkout or something its tool did not make, which is seen in `__pycache__` and beside the profiles of a `target`, not among their programs or in installed packages, or nothing beside it says how it is made again) or `unknown` |
| `rebuild`, `reasons` | What makes it again, and why the verdict. A candidate with release programs in it names them, since something may start them from there |
| `owner_step` | The command for the owner, only for a candidate: `cargo clean` where that is the tool, otherwise the system's own removal of one folder, which removes a link and never what it leads to. There is none for a path with a character that a shell could read as more than a name |

Caches under 10 MB are only counted together (`small`), and at most 200 are listed: `more` says how many were left out, and
`totals` holds them all. `unread` names the checkouts that were not searched, or not to their end, those where Git could not
say what it tracks, and those on a drive that is away. One whose folder is gone holds nothing and is left out; for a disk
that is mounted in a folder and away, `git worktree lock` is what tells the two apart.

With `stores` it also measures what package tools keep once per person: npm, pnpm, Yarn, Bun, pip, uv, NuGet, Cargo,
Gradle, Go, Playwright and Puppeteer, each with the tool's own command where it has one. Hugging Face, LM Studio and Ollama
are `model_store`: a person chose those, so there is a size and no command. Only these known places on Windows are
looked at, where the tool's own variable or a link may have moved them. One that may not or could not be opened is told
without a size and without a command, and its `say` says so. A tool's command clears its store where the
tool's own settings have it: a settings file may name another place than the variables do.

## Rules

- Within a version, a field is only ever added. Readers ignore what they do not know. A new kind of look is a new entry in
  `looks`, with a schema of its own.
- Unknown is null, or an error in words, never zero and never left out.
- `with.repos` takes 1 to 64 full paths on a drive of this PC. A relative path, a network share or a drive letter that
  stands for one is refused, and a worktree or git folder that lies on one is named and left unread.
- A program that asks is not an approval. Nothing here can carry one: what a look finds is evidence, and what follows from it
  stays with the owner ([56](56-worktree-retirement.md)).

## What can follow

Looks for growth, copies, leftovers and links, each when its engine part is on main; an answer to "where is there room for
so many bytes"; events while the pipe stays open. The nightly release does not carry `loomward-native` yet: until then a program that
wants the link needs a build from source. Set `LOOMWARD_COMMIT` when building, so that `hello` can name it.
