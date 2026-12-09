# Changelog

## [v0.1.4](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.1.4) - Dec 10 2026
 - Custom switches now sync to HomeKit instantly: creating, deleting or renaming a switch adds, removes or renames its accessory live, without restarting the HAP server and without touching pairing (v0.1.3 restarted the bridge on every create/delete and never applied a rename — iOS kept showing the old name)
 - The HAP library is now the `izerok/hap` fork (upstream `brutella/hap` v0.0.35 + public `AddAccessory` / `RemoveAccessory` / `UpdateAccessoryName` / `RefreshConfig` / `Version` / `BridgedAccessories`; the fork also fixes the upstream iid allocator so the upstream `TestConfigHash` failure is gone). `Restart()` remains as the manual fallback, and the console gains "重新同步 HomeKit" (reconcile the bridge with the switch store) and "重启 HomeKit 服务" buttons
 - Per-switch HomeKit sync status in the console: each row shows 已同步 / 正在同步 / 等待同步 / 同步失败（带重试）; the pairing card shows the bridge-level sync state and any sync error; the dashboard widget warns when a switch failed to sync. Sync state is in-memory only (not persisted in `switches.json`) and the `GET /api/v1/controls` rows carry `hk_sync` / `hk_sync_error` / `hk_synced_at`; the bridge status gains `sync_state` / `sync_error` / `restart_state`
 - New endpoints: `POST /api/v1/controls/homekit/resync` (reconcile the running bridge with the switch store) and `POST /api/v1/controls/homekit/restart` (manual bridge restart)

## [v0.1.3](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.1.3) - Dec 09 2026
 - Add notification control switches: a built-in global switch, one switch per camera (created on first sight), and user-defined named switches bound to a camera, all cameras or one channel profile (`telegram#0`); the switch store is the single source of truth, persisted in `switches.json` next to the config file, so a restart restores the last state (previously the global switch reset to ON)
 - Publish switch state to MQTT under `frigate-notify-plus/switch/<slug>/state` (retained, QoS 1) and accept `.../set` commands (never retained, absolute `ON`/`OFF` only), plus a retained `frigate-notify-plus/available` birth/last-will; the existing Frigate MQTT connection is reused, states are republished and subscriptions renewed on every reconnect, and graceful shutdown sends retained `offline`
 - Embed a native HomeKit (HAP) bridge (`brutella/hap` v0.0.35): one bridge ("Frigate Notify") plus one Switch accessory per control switch on :51826, pairing store under `<data-dir>/homekit`, QR code + setup code in the console; PIN/SetupId are randomly generated on first run and persisted, never a default; adding or removing a switch restarts only the HAP server (pairing unaffected)
 - New console page `#/config/controls` (also a settings-directory card, 11 cards) with the MQTT status bar, the HomeKit pairing card, the switch list, a new-switch form and an MQTT demo that really publishes a `set` through the broker and waits for the state echo; the dashboard gains a switch widget in the right rail; dashboard and controls pages poll every 5 seconds
 - Close the four global-switch bypasses: audio-only reviews, GenAI updates and GenAI summaries now respect the global switch (test notifications intentionally still bypass it); a switch-off drop is recorded in history as "全局通知已关闭" / "相机通知已关闭"
 - Fix the dashboard MQTT tile reporting "disconnected" while connected: the backend status is `ok`, the console compared against `connected`
 - The `notif_state` API is now the global switch's alias: it reads and flips the persisted switch, so the change survives restarts and fans out to MQTT and HomeKit

## [v0.1.2](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.1.2) - Nov 26 2026
 - Add outbound proxy support for notification delivery: a global `alerts.general.proxy` (`url` + `no_proxy`) applies to every notification channel and the monitor check-in, and each provider profile accepts its own `proxy` override — empty follows the global proxy, `direct` forces a direct connection, or a proxy URL of its own (`http://`, `https://`, `socks5://` or `socks5h://`, optionally with credentials)
 - The Frigate server itself is never proxied: its host is always on the bypass list, the `no_proxy` list also covers SMTP deliveries, and Frigate-bound requests keep following the Frigate HTTP contract
 - No silent fallback: when the proxy is unreachable the delivery fails and the error names the proxy; proxy credentials are masked in logs, validation errors and the Web UI save-diff preview

## [v0.1.1](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.1.1) - Nov 26 2026
 - Add a chat digest for scheduled GenAI summaries: Frigate's chat endpoint composes the window's events into one chronological digest, each schedule can carry a custom prompt, and a fallback ladder (chat -> summarize when the window has concerns -> per-event list -> "no activity" line) makes sure a digest is always delivered
 - Fix chat requests bypassing the shared Frigate HTTP contract: they now go through `util.HTTPPostFrigate` with the login session and `ignoressl` support, so digests work when Frigate authentication is enabled or Frigate serves a self-signed HTTPS certificate
 - Fix a slow summary run swallowing a neighbouring schedule for the whole day: due schedules are now marked fired at dispatch and each runs in its own goroutine
 - Fix Frigate's canned "maximum tool call iterations" reply being delivered as the digest: a chat response with `finish_reason=length` is now treated as a failure and falls back
 - Fix a race in the notification status counters when sends run concurrently (counters now guarded by a mutex)

## [v0.1.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.1.0) - Nov 25 2026
 - First release on this fork's own version line: Frigate Notify Plus no longer follows upstream frigate-notify versioning — the `v0.5.4-webui.*` prerelease series ends at `v0.5.4-webui.15`, and the app now reports itself as `v0.1.0`
 - Redesign the Web UI console: sidebar shell with a resident status summary, hash-based deep links (`#/status`, `#/config/<section>`, ...), a status dashboard, a floating save dock with change count and save-diff preview, and a tabbed template editor
 - New default Web UI palette: a brighter blue design system replaces the previous light theme; dark, eye-care green and Argon themes remain available
 - Web UI is now bilingual: a 中文 / English switcher in the sidebar switches all UI text in place (choice stored in the browser, Chinese by default)
 - Fix the status page notification tile briefly reporting "on" before the real notification state has loaded; it now shows a loading state until the state is known
 - Fix the GenAI and threat-priority config cards' "modified" badges lighting up for the wrong section, and scope those cards' restore-defaults buttons to their own settings
 - Slim down the bilingual README (347 -> 90 lines) and add Web UI screenshots
 - Rename the project to Frigate Notify Plus (`github.com/izerok/frigate-notify-plus`, binary/image `frigate-notify-plus`); Web UI console, GenAI notifications, per-camera cooldown, routing rules, threat priorities, per-camera mute, Bark channel, GenAI escalation, hourly notification cap, and scheduled GenAI summaries are fork features — see the [README](https://github.com/izerok/frigate-notify-plus/blob/main/README.md)
 - Add ability to send the snapshot first, then replace it in-place with the event video clip via [Telegram](config/file.md#telegram) (`send_clip_after_snapshot`), with a configurable `clip_max_size` upload limit
 - Add option to re-encode [Telegram](config/file.md#telegram) clips to a smaller video with ffmpeg before upload (`clip_transcode`), optionally on a GPU via VAAPI. The Docker image is now based on Alpine & includes ffmpeg
 - Frigate 0.18 support: threat level now renders as "Normal", "Suspicious" or "Critical" to match Frigate's 0-2 scale (was "Minor"/"Moderate"/"High")
 - Add `.Extra.GenAIObservations` template variable (Frigate 0.18+) and append it as a timeline to Telegram GenAI updates; also included in the default webhook payload
 - Include Frigate's error message when a GenAI activity summary request is rejected
 - Fix GenAI activity summaries being sent with Frigate's "No activity/concerns were found" placeholder text; a summary is now only requested when a review in the period was flagged by GenAI
 - Fix GenAI update notifications being sent for reviews whose initial alert was dropped (e.g. detection-only reviews with `notify_detections` off, or filtered zones/labels/cameras)
 - Fix duplicate Telegram alerts, and GenAI captions being undone by the clip swap, when a GenAI update arrived while the initial alert was still being sent; the update now waits for that alert to finish and then edits it
 - In `reviews` mode, a tracked object now alerts only once per zone even when it appears in several Frigate reviews, until it has gone 1 hour without alerting on a new zone (previously each new review could alert again)
 - In `reviews` mode, an object that already alerted (on its zone, or at all with `notify_once`) no longer stops a new object in the same review from alerting; the alert is sent for the new objects
 - In `reviews` mode, an object dropped by a filter (e.g. quiet hours or `min_score`) can still alert once it passes; previously its zone already counted as notified
