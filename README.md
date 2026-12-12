English | [简体中文](README.zh-CN.md)

# Frigate Notify Plus

<p align="center"><img src="docs/img/logo.png" width="120" alt="Frigate Notify Plus logo"></p>

[![GitHub Repo stars](https://img.shields.io/github/stars/izerok/frigate-notify-plus)](https://github.com/izerok/frigate-notify-plus) [![Latest tag](https://img.shields.io/github/v/tag/izerok/frigate-notify-plus)](https://github.com/izerok/frigate-notify-plus/releases) [![License: MIT](https://img.shields.io/github/license/izerok/frigate-notify-plus)](LICENSE) [![Go version](https://img.shields.io/github/go-mod/go-version/izerok/frigate-notify-plus)](go.mod)

**Frigate detected something — the notification should say what happened.** Frigate Notify Plus is a notification sidecar for [Frigate](https://github.com/blakeblackshear/frigate) (0.18.x): GenAI event descriptions inside every notification, delivered to the 12 channels you already use; switches, scenes and motion sensors in HomeKit and MQTT; everything configured in the web console — no hand-written YAML, no Home Assistant required.

![Console dashboard (Carbon light)](docs/screenshots/en/status.png)

## Problems it solves

| Problem | Solution |
| --- | --- |
| Notifications are just “person” + snapshot | GenAI title/summary/threat level in the alert; Telegram evolves one message snapshot → text → clip |
| Two pushes per event | “Send after GenAI” holds the alert and sends once, with a timeout fallback |
| No mute button when it matters | Telegram inline buttons: mute 1 hour / until morning / everything, undoable |
| Bark is text-only without a public URL | Bark carries the snapshot via public_url, or the Frigate LAN address at home |
| Switches crowding HomeKit | Hide/show each switch individually, same accessory kept, MQTT/console unaffected |
| A camera died silently | Disconnect alerts for Frigate/MQTT/cameras, debounced, with recovery notices |
| Broke the config, no way back | Automatic backups (newest 20), one-click restore, rollback on failure |
| Leaving home means flipping five switches | One-tap scenes + per-switch schedules; scenes trigger HomeKit automations |
| No idea if alerts went out | Delivery state, filterable/exportable history, daily/weekly statistics digests |
| “Why didn't it notify me?” | Delivery ledger: every suppression (quiet, zone/label/score, cooldown, mute, switch off, no channel) is recorded with its reason and the gate chain; partial channel failures show per channel |
| Buttons only on Telegram | One ack/snooze/silence model on Telegram, ntfy and Gotify — honestly: ntfy/Gotify taps call the console from the phone, so they need the same LAN, a VPN, or a public HTTPS reverse proxy, and Gotify buttons show only in its web UI ≥ 3.2.0, not the Android app |
| Bark stacks a second push for GenAI | Bark updates in place by default (stable id; needs Bark app ≥ 1.5.2, bark-server ≥ 2.2.5), and an ack elsewhere syncs the Bark copy |
| Routing can't say “low threat, quiet channel only” | Threat bands (`min_threat`/`max_threat`, unknown threat never matches a capped rule), rule on/off, strict `no_match: none`, and Frigate semantic triggers routed by name/score |
| Restoring a backup is a leap of faith | Restore rehearsal first (integrity, offline config validation, diff, blockers — nothing touched), plus a redacted export for sharing that cannot be restored |
| No idea a new version exists | Console update banner (checks GitHub releases every 6h, never self-updates, can be turned off) and optional Prometheus `/metrics` (off by default) |
| The daily summary only retells events | Digest 2.0: scheduled GenAI summaries merge the delivery-ledger narrative (sent/suppressed and why, acks, channel failures), fall back chat → summarize → stats → event list with the source labelled, and can be previewed before they send |
| Noisy camera, no evidence to tune with | Mark alerts useful/false-alarm (Telegram/ntfy/Gotify buttons or the console), get a noise report with marking coverage, and deterministic rule proposals — **never applied silently**: you approve each one, with backup and rollback |
| “Why so many alerts last night?” | Ask the notifications: structured ledger queries with facts and evidence entries, plus an optional manually triggered GenAI answer grounded in those entries and labelled as such |
| Frigate profiles need Home Assistant to schedule | Profile card in the console (active state, switch/deactivate over MQTT, no Frigate admin session), scenes can bind a profile so scene schedules double as profile schedules; state-classification and audio (smoke alarm, glass break…) rules notify as signals, and face/plate/object classification writes back onto the ledger entry |

## Install

You need Frigate 0.18.x reachable on your LAN and Docker. GenAI features need a [GenAI provider](https://docs.frigate.video/configuration/genai/) with the `descriptions` role in Frigate. GHCR and Docker Hub carry the same build (amd64 + arm64):

```bash
docker run -d --name frigate-notify-plus --network host \
  -v /srv/frigate-notify-plus:/data \
  -e TZ=Asia/Shanghai \
  ghcr.io/izerok/frigate-notify-plus:v0.4.0
# Docker Hub: zerozzcc/frigate-notify-plus:v0.4.0
```

Open `http://<host>:8000` and follow the three-step first-run guide. All state lives in the mounted `/data`; upgrading is an image-tag swap. Compose and offline tarball: see the [install docs](docs/install.md).

> [!WARNING]
> The console has no password by default and is LAN-only (an optional password can be enabled). Do not expose port 8000 to the internet.

## Screenshots

![Switches, scenes and motion sensors (Carbon light)](docs/screenshots/en/controls.png)

Seven themes × manual light/dark (Carbon light above). More in [docs/screenshots/en/](docs/screenshots/en/).

## Documentation

Full site: **https://izerok.github.io/frigate-notify-plus/**

- [Configuration reference](docs/config/file.md) · [Switches & HomeKit](docs/config/controls.md) · [Message templates](docs/config/templates.md)
- [REST API](docs/api.md) (interactive docs at `:8000/docs`)
- [Changelog](docs/changelog.md) · [Release notes](https://github.com/izerok/frigate-notify-plus/releases)

Bug reports: open an [issue](https://github.com/izerok/frigate-notify-plus/issues) with the version, a redacted config excerpt and the channel error from the status page. Building from source needs Go 1.25+ and the `goolm` tag (`go build -tags goolm .`).

## Origins

This project descends from Matt Schmitz's [0x2142/frigate-notify](https://github.com/0x2142/frigate-notify) (MIT) and is now maintained as its own line: GenAI notifications, the web console, HomeKit/MQTT switches and everything described above are developed here. Early GenAI and Telegram-clip work was informed by public branches from nikosch86 and t1m0thyj, reimplemented from scratch.

## License

MIT — see [LICENSE](LICENSE). Copyright (c) 2023-2026 Matt Schmitz.
