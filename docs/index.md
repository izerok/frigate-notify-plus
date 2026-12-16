# Docs for Frigate Notify Plus

Hi there, you've found the documentation site for [izerok/frigate-notify-plus](https://github.com/izerok/frigate-notify-plus). Thanks for your interest in the project!

If you get value out of this tool, please let me know by leaving a star:  <a class="github-button" href="https://github.com/izerok/frigate-notify-plus" data-icon="octicon-star" data-show-count="true" aria-label="Star izerok/frigate-notify-plus on GitHub"></a>

## About the Project

Frigate Notify Plus is a simple app designed to send notifications from [Frigate](https://github.com/blakeblackshear/frigate) NVR to your favorite platforms. Intended to be used with standalone Frigate installations - Home Assistant not required, MQTT is optional but recommended.

It includes GenAI review descriptions in notifications, a built-in Web UI console (port 8000) for configuring everything in the browser, per-camera cooldowns, routing rules, threat-level priorities, per-camera mute, scheduled GenAI summaries, an hourly notification cap, and the Bark notification channel. Since v0.3.0 it also keeps a delivery ledger (every sent, partially failed and held-back alert with its reason), one acknowledge/mute action model across Telegram, ntfy and Gotify (Bark updates in place instead), threat-band and semantic-trigger routing, backup restore rehearsal with a redacted export, a version-update banner, and optional Prometheus metrics. Since v0.4.0 ("digest & feedback") scheduled GenAI summaries merge the ledger narrative with a labelled fallback chain and a send-free preview, alerts can be marked useful/false-alarm feeding a noise report and human-approved rule proposals (never silent auto-tuning), the ledger can be asked structured questions with an optional grounded GenAI answer, and Frigate profiles plus state-classification/audio signals are first-class: profile switching from the console and scene schedules, signal rules, and face/plate/object-classification write-back onto ledger entries. Since v0.5.0 the console is reorganised by task into four groups — Monitor (Overview / Delivery ledger / Feedback & noise), Control (Switches & scenes), Configure (Channels / Notification policy / Frigate connection / Message templates) and System (Backup & security / App & appearance): the Overview fits one screen with a Needs-attention zone on top, Notification policy merges routing, general, GenAI, threat-priority and quiet-hours settings into four tabs with one unified save bar, Switches & scenes is the daily operation surface while one-time setup (HomeKit pairing, MQTT topic docs, MQTT demo) lives in Backup & security and the Frigate profile card on the Frigate connection page. The settings directory page is gone, settings search is global, and every old hash route redirects to its new home. Backend and config format are unchanged. Since v0.6.0 ("usability polish" round 1) the console feedback layer is rebuilt — toast queue with Undo, optimistic controls with rollback, plain-language errors and a stale-data banner when the backend dies, no phantom-dirty on old configs, themed confirms with modal focus management — search is fully keyboard-driven (Ctrl/Cmd+K, mobile entry), stat cards/ledger chips/rows deep-link into filters, mobile touch targets are ≥44px, policy rule cards collapse to summaries, and rhythm details (hover states, button-height tokens, aligned switch toggles, really-compact density, MQTT topic copy buttons, unified mute/camera terminology) are polished; the Yexun light sidebar flips with the shell. Since v0.7.0 ("thorough optimization" round 2) the design system converges (7-level type tokens, 4px spacing grid, semantic colour rules), field help folds behind "?" with a show-all-help toggle (policy page 4000px → ~1900px), Needs attention gains direct-fix actions, channel test-send is persistent in the card header, search gains aliases, and mobile/tablet are completed (switch labels never crushed, 721–1024px icon rail, bottom-sheet confirms, pull-to-refresh, 12px font floor). Console-only: zero backend/config migration. Frigate 0.18.4 compatibility was checked against the official 0.18.3/0.18.4 security-only release notes: no API/MQTT breakage, no code change needed.

![Console overview (Carbon light)](screenshots/en/dashboard.png)

![Notification policy (Carbon light)](screenshots/en/policy.png)

## Features

**Event Polling**

- MQTT
- Direct via Frigate API

**Notification Methods**

- Bark
- Discord
- Gotify
- Matrix
- Mattermost
- Ntfy
- Pushover
- Signal
- SMTP
- Telegram
- Webhook
- And many others via the [Apprise API](https://github.com/caronc/apprise-api)

**Since v0.3.0**

- Delivery ledger with held-back reasons and decision steps;
- v0.12.0 first-run & failure round: the wizard saves MQTT host/port separately (optional broker login in the wizard, port field on the Frigate connection page) and broken host:port server values in existing configs are normalised on load/save; mobile shows one page per route with a fresh phone landing on the wizard; disconnects state their impact, last event and downtime in Needs attention; dashboard numbers carry time windows; brand/English truncation fixed; undo for false-alarm marking and scene switches, Add channel at the top of the channels page, two-line ledger titles, session-expired dialog that says edits are kept, password confirm + show/hide. Zero new config keys ack/mute buttons on Telegram, ntfy and Gotify; Bark updates in place
- Threat-band and semantic-trigger routing; backup restore rehearsal and redacted export; update banner; optional Prometheus `/metrics`
- Scheduled summaries with ledger narrative and preview; useful/false-alarm feedback, noise report and human-approved rule proposals; Ask the notifications
- Frigate config-set (Profile) switching from the console and scene schedules; state-classification/audio signals
- Four-group console (Monitor / Control / Configure / System) with old-route aliases, toast Undo, optimistic controls, Ctrl/Cmd+K search

**Since v0.8.0 / v0.9.0 / v0.10.0 / v0.11.0 / v0.12.0 / v0.13.0 / v0.14.0 / v0.15.0 / v0.16.0 / v0.17.0 / v0.18.0 / v0.19.0 / v0.20.0 / v0.21.0 / v0.22.0 / v0.23.0**

- v0.8.0 interaction round: content-sized skeletons (CLS < 0.1), pull-to-refresh that matches its threshold, keyboard focus never dropped, human save diffs
- v0.9.0 learning-cost round: visible wizard test failures with back-to-fix, search that understands pinyin/typos/colloquial words, empty states with next-step buttons, lazy page init + gzip/ETag console
- v0.10.0 learning-cost round 2: product definition on the wizard first screen, setup-state pill, anti-flood pace for new installs (existing configs untouched), completion security card, channel picker hints, seeded scheduled-summary/Ask/config-set entries, common-items policy directory, plain-language terminology across UI and docs
- v0.23.0 clock-visible + numbers-reconciled round: quiet hours, timed mute, the statistics digest and Backup & security show the server timezone and current server time they run on and warn when this device's timezone differs (a container without `TZ` is UTC; explanation only, gating unchanged); the overview 24-hour trend draws from the ledger's new `sent_by_hour` buckets (sent+partial), the same source as the disturbance card, instead of the newest-100 mirror that undercounted busy days; a failed ledger summary shows error+retry in the chips and why-not bar, and a failed forced update check says so instead of looking freshly up to date; symptom search learns no image, delay, no description, severe/people only, plate, audio, button, timezone, forgot password, export/import config, transcode, callback, config set, disconnect, test notification and daily summary (zh+en); terminology settles on 断联 and every toast carries an explicit kind. Zero migration, no new config keys
- v0.22.0 silence-explained + backfill round: an update swallowed by a timed mute or channel quiet hours gets a plain-word ledger reason (update never sent, original message unchanged; held first alerts named separately) and the silence-end recap counts swallowed updates; the timed-mute card folds out a four-layer table (timed mute / global quiet hours / channel quiet hours / switches) that honestly notes global quiet hours stop new events only today, behaviour unchanged pending a decision; opt-in MQTT review backfill (off by default) replays the reconnect/startup gap through current gates, at most 5 entries within 45 minutes, overflow folded into one summary, ledger-known reviews skipped, recovered/skipped/expired counts on overview, card and ledger; search learns missed alert / backfill / update not sent. Zero migration
- v0.21.0 manual-exit round: pending resends listed per entry on the delivery card with Retry now (skip the backoff; gates and per-profile order still apply) and Cancel this one (ledger records the manual cancellation; also clears a paused queue while off); channel status counts consecutive failures, reset on success, and the overview sentence carries the streak; search learns retry now / cancel resend / consecutive failures. Zero new config keys, zero migration
- v0.20.0 delivery-layer round: failures write back to history with a classified, redacted reason and four honest states (delivered / waiting to redeliver / failed / expired); an opt-in retry queue (off by default, 6h/100 entries, backoff + Retry-After, at-least-once so one repeat is possible; SMTP/Pushover-emergency/tests/GenAI updates never queue); external heartbeat card with masked URL, saved-address-only test ping, real failure state and hot reload; disconnect state persists across restarts with an optional long-outage reminder (default never). New keys optional, zero migration
- v0.19.0 delivery-closure round: three opt-ins, all off by default — silence-end recap (one summary when a mute or quiet hours end, nothing held back means nothing sent), standby rerouting (one hop to a standby profile only when the primary failed and nothing else delivered, never a duplicate ring), and Critical re-reminders (repeat a delivered Critical alert until acknowledged, muted or capped, hard caps on interval/repeats/hourly rate). New keys optional, zero migration
- v0.18.0 honest-state round: mute/unmute/rollback repaint every overview surface in the same frame (fake-green 30s → 0s, yellow "All muted until HH:MM" pill), optional mute reason with expiry shown everywhere (quick mute still one tap), no-channels pill neutral grey instead of green, sentinel "OK now" turning yellow on today's failures, per-channel threat→interrupt preview from current form values, policy "what if" replay of yesterday's sent alerts before saving (simulated 20 → about 2), mobile menus flip up, controls ≥32px, wizard step 4 one primary action, save button dirty count. Zero new config keys, zero migration
- v0.17.0 one-visit-one-alert round: same camera+label repeats merge inside a quiet window with one summary when activity stops (Quiet/Balanced/Sensitive/Off instead of seconds; 20-in-10-min flood → 1 + 1 summary), existing cooldown configs keep their rhythm until a level is chosen, ledger "why not lately" aggregate strip with one-tap reason filter, silent-failure sentinel strip (Frigate/MQTT/cameras/channels, green-yellow-red, downtime), first-screen three questions on the overview. One new optional key `alerts.general.visit_merge`, zero migration
- v0.16.0 say-it-once round: wizard pace card truly pre-selects (cooldown 60s + cap 30/hour written even untouched, state derived from saved config), overview deduplicated (each fact once, page 1313→1219px), Ask in one tap, unknown/stale neutral grey never fake-green with a single first-load error card, policy leads with cooldown/cap, mobile Cancel on top, language-switch focus restore, row-menu second tap fixed, Review/Alert plain words, location-first title preset. Zero new config keys
- v0.15.0 honesty round: today's failures in Needs attention with one time window and deduplicated KPIs, version single source of truth with a release gate, anti-spam starter values for non-wizard first channels (zero migration), diagnostic bundle 2.0 one tap from every error surface, capability matrix reachable by anchor/search/wizard line, mobile policy without the chip wall, Ask filters folded, per-dispatch test outcomes by test id. Zero new config keys
- v0.14.0 community-learning round: overview four-question strip (connection / right now / last delivery / needs you) and a last-24-hours disturbance card with the noisiest camera, a 12-channel capability matrix with the trust line beside it, three-part test failures (what happened / what is still safe / next step) and a paused-aware ledger empty state. Zero new config keys
- v0.13.0 ops & interaction round: Logs & diagnostics card with redacted log tail and one-click diagnostic bundle, ops search aliases （日志/诊断/迁移/换手机/导出/MQTT 设置）, backup Preview & restore naming with plain-word contents and visible Download, upgrade banner steps + back-up-first, version card with latest/last-checked/check-now, cooldown unified naming with minute presets, wizard prepare-ahead + GenAI prerequisite, mobile menu clamping, row-menu exclusion, visible toast queue with Alt+Z undoing the newest, modal scroll lock/backdrop dismiss/mobile bottom sheet. Zero new config keys
- v0.11.0 trust & usability round: saves are synchronous and truthful (failed writes say so, edits kept, retry works), save conflicts return 409 with a three-way choice instead of silent overwrite, channel health recovers on the next success, every error carries a classified cause + next step, Chinese/English switching re-renders the whole console with zero residue, notification language is its own setting (default Chinese), search understands symptoms, the wizard test step and first real alert have persistent states, ledger rows jump to the fixing setting, mobile quick controls come first with Ask presets. Zero config migration

Task docs: [Console map](console.md) · [Delivery ledger](ledger.md) · [Action buttons](actions.md) · [Scheduled summaries & feedback](digest-feedback.md) · [Ask](ask.md) · [Config sets & signals](profiles.md). Chinese task docs live on the [documentation site](https://izerok.github.io/frigate-notify-plus/docs/zh/).

**Other**

- Aliveness monitor via HTTP GET (for use with tools like [HealthChecks](https://github.com/healthchecks/healthchecks) or [Uptime Kuma](https://github.com/louislam/uptime-kuma))


!!! tip
    If you use this code & have any specific feature requests - please feel free to open an [issue](https://github.com/izerok/frigate-notify-plus/issues) with the details of what you would like to see added!

<script async defer src="https://buttons.github.io/buttons.js"></script>

<br/>
