# Rust rewrite (branch `rewrite/rust`)

This branch keeps the Go implementation untouched and adds the Rust
workspace next to it (SPEC §0 decision 8: long branch + separate tag
line; `main`/`latest` stay Go until GA).

- Workspace: `crates/fnp-*` (10 crates, edition 2024, toolchain pinned
  in `rust-toolchain.toml`, `Cargo.lock` committed).
- Frontend: `web/` (Svelte 5, simple 5 pages + wizard + advanced
  5 groups / 11 pages).
- Migration corpora: `fixtures/` (see its README).
- CI: `.github/workflows/rust-ci.yml` (fmt/clippy/test; size gate is a
  placeholder until R4).
- Current milestone: M2 advanced engine — full judgement funnel
  (silence layers incl. standing `alerts.mute.*` config mute, visit
  merge, incident grouping, threat routing, GenAI hold/update,
  escalation, fallback, recap, re-remind, signals), ledger
  (query/export/feedback/noise/structured ask), switch system
  (slug/MQTT topics/HA discovery), change-preview replay with
  explicit unknown dimensions, advanced UI, Go template parity
  (780 differential renders, zero output divergence), shadow
  harness at 34 cases. Version `v1.0.0-rs.2` is the M2 prerelease
  line; it does not promise in-place upgrade of existing installs.
  The remaining 5 channels, retry queue/backfill, backup/restore
  and diagnostics are M3; HomeKit protocol is M4 (Null until then,
  `homekit/` untouched).

Run locally:

```sh
cargo run -p fnp-bin -- --data-dir /path/to/data --port 8000
# GET /api/capabilities, /api/v1/config, /api/v1/migration-report
```

Prerelease packaging: `Dockerfile.rust` (scratch, non-root, musl
static binary staged by `.github/workflows/docker-rust.yml` from
native amd64/arm64 runners), multi-arch images on GHCR + Docker Hub
tagged `v1.0.0-rs.2` / `rust-edge` (never `latest`), GitHub
prerelease tar assets with `sha256sums.txt`, size gates in CI.
User-facing notes: `docs/rust-prerelease.md` (no in-place upgrade
promise; rollback = Go image + original data dir).
