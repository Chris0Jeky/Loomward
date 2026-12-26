# The link: Loomward answers another program on this PC

Status: **implemented, first version**, 2026-12-26. Command `loomward-native link`, contract `loomward.link/1`. It adds
**no file effect, no process effect, no port and no network**: the worktree look is the one of [56](56-worktree-retirement.md).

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

A look tells its findings as it goes, one `part` per repository in the order asked, so what was found survives one that is
cut short:

| Line | Meaning |
|---|---|
| `{"re":"1","progress":{"done":0,"of":1}}` | Before each repository |
| `{"re":"1","part":{...}}` | One repository, as in `loomward.worktrees/1` |
| `{"re":"1","answer":{...}}` | The end: `schema`, `totals`, `repos_unread`, `complete`, `seconds`, `note`. `complete` is false when the time ran out or a repository could not be read |

Looks run one at a time. Four more may wait, the next is refused as `busy`. `hello` and `health` are answered while one runs.

A refusal is `{"re":"1","error":{"code":"...","say":"..."}}`. Codes: `bad_message` (then `re` is null), `unknown_ask`,
`unknown_kind`, `bad_request`, `busy`, `failed`. A line without `re` is an `event`; the only one now is `asleep`, before it
ends for want of questions.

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
