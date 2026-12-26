# Contributing

> Agents start at [`AGENTS.md`](AGENTS.md); current status is the latest section of `docs/16-implementation-status.md`.

Read `AGENTS.md` and the implementation status first. Start with one backlog issue and a reproducible fixture. Prefer small, reviewable changes with tests and source-linked claims. Safety, protocol, privacy, elevated privileges and any new mutation capability require explicit design review.

The reference uses Python 3.11+ with no mandatory dependencies; optional process telemetry uses psutil. Run `python scripts/verify.py`. The Svelte app's browser tests (`scripts/verify.py --app`) require Node, `app/node_modules`, Playwright and a Chromium executable. With `cargo` present it also runs the Rust format, workspace tests and clippy; hosted CI builds and tests on Linux and Windows.

For repeated local UI unit runs, `npm --prefix app run test:repeat` re-executes the full suite but
reuses eligible TypeScript/JavaScript/JSON transforms on the same checkout. Use the ordinary
`npm --prefix app test` for the proof of record. The repeat cache stays under `app/node_modules`;
do not share it across checkouts or upload it to CI. See the
[measurements and invalidation controls](evidence/performance/app-unit-repeat-cache.md) before changing the policy.

Use synthetic data in committed tests and screenshots. Do not include personal paths, credentials, model weights, database files, native build artifacts or third-party fonts. Source is AGPL-3.0-only (versions before #396, merged 2026-10-12, were MIT); independently review the licences of any new dependencies/assets. Report exact native builds and tests rather than assuming portability from Linux.

## Licence and the CLA

Contributions are licensed to the project under [CLA.md](CLA.md), which lets the maintainer distribute them under AGPL-3.0-only and, where needed, under other terms (the project is dual licensed). You keep your copyright. Once the CLA check is enabled on the repository, a bot comments on your first pull request and asks you to sign; the check stays red until you do. Maintainer and bot accounts are exempt. Use of the project name by forks and modified versions is covered by [TRADEMARKS.md](TRADEMARKS.md).
