# native/ — Tauri 2 desktop shell (seam notes; the root `AGENTS.md` governs)

- Excluded from the root workspace: always pass `--manifest-path native/Cargo.toml`.
- Gate: stage the Ask sidecar with `py -3 scripts/build_broker.py`, then `cargo build`, `cargo test` and
  `cargo clippy --all-targets -- -D warnings` (each with the manifest path), then
  `native/target/debug/loomward-desktop.exe --self-test`. `native/tests/webview2_probe.py` drives the real window. To try a feature by hand without the owner, use
  `py -3 scripts/try_desktop.py start --grant <a folder you made under .loomward/>`, then `run <snippet.py>`
  (Playwright `page`, `call`, `shot`) and `stop`: scratch state, the native picker driven for you, works minimised.
- IPC is `lw_call`/`lw_events` only; file dialogs stay Rust-side and a chosen path never crosses IPC.
