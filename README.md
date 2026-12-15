English | [简体中文](README.zh-CN.md)

# Frigate Notify Plus

<p align="center"><img src="docs/img/logo.png" width="120" alt="Frigate Notify Plus logo"></p>

[![GitHub Repo stars](https://img.shields.io/github/stars/izerok/frigate-notify-plus)](https://github.com/izerok/frigate-notify-plus) [![Latest tag](https://img.shields.io/github/v/tag/izerok/frigate-notify-plus)](https://github.com/izerok/frigate-notify-plus/releases) [![License: MIT](https://img.shields.io/github/license/izerok/frigate-notify-plus)](LICENSE) [![Go version](https://img.shields.io/github/go-mod/go-version/izerok/frigate-notify-plus)](go.mod)

**Frigate detected something — the notification should say what happened.** Frigate Notify Plus is a notification sidecar for [Frigate](https://github.com/blakeblackshear/frigate) (0.18.x): GenAI event descriptions inside every notification, delivered to the 12 channels you already use; switches, scenes and motion sensors in HomeKit and MQTT; everything configured in the web console — no hand-written YAML, no Home Assistant required.

![Console overview (Carbon light)](docs/screenshots/en/dashboard.png)

**Watch the 83-second tour** — first-run setup, channels, switches & scenes, the delivery ledger, and search:

[![Watch the Frigate Notify Plus tour video](docs/img/video-cover-en.png)](https://github.com/izerok/frigate-notify-plus/releases/download/v0.10.0/frigate-notify-plus-en.mp4)

## Problems it solves

| Problem | Solution |
| --- | --- |
| One visitor pacing at the door sends twenty alerts, a silent MQTT drop means no alerts and no sign of it, and "why didn't it notify me" means digging through logs | v0.17.0 one-visit-one-alert round: repeat alerts for the same camera and label inside a quiet window merge into one, and when the activity stops a single summary says how long it lasted and how many times it fired — pick Quiet / Balanced / Sensitive / Off on the policy page instead of tuning cooldown seconds (simulated flood: 20 alerts in 10 minutes → 1 + 1 summary on Balanced); existing configs that already set a cooldown keep their exact rhythm untouched until a level is chosen explicitly, then both gates stack with cooldown semantics unchanged; the ledger top now answers "why not lately" with the top held-back reasons of the last 24h and the failure count, one tap to filter, and every held-back row keeps its plain-words reason and fix shortcut (visit-merged rows included); a silent-failure sentinel strip on the overview shows Frigate / MQTT / cameras / channels in one green-yellow-red language, with how long anything has been down; and the overview opens with three questions — anything to handle, mute state, what was sent last — answered in three seconds. One new optional key (`alerts.general.visit_merge`), zero migration |
| The wizard pace card looks pre-selected but writes no hourly cap, the overview repeats every fact 3-4 times, Ask takes two taps, stale state still glows green | v0.16.0 say-it-once round: the wizard pace card is now a true pre-selection — finishing without touching it writes cooldown 60s + hourly cap 30 in the same save (hourly 0→30, still one PUT), and the pre-selected state is derived from your saved config, so re-running the wizard never rewrites existing values; the overview says each fact once (needs-attention 3→1 mentions, last delivery 2→0 outside the list, today's 10 failures 4→2, page 1313→1219px); Ask opens in one tap and focuses the input; unknown/stale state is neutral grey and says "status unknown" instead of green "all normal", and a first load with the backend down shows one error card instead of an empty alarm box plus skeletons plus duplicate errors; policy puts cooldown/cap first (first screen), language/title move to "Copy & language"; mobile delete sheets put Cancel on top, switching language closes the menu and restores focus, row menus no longer swallow the second tap; Review/Alert gets a plain-words line and the title field gets a location-first one-tap preset. Zero new config keys |
| It says "system OK" while deliveries fail, the binary reports the wrong version, non-wizard installs flood, tests can fake success | v0.15.0 honesty round: today's failures count as needs-attention and every overview number shares one time window (no fact told twice); the version is a single source of truth injected from the release tag with a CI gate, after v0.14.0 reported v0.13.0; a first channel added by quick add, preset or YAML import gets the wizard's anti-spam starter values (60s cooldown, 30/hour cap, disconnect alerts on, no GenAI idle summary — existing installs untouched); test sends report their own per-channel outcome by test id (partial failures name the channels, Frigate unreachable fails explicitly); the diagnostic bundle carries channel states, last errors and recent failed deliveries, one tap from every error surface; the capability matrix is reachable by anchor chip, search （能力/snapshot/update-in-place) and a wizard capability line; mobile policy leads with real settings, Ask folds its filters. Zero new config keys |
| Overview never answers "am I OK right now", no idea how much it buzzed you, channel differences learned by trial and error, test failures are raw provider errors | v0.14.0 community-learning round: the overview opens with a four-question strip (connection / right now / last delivery / needs you, each drilling to its fix) and a last-24-hours disturbance card from the real ledger (sent / held back / failed + the noisiest camera, one tap to its alerts or cooldown tuning); the channels page shows a capability matrix for all 12 channels (snapshot / buttons / silent-priority / update-in-place, degradations spelled out) with the trust line beside it (keys stay local, masked, redacted in logs, no telemetry); every test failure follows what happened / what is still safe / next step with a go-fix action; the paused ledger empty state says unsent is expected. Zero new config keys |
| Notifications are just “person” + snapshot | GenAI title/summary/threat level in the alert; Telegram evolves one message snapshot → text → clip |
| Two pushes per event | “Send after GenAI” holds the alert and sends once, with a timeout fallback |
| No mute button when it matters | Telegram inline buttons: mute 1 hour / until morning / everything, undoable |
| Bark is text-only without a public URL | Bark carries the snapshot via public_url, or the Frigate LAN address at home |
| Switches crowding HomeKit | Hide/show each switch individually, same accessory kept, MQTT/console unaffected |
| A camera died silently | Disconnect alerts for Frigate/MQTT/cameras, debounced, with recovery notices |
| Broke the config, no way back | Automatic backups (newest 20), one-click restore, rollback on failure |
| Leaving home means flipping five switches | One-tap scenes + per-switch schedules; scenes trigger HomeKit automations |
| No idea if alerts went out | Delivery state, filterable/exportable ledger, daily/weekly scheduled summaries (statistics version) |
| “Why didn't it notify me?” | Delivery ledger: every held-back alert (quiet hours, zone/label/score, cooldown, mute, switch off, no channel) is recorded with its reason and decision steps, and the ledger row jumps straight to the setting that fixes it; partial channel failures show per channel |
| Buttons only on Telegram | One ack/mute model on Telegram, ntfy and Gotify — honestly: ntfy/Gotify taps call the console from the phone, so they need the same LAN, a VPN, or a public HTTPS reverse proxy, and Gotify buttons show only in its web UI ≥ 3.2.0, not the Android app |
| Bark stacks a second push for GenAI | Bark updates in place by default (stable id; needs Bark app ≥ 1.5.2, bark-server ≥ 2.2.5), and an ack elsewhere syncs the Bark copy |
| Routing can't say “low threat, quiet channel only” | Threat bands (`min_threat`/`max_threat`, unknown threat never matches a capped rule), rule on/off, strict `no_match: none`, and Frigate semantic triggers routed by name/score |
| Restoring a backup is a leap of faith | Restore rehearsal first (integrity, offline config validation, diff, blockers — nothing touched), plus a redacted export for sharing that cannot be restored |
| No idea a new version exists | Console update banner (checks GitHub releases every 6h, never self-updates, can be turned off) and optional Prometheus `/metrics` (off by default) |
| The daily summary only retells events | Scheduled summaries merge the delivery-ledger narrative (sent/held back and why, acks, channel failures), fall back chat → summarize → stats → event list with the source labelled, and can be previewed before they send |
| Noisy camera, no evidence to tune with | Mark alerts useful/false-alarm (Telegram/ntfy/Gotify buttons or the console), get a noise report with marking coverage, and deterministic rule proposals — **never applied silently**: you approve each one, with backup and rollback |
| “Why so many alerts last night?” | Ask the notifications: structured ledger queries with facts and evidence entries, plus an optional manually triggered GenAI answer grounded in those entries and labelled as such |
| Settings sprawled over three maps, rules in five pages | v0.5.0 console IA: four groups (Monitor / Control / Configure / System), one-screen Overview with Needs attention on top, Notification policy merges routing/general/GenAI/threat/quiet into four tabs with one save bar, Switches & scenes is the daily operation surface while one-time pairing/MQTT setup lives in Backup & security — old bookmarks keep working via route aliases, backend and config format unchanged |
| Clicked, but did it happen? | v0.6.0 usability polish: toast queue with Undo, optimistic controls with rollback, plain-language errors + stale-data banner when the backend dies, Ctrl/Cmd+K search with full keyboard flow, dead clicks wired to ledger filters, ≥44px mobile touch targets, compact density that is really compact — and the Yexun light sidebar finally flips with the rest of the shell |
| No logs or diagnostics in the console, backup restore hides behind "Preview", the update banner gives no steps, cooldown has four names and only seconds, mobile menus spill off-screen and Alt+Z undoes the wrong toast | v0.13.0 ops & interaction round: a Logs & diagnostics card (redacted log tail + one-click diagnostic bundle for bug reports) and ops search that lands （日志/诊断/迁移/换手机/导出/MQTT 设置 all reach the right card); backup rows say Preview & restore, list contents in plain words, keep Download visible and warn that backups share the data disk; the update banner carries the three upgrade steps with a back-up-first button, and the version card shows latest/last-checked/check-now with check-failed told apart from up-to-date; every cooldown label says Cooldown and minute presets (1/5/10/30) set the seconds for you; the wizard warns on step 1 what step 3 will need and states the GenAI descriptions prerequisite on step 2; mobile more-actions menus clamp on-screen, row menus are mutually exclusive with Esc/outside close, the toast queue is visible and Alt+Z undoes the newest action, dialogs lock background scroll, dismiss on backdrop tap and dock as a mobile bottom sheet with cancel thumb-closest; zero new config keys |
| Following the wizard defaults leaves MQTT permanently disconnected, phones open on an empty overview, disconnects never say what breaks, dashboard numbers carry no time window | v0.12.0 first-run & failure round: the wizard saves the MQTT host and port separately (non-1883 ports are fillable, optional MQTT username/password in the wizard), and existing configs with a broken host:port server value are normalised on load/save; mobile shows exactly one page per route and a fresh phone lands on the wizard first screen; a disconnect in Needs attention states the impact (new events will not trigger / WebAPI polling takes over / GenAI descriptions pause), the last event and how long it has been down, and the top bar switches to a connection-issue state; every dashboard number is labelled with its window (today / current / this run); the brand name and English subtitles no longer truncate; false-alarm marking and scene switches are undoable, Add channel sits at the top of the channels page, over-long ledger titles clamp to two lines, the session-expired dialog says your edits are kept, and setting a password gets a confirm field with show/hide; zero new config keys |
| Saves claim success without landing, a channel that fails once stays "broken" forever, errors never say what to do next, switching UI language leaves the other language behind, searching by symptom finds nothing | v0.11.0 trust & usability round: a save reports success only after it is on disk (a failed write says plainly that nothing took effect, your edits stay on the page, and Retry really saves); editing in two places at once now ends in a three-way conflict choice (keep editing / overwrite / view latest) instead of a silent overwrite; channel health follows the most recent outcome, so a success clears the alarm and leaves a "last failed …, recovered since" line; every error carries a classified plain-language cause, a next step and where your data stands (key rejected / target not found / rate-limited / provider error / unreachable), test failures jump to the exact field, and validation messages no longer leak internal paths; switching between Chinese and English re-renders the whole console with zero residue, and the notification language is its own setting (Chinese by default, separate from the console UI language); search understands symptoms ("no notification" → the held-back ledger, "too many" → cooldown, "quiet at night" → quiet hours); the wizard's test step has a persistent delivered state and the first real alert gets a waiting card; held-back/failed ledger rows carry a one-tap fix; on mobile quick controls come first, Ask offers preset questions in one tap and no longer auto-opens the keyboard; existing configs need zero migration |
| First screen never says what this is, advanced features hide, one concept has three names | v0.10.0 learning-cost round 2: one-line product definition on the wizard first screen, setup-state pill instead of "System issue" with quiet sidebar subtitles before setup, anti-flood defaults for new installs only (wizard writes a 60s cooldown, or pick timely/quieter on the completion step; existing configs untouched), no-password security card with a set-password shortcut, channel settings vs Frigate config sets (Profile) disambiguated, picker hints for all 12 channels, seeded entries for scheduled summaries / Ask / config sets plus one-time post-wizard tips, common items (cooldown / hourly cap / quiet hours / scheduled summaries) first in the policy directory, plain-language dashboard stat cards, in-page directory on Backup & security with the password card second, terminology settled (mute/quiet hours, ledger, scheduled summary, held back) across UI, README and docs |
| First use fails silently, search only speaks the product's words, the console is heavy | v0.9.0 learning-cost round: wizard test failures are visible with the provider error and a back-to-fix path that edits the same channel (no duplicates), MQTT prefilled from the Frigate host, search understands pinyin/typos/phrases/colloquial words (387-query battery 30% → 100%), empty states carry the next step as a button, touch targets all ≥44px, contrast fixed in all 14 theme/mode combos, template preview honestly labelled as body-only with length caps, lazy page init + chunked lists + gzip/ETag console delivery, nav as real links, Alt+M mute, save conflicts offer reload/overwrite without losing edits |
| Pages jump while loading, taps feel unanswered, saving takes an extra step | v0.8.0 interaction polish: skeletons sized to content (CLS < 0.1 everywhere), pull-to-refresh label matches its threshold and waits for data, keyboard focus never drops (Alt+Z undo), unsaved channels no longer fake a successful test, human save diff with single-field direct save + undo, mobile silence in the first screen, de-noised search ranking |
| The console feels like a wall of text | v0.7.0 thorough optimization: 7-level type tokens, help folded behind "?" (policy page 4000px → ~1900px), Needs-attention direct-fix actions, channel test-send in the header, search aliases, mobile switch labels no longer crushed, tablet icon rail, pull-to-refresh, 12px font floor |
| Frigate profiles need Home Assistant to schedule | Profile card in the console (active state, switch/deactivate over MQTT, no Frigate admin session), scenes can bind a profile so scene schedules double as profile schedules; state-classification and audio (smoke alarm, glass break…) rules notify as signals, and face/plate/object classification writes back onto the ledger entry |

## Install

You need Frigate 0.18.x reachable on your LAN and Docker. GenAI features need a [GenAI provider](https://docs.frigate.video/configuration/genai/) with the `descriptions` role in Frigate. GHCR and Docker Hub carry the same build (amd64 + arm64):

```bash
docker run -d --name frigate-notify-plus --network host \
  -v /srv/frigate-notify-plus:/data \
  -e TZ=Asia/Shanghai \
  ghcr.io/izerok/frigate-notify-plus:v0.17.0
# Docker Hub: zerozzcc/frigate-notify-plus:v0.17.0
```

Open `http://<host>:8000` and follow the four-step first-run guide (Frigate address, event source, first channel, test; the completion step offers a reminder pace and a console-password prompt). `--network host` lets the container reach Frigate/MQTT on your LAN and serve the console (8000), HomeKit (51826) and mDNS directly. All state lives in the mounted `/data`; upgrading is an image-tag swap. Compose and offline tarball: see the [install docs](docs/install.md).

> [!WARNING]
> The console has no password by default and is LAN-only (an optional password can be enabled). Do not expose port 8000 to the internet.

## Console map (v0.17.0)

- **Monitor** — Overview (stat strip, Needs attention, recent alerts, quick controls) · Delivery ledger · Feedback & noise
- **Control** — Switches & scenes (scenes, switch list, timed mute, motion sensors)
- **Configure** — Channels · Notification policy (Sending rules / GenAI / Threat priority / Quiet hours & filters, one unified save) · Frigate connection (incl. the config-set (Profile) card) · Message templates
- **System** — Backup & security (backups, password, version & update check, logs & diagnostics, HomeKit pairing, MQTT topic docs and the MQTT demo) · App & appearance

The old settings directory page is gone; status summaries moved into nav subtitles, settings search is global, and every old hash route (`#/config/general`, `#/config/controls/homekit`, …) redirects to its new home. Mobile bottom bar: Overview / Ledger / Feedback / Switches & scenes / Configure.

## Screenshots

![Notification policy, four tabs one save (Carbon light)](docs/screenshots/en/policy.png)

![Switches & scenes operation surface (Carbon light)](docs/screenshots/en/controls.png)

![Mobile overview (Carbon light)](docs/screenshots/en/mobile.png)

Seven themes × manual light/dark (Carbon light above). More in [docs/screenshots/en/](docs/screenshots/en/).

## Documentation

Full site: **https://izerok.github.io/frigate-notify-plus/**

- [Configuration reference](docs/config/file.md) · [Switches & HomeKit](docs/config/controls.md) · [Message templates](docs/config/templates.md)
- [REST API](docs/api.md) (interactive docs at `:8000/docs`)
- [Changelog](docs/changelog.md) · [Release notes](https://github.com/izerok/frigate-notify-plus/releases)

Bug reports: open an [issue](https://github.com/izerok/frigate-notify-plus/issues) and attach the diagnostic bundle from Backup & security → Logs & diagnostics (version, health, redacted config and recent logs, secrets masked). Building from source needs Go 1.25+ and the `goolm` tag (`go build -tags goolm .`).

## Origins

This project descends from Matt Schmitz's [0x2142/frigate-notify](https://github.com/0x2142/frigate-notify) (MIT) and is now maintained as its own line: GenAI notifications, the web console, HomeKit/MQTT switches and everything described above are developed here. Early GenAI and Telegram-clip work was informed by public branches from nikosch86 and t1m0thyj, reimplemented from scratch.

## License

MIT — see [LICENSE](LICENSE). Copyright (c) 2023-2026 Matt Schmitz.
