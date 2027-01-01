# Rust rewrite (branch `rewrite/rust`)

This branch keeps the Go implementation untouched and adds the Rust
workspace next to it (SPEC §0 decision 8: long branch + separate tag
line; `main`/`latest` stay Go until GA).

- Workspace: `crates/fnp-*` (10 crates, edition 2024, toolchain pinned
  in `rust-toolchain.toml`, `Cargo.lock` committed).
- Frontend placeholder: `web/` (Svelte 5 lands in M1 R3).
- Migration corpora: `fixtures/` (see its README).
- CI: `.github/workflows/rust-ci.yml` (fmt/clippy/test; size gate is a
  placeholder until R4).
- Current milestone: M1 R2 judgement + 7 channels (MQTT ingest,
  minimal judgement, Telegram/Bark/ntfy/Gotify/Discord/Webhook/SMTP,
  scheduled summaries, ledger, template subset). Version
  `v1.0.0-rs.1` is the M1 prerelease line; R2 alone is not a release
  and does not promise in-place upgrade of existing installs.
  Frontend lands in R3; HomeKit stays Null in M1.

Run locally:

```sh
cargo run -p fnp-bin -- --data-dir /path/to/data --port 8000
# GET /api/capabilities, /api/v1/config, /api/v1/migration-report
```
