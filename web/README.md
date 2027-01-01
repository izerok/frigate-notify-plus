# web — simple-mode SPA (M1 R3)

Svelte 5 + Vite + TypeScript. Routes `/simple/*`, `/advanced/*`,
`/wizard/1..4`. `dist/` is committed and embedded into `fnp-api` with
rust-embed (hashed assets immutable, index no-cache, SPA fallback for
non-`/api`, pre-compressed `.gz`, self-hosted CSP, no external assets).

```sh
corepack pnpm install --frozen-lockfile
corepack pnpm run typecheck   # zh/en key parity = compile error
corepack pnpm run audit:vocab # simple-mode vocabulary audit (SPEC §1.4)
corepack pnpm run build       # vite build + gzip precompress + 400KB budget
node scripts/shots.mjs <out>  # visual-verification screenshots (needs a
                              # Chromium; set CHROME=/path/to/chrome)
```

After changing frontend source, rebuild and commit `dist/` together —
CI fails if the committed dist is stale, so the binary never embeds an
old bundle. Mode/theme live in device localStorage; language follows
config (`alerts.general.language`).
