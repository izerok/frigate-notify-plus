# Rust rewrite (branch `rewrite/rust`)

This branch keeps the Go implementation untouched and adds the Rust
workspace next to it (SPEC §0 decision 8: long branch + separate tag
line; `main`/`latest` stay Go until GA).

- Workspace: `crates/fnp-*` (11 crates, edition 2024, toolchain pinned
  in `rust-toolchain.toml`, `Cargo.lock` committed).
- Frontend: `web/` (Svelte 5, simple 5 pages + wizard + advanced
  5 groups / 11 pages).
- Migration corpora: `fixtures/` (see its README).
- CI: `.github/workflows/rust-ci.yml` (fmt/clippy/test; size gate is a
  placeholder until R4).
- Current milestone: M4 — on top of M3, a self-built HomeKit HAP
  bridge (`crates/fnp-homekit-hap`: SRP pairing, encrypted sessions,
  event subscriptions, mDNS `_hap._tcp` on port 51826; no
  third-party HomeKit library) publishes switches/scenes/motion
  sensors with the Go aid table, console pairing QR/setup code,
  forget-pairings/reset-identity, and `homekit_enabled` as the fuse
  (off = bridge stopped, mDNS withdrawn). rc.2 also fixes first-run:
  an unconfigured install opens the setup wizard instead of failing
  boot on the cameras endpoint, the cameras switch-state contract
  (switch_slug/switch_enabled/enabled_in_frigate/excluded joined
  server-side), and the Carbon theme (light default, light/dark/
  follow-system). Real iPhone/HomePod pairing is not
  yet device-verified. M3 — on top of the M2 advanced engine (full
  judgement funnel, ledger, switch system, change-preview replay,
  advanced UI, Go template parity at 780 differential renders,
  shadow harness at 34 cases), M3 completes all 12 channels
  (Pushover/Apprise/Mattermost/Matrix/Signal; Matrix E2EE is a
  cut-face exception that fails explicitly), the redelivery queue
  with standby reroute, MQTT backfill, disconnect alerts, external
  heartbeat, backup/restore + passphrase-sealed export,
  diagnostics bundle, Telegram/ntfy/Gotify action buttons
  (fn2 signed callbacks, fn1 legacy still accepted), Frigate
  profile read/write, update banner and the graphical link
  diagnostics page. Version `v1.0.0-rc.2` is the M4 release
  candidate; it does not promise in-place upgrade of existing
  installs. `homekit/` holds the bridge identity/pairings: plain
  backups exclude it, the sealed export/import moves it.

Run locally:

```sh
cargo run -p fnp-bin -- --data-dir /path/to/data --port 8000
# GET /api/capabilities, /api/v1/config, /api/v1/migration-report
```

Prerelease packaging: `Dockerfile.rust` (scratch, non-root, musl
static binary staged by `.github/workflows/docker-rust.yml` from
native amd64/arm64 runners), multi-arch images on GHCR + Docker Hub
tagged `v1.0.0-rc.2` / `rust-edge` (never `latest`), GitHub
prerelease tar assets with `sha256sums.txt`, size gates in CI.
User-facing notes: `docs/rust-prerelease.md` (no in-place upgrade
promise; rollback = Go image + original data dir).
