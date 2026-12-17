# Config File

The following section details options available via the `config.yml` file. Config snippets are provided for each section, however it is recommended to start with a blank copy of the full [sample config](./sample.md).

Config may also be provided via environment variables. Frigate-notify will load environment variables prefixed with `FN_`. Environment variables follow the same structure as the config file below, with hierarchy separated by two underscores (`__`). For example, setting the Frigate server address would be `FN_FRIGATE__SERVER`, or enabling Discord alerts would use `FN_ALERTS__DISCORD__ENABLED`. If multiple alert profiles are configured, they are specified by index starting at zero - for example: `FN_ALERTS__DISCORD__0__ENABLED`, `FN_ALERTS__DISCORD__1__ENABLED`, etc. Environment variable keys are shown alongside config file keys below.

Config is loaded & merged in the following order: Config file > Environment Variables > Docker secrets . This allows most configuration to be provided via config file, but provide secrets via environment variables or docker secrets.

## Config file location

The config file is resolved in this order:

1. The `-c` flag (for example `-c /app/config.yml`)
2. The `FN_CONFIGFILE` environment variable
3. `$DATA_DIR/config.yml` when a data directory is set (`-d` / `--data-dir` flag or the `FN_DATA_DIR` environment variable)
4. `./config.yml` in the working directory (legacy default)

The Docker image sets `FN_DATA_DIR=/data`, so in a container the config file is `/data/config.yml` by default. Mount a host directory on `/data` to persist it: the data directory also holds `logs/frigate-notify.log` (rotated at 10 MB, 5 backups kept), `mute.json` (per-camera mutes), `templates/` (message templates edited in the Web UI, one file per template), and `history.jsonl` (the delivery ledger: JSON Lines, one entry per line, newest `alerts.general.ledger_retention` entries kept, default 2000), and `stats.json` (hourly notification counters behind the statistics digest, 90 days kept). Deleting the container does not delete the data. Config backups written on save (`config.yml-<timestamp>.bak`) land in the data directory as well.

## App

- **mode** (Optional - Default: `reviews`)
    - Env: `FN_APP__MODE`
    - Specify whether to notifications are based on Frigate [Events or Reviews](https://docs.frigate.video/configuration/review/#review-items-vs-events)
    - `events` will notify on every detected object from Frigate
    - `reviews` will only notify on Frigate **Alerts** (Requires Frigate 0.14+)
        - When in `reviews` mode, toggle `notify_detections` under the `alerts` [config section](#alerts) to also notify on **Detections**
        - See also [Alerts vs Detections](https://docs.frigate.video/configuration/review/#alerts-and-detections)
- **API**
    - **enabled** (Optional - Default: `false`)
        - Env: `FN_APP__API__ENABLED`
        - Set to `true` to enable Frigate-Notify-Plus's REST API server
    - **port** (Optional - Default: `8000`)
        - Env: `FN_APP__API__PORT`
        - Change default port for API server

```yaml title="Config File Snippet"
app:
  mode: events
  api:
    enabled: true
    port: 8000
```

## Frigate

### Server

- **server** (Required)
    - Env: `FN_FRIGATE__SERVER`
    - IP, hostname, or URL of the Frigate NVR
    - If IP or hostname specified, app will prepend `http://`
    - If Frigate is not behind a reverse proxy, append port number if necessary
- **ignoressl** (Optional - Default: `false`)
    - Env: `FN_FRIGATE__IGNORESSL`
    - Set to `true` to allow self-signed certificates for `server`
- **public_url** (Optional)
    - Env: `FN_FRIGATE__PUBLIC_URL`
    - Should be set if Frigate is available via an external, public URL
    - This value is used for the links used in notifications
    - Format should be full URL (example: `https://nvr.your.public.domain.tld`)
- **username** (Optional)
    - Env: `FN_FRIGATE__USERNAME`
    - Frigate username to log in with, if using authenticated UI on port 8971
    - If username is configured, password must also be configured
    - Recommended to create a unique user for frigate-notify-plus with **viewer** role
- **password** (Optional)
    - Env: `FN_FRIGATE__PASSWORD`
    - Frigate password to log in with, if using authenticated UI on port 8971
    - If password is configured, username must also be configured
- **headers** (Optional)
    - Env: `FN_FRIGATE__HEADERS`
    - Send additional HTTP headers to Frigate
    - Useful for things like authentication
    - Header format: `Header: Value`
    - Example: `Authorization: Basic abcd1234`
- **startup_check** (Optional)
    - On startup, frigate-notify-plus will attempt to reach the configured Frigate NVR to validate connectivity
    - These options allow customization of the max attempts & retry interval
    - **attempts** (Optional - Default: `5`)
        - Env: `FN_FRIGATE__STARTUP_CHECK__ATTEMPTS`
        - Max number of attempts to reach Frigate server
    - **interval** (Optional - Default: `30`)
        - Env: `FN_FRIGATE__STARTUP_CHECK__INTERVAL`
        - Interval between retries, in seconds

```yaml title="Config File Snippet"
frigate:
  server: nvr.your.domain.tld
  ignoressl: true
  public_url: https://nvr.your.public.domain.tld
  headers:
    - Authorization: Basic abcd1234
  startup_check:
    attempts: 5
    interval: 30
```

### WebAPI

!!! note
    Only one monitoring method can be configured, either `webapi` or `mqtt`. The other must be set to `enabled: false`.

- **enabled** (Optional - Default: `false`)
    - Env: `FN_FRIGATE__WEBAPI__ENABLED`
    - If set to `true`, Frigate events are collected by polling the web API
- **interval** (Optional - Default: `30`)
    - Env: `FN_FRIGATE__WEBAPI__INTERVAL`
    - How frequently to check the Frigate web API for new events, in seconds

```yaml title="Config File Snippet"
frigate:
  webapi:
    enabled: true
    interval: 60
```

### MQTT

!!! note
    Only one monitoring method can be configured, either `webapi` or `mqtt`. The other must be set to `enabled: false`.

- **enabled** (Optional - Default: `false`)
    - Env: `FN_FRIGATE__MQTT__ENABLED`
    - If set to `true`, Frigate events are collected via an MQTT broker
    - Note: This must be the same MQTT broker that Frigate is sending events to
- **server** (Required)
    - Env: `FN_FRIGATE__MQTT__SERVER`
    - IP or hostname of the MQTT server
    - If MQTT monitoring is enabled, this field is required
- **port** (Optiona - Default: `1883`)
    - Env: `FN_FRIGATE__MQTT__PORT`
    - MQTT service port
- **clientid** (Optional - Default: `frigate-notify-plus`)
    - Env: `FN_FRIGATE__MQTT__CLIENTID`
    - Client ID of this app used when connecting to MQTT
    - Note: This must be a unique value & cannot be shared with other MQTT clients
- **username** (Optional)
    - Env: `FN_FRIGATE__MQTT__USERNAME`
    - MQTT username
    - If username & password are not set, then authentication is disabled
- **password** (Optional)
    - Env: `FN_FRIGATE__MQTT__PASSWORD`
    - MQTT password
    - Required if `username` is set
- **topic_prefix** (Optional - Default: `frigate`)
    - Env: `FN_FRIGATE__MQTT__TOPIC_PREFIX`
    - Optionally change MQTT topic prefix
    - This should match the topic prefix used by Frigate

```yaml title="Config File Snippet"
frigate:
  mqtt: 
    enabled: true
    server: mqtt.your.domain.tld
    port: 1883
    clientid: frigate-notify-plus
    username: mqtt-user
    password: mqtt-pass
    topic_prefix: frigate
```

### Cameras

- **exclude** (Optional)
    - Env: `FN_FRIGATE__CAMERAS__EXCLUDE`
    - If desired, provide a list of cameras to ignore
    - Any Frigate events on these cameras will not generate alerts
    - If left empty, this is disabled & all cameras will generate alerts
    - If configuring via environment variable, separate camera names by semicolon

```yaml title="Config File Snippet"
frigate:
  cameras:
    exclude:
      - test_cam_01
      - test_cam_02
```

## Alerts

!!! note
    Any combination of alerting methods may be enabled, though you'll probably want to enable at least one! 😅

All alert providers (Discord, Gotify, etc) also support optional filters & the ability to configure multiple profiles per provider. Please see [Alert Profiles & Filters](profilesandfilters.md) for more information.

### General

- **cooldown** (Optional - Default: `0`)
    - Env: `FN_ALERTS__GENERAL__COOLDOWN`
    - Minimum seconds between notifications from any camera. Must be a non-negative integer; `0` disables the global cooldown.
- **camera_cooldown** (Optional - Default: `{}`)
    - Env example: `FN_ALERTS__GENERAL__CAMERA_COOLDOWN__DOORBELL=30`
    - Map Frigate camera names to cooldowns in seconds (non-negative integers)
    - Omitted cameras and values of `0` have no camera-specific cooldown
    - Both the global and camera cooldowns must elapse before another notification is sent
- **visit_merge** (Optional - Default: unset)
    - One visit, one alert: repeat alerts for the same camera and label inside a quiet window are merged into the first alert, and when the activity stops a single summary reports roughly how long it lasted and how many times it fired. Values: `quiet` (10 min window), `balanced` (5 min), `sensitive` (2 min), `off` (never merge). Suppressed repeats are recorded in the ledger as `visit_merged`
    - Unset means `balanced` — unless a global or camera cooldown is already configured, in which case merging stays off and the existing cooldown keeps governing alone (the policy page says so) until a level is chosen explicitly; then both gates stack, cooldown first; a repeat folded by visit merge hands its cooldown slot back, so it cannot block another camera's first ring
- **title** (Optional - Default: `Frigate Alert`)
    - Env: `FN_ALERTS__GENERAL__TITLE`
    - Title of alert messages that are generated (Email subject, etc)
    - Title value can utilize [template variables](./templates.md#available-variables)
- **timeformat** (Optional - Default: `2006-01-02 15:04:05 -0700 MST`)
    - Env: `FN_ALERTS__GENERAL__TIMEFORMAT`
    - Optionally set a custom date/time format for notifications
    - This utilizes Golang's [reference time](https://go.dev/src/time/format.go) for formatting
    - See [this](https://www.geeksforgeeks.org/time-formatting-in-golang) guide for help
    - Example below uses RFC1123 format
- **nosnap** (Optional - Default: `allow`)
    - Env: `FN_ALERTS__GENERAL__NOSNAP`
    - Specify what to do with events that have no snapshot image
    - By default, these events will be sent & notification message will say "No snapshot available"
    - Set to `drop` to silently drop these events & not send notifications
- **snap_bbox** (Optional - Default: `false`)
    - Env: `FN_ALERTS__GENERAL__SNAP_BBOX`
    - Includes object bounding box on snapshot when retrieved from Frigate
    - Note: On Frigate 0.17 and older this is only applied while the event is in progress. Frigate 0.18+ renders the snapshot on request, so it applies to completed events as well; when left `false`, Frigate falls back to the camera's own `snapshots` config
- **snap_timestamp** (Optional - Default: `false`)
    - Env: `FN_ALERTS__GENERAL__SNAP_TIMESTAMP`
    - Includes timestamp on snapshot when retrieved from Frigate
    - Note: Same Frigate version behaviour as `snap_bbox`
- **snap_crop** (Optional - Default: `false`)
    - Env: `FN_ALERTS__GENERAL__SNAP_CROP`
    - Crops snapshot when retrieved from Frigate
    - Note: Same Frigate version behaviour as `snap_bbox`
- **snap_hires** (Optional - Default: `false`)
    - Env: `FN_ALERTS__GENERAL__SNAP_HIRES`
    - By default, snapshots are collected from Frigate detect stream which may be lower resolution
    - Set this to `true` to collect snapshot from camera recording stream
    - **Note**: If enabled, the above settings for `snap_bbox`, `snap_timestamp`, and `snap_crop` settings have no effect
    - **Note**: Snapshot generated via this method is based on the event start time provided by Frigate
        - This means that the snapshot collected may differ from the snapshot Frigate choses to use for the event
        - This may also mean that, depending on the timing of the detection, this snapshot *may* not include the detected object
        - If it is a priority to ensure that snapshots always include the detected object, then it is recommended to leave this option disabled
- **max_snap_retry** (Optional - Default: `10`)
    - Env: `FN_ALERTS__GENERAL__MAX_SNAP_RETRY`
    - Max number of retry attempts when waiting for snapshot to become available
    - Retries are every 2 seconds
    - Default is 10, which means waiting up to 20 seconds for snapshot
    - Note: Does not apply if event received from Frigate contains `has_snapshot: false`
- **notify_once** (Optional - Default: `false`)
    - Env: `FN_ALERTS__GENERAL__NOTIFY_ONCE`
    - By default, each Frigate event may generate several notifications as the object changes zones, etc
    - Set this to `true` to only notify once per event
- **notify_detections** (Optional - Default: `false`)
    - Env: `FN_ALERTS__GENERAL__NOTIFY_DETECTIONS`
    - Only used when app `mode` is `reviews`
    - By default, notifications will only be sent on Frigate alerts
    - Set to `true` to also enable on detections
- **recheck_delay** (Optional - Default: `0`)
    - Env: `FN_ALERTS__GENERAL__RECHECK_DELAY`
    - Optionally re-check event details from Frigate before sending notifications
    - Delay period in seconds
    - If set to `0`, events are sent immediately upon receipt from Frigate
    - This setting can be useful if needing to wait for a 3rd-party app to set sub_labels
- **audio_only** (Optional - Default: `allow`)
    - Env: `FN_ALERTS__GENERAL__AUDIO_ONLY`
    - Specify what to do with events that only contain audio detection
    - By default, these events will generate notifications
    - Set to `drop` to silently drop these events & not send notifications
- **max_notifications_per_hour** (Optional - Default: `0`)
    - Env: `FN_ALERTS__GENERAL__MAX_NOTIFICATIONS_PER_HOUR`
    - Maximum number of alerts dispatched per rolling hour, across all providers
    - Set to `0` for unlimited
    - Only alerts that are actually dispatched count — filtered, muted, and cooldown-blocked alerts do not count, and test alerts are exempt
    - GenAI updates and escalation alerts do count toward the cap
- **incident_grouping** (Optional - Default: `enabled: false`)
    - Cross-camera incident grouping: the first alert for a configured label rings immediately; repeats for the same label on cameras the incident has not seen yet, inside the quiet window, fold into it instead of ringing again, and one summary follows once it goes quiet (which cameras, in order, and how many triggers in total). Same-camera repeats stay with `visit_merge` and are not counted here, so A → B → A rings once, folds B, and leaves the second A to visit merge / cooldown. The summary goes to exactly the first alert's routed channels. A repeat whose GenAI threat is already known Critical is never folded; a Critical verdict arriving later still escalates as usual. State is in memory: a restart drops an open incident without its summary. Off by default — unset means off and exactly the previous behaviour. Folded repeats are recorded in the ledger as `incident_merged` with the camera chain, and never consume a cooldown slot. One incident is capped at 15 minutes however busy it stays
    - **enabled** (Optional - Default: `false`) - Turn cross-camera grouping on (console: Notification policy → General alerts, next to visit merge)
    - **window_seconds** (Optional - Default: `180`) - Quiet window in seconds (30–600): a repeat on a new camera folds only if it arrives before this much silence since the last folded alert; each fold extends the window
    - **labels** (Optional - Default: `[person]`) - Labels eligible for grouping. A car on two cameras may be two cars, so `car` does not fold unless you add it
- **Rule replay preview** (console, no config key)
    - Before saving, the console can replay the retained delivery ledger through the values on the page (Notification policy → General alerts → "What-if preview", the save confirmation when a replayable setting changed, and feedback-proposal approval). The backend re-judges each entry with the real decision gates (channel filters, routing, cross-camera grouping, cooldown, visit merge, hourly cap) and reports would-ring / newly held back (useful-marked callouts included) / newly released counts. Entries that cannot be judged from ledger data — score/sub-label channel filters, suppressions decided before the send funnel, threat-bound rules on entries whose threat was never known — are counted as unknown with the reason, never guessed. Read-only: nothing is saved or sent, and a preview failure never blocks saving or approving. API: `POST /api/v1/config/replay-preview` with `{config, days}` and `POST /api/v1/feedback/proposals/{id}/preview`
- **silence_recap** (Optional - Default: `enabled: false`)
    - One summary when a timed mute (all cameras or one camera) or the global quiet hours end, if alerts were held back: how many, the highest GenAI threat seen, and the window. Exactly one message per silence period, and nothing when nothing was held. Off by default — silence was your choice, so the recap only buzzes if you opt in (console: Notification policy → "Send one recap when silence ends"). The recap respects the global switch and `max_notifications_per_hour`, is recorded in the delivery ledger (kind `silence_recap`) even when dropped, and its counts survive a restart during the mute
    - **enabled** (Optional - Default: `false`) - Turn the silence-end recap on
- **mqtt_backfill** (Optional - Default: `enabled: false`)
    - MQTT delivery is QoS 0 with no persistent session, so reviews Frigate publishes while the broker connection is down are lost. With this on, every MQTT reconnect (and process startup) fetches the gap once from the Frigate WebAPI and replays it through the normal filters, switches and mutes as they stand *now* — an event held by a mute that has since ended will notify, and one arriving into a current mute stays held. Bounds: reviews older than 45 minutes count as expired and are not replayed, at most 5 replay one by one and the rest fold into a single summary, and reviews the delivery ledger already knows are skipped so nothing rings twice. The outcome (down minutes / recovered / skipped / expired) is recorded in the ledger, shown on the Overview for a day, and kept in `mqtt_backfill.json` next to the config; recovered entries are marked as backfilled. Reviews mode only; off (the default) is exactly the previous behaviour and writes no state file
    - **enabled** (Optional - Default: `false`) - Turn outage backfill on
- **ledger_retention** (Optional - Default: `2000`)
    - Env: `FN_ALERTS__GENERAL__LEDGER_RETENTION`
    - Delivery-ledger entries kept in the console and in `history.jsonl` (100–20000)
    - Every decision is recorded, not just sends: an alert that is held back (quiet hours, zone/label/score filters, cooldown, mute, a switch being off, no eligible channel, …) gets an entry with a machine-readable `reason_code` and the decision steps that decided it; repeats of the same hold-back for the same review merge into one entry with a repeat count. Sent entries carry the per-channel delivery results, so a partial failure (one channel delivered, another failed) is visible as such
    - Lowering it trims older entries immediately, on disk too; the statistics digest uses its own counters and is unaffected
    - The console ledger page filters and paginates server-side (`GET /api/v1/history?camera=&result=&decision=&reason=&kind=&channel=&q=&from=&to=&limit=&offset=`, `result` includes `partial`) and can export the filtered entries (`GET /api/v1/history/export?format=json|csv`); `GET /api/v1/ledger/summary?window=24h` returns decision/reason counts for a window
    - Legacy `history_retention` is still accepted: when `ledger_retention` is unset, its value becomes the ledger retention. Pre-ledger `history.jsonl` lines load unchanged and simply have no decision-step detail
- **language** (Optional - Default: `zh`)
    - Env: `FN_ALERTS__GENERAL__LANGUAGE`
    - Language of backend-generated notification text: disconnect alerts, statistics digests and scheduled summaries. `zh` or `en`; unset means `zh` (the historical behaviour, zero migration)
    - This is the *notification* language, separate from the console UI language (a browser setting); message previews follow the UI language. Also editable in the console under Notification policy
- **update_check_enabled** (Optional - Default: `true`)
    - Env: `FN_ALERTS__GENERAL__UPDATE_CHECK_ENABLED`
    - The console checks the public GitHub releases feed for a newer version (at most every 6 hours, cached server-side) and shows a banner with a release-notes link; it never self-updates, sends no user data, and failures are silent. Set to `false` for zero outbound update checks. Also on the console's Backup & security page (Version & metrics); `GET /api/v1/version/check` reports `{current, enabled, latest, update_available, release_url, checked_at}`
- **ask_genai_enabled** (Optional - Default: `true`)
    - Env: `FN_ALERTS__GENERAL__ASK_GENAI_ENABLED`
    - The ledger page's "Ask the notifications" box always offers a structured query over the retained delivery ledger (time window / camera / result / reason / keyword filters, aggregate facts, evidence entries). With this on, a manually clicked "Answer with GenAI" additionally sends the question, the aggregate facts and at most 200 entry lines (titles, summaries, camera names) to the GenAI provider configured in Frigate — possibly a cloud service — and labels the answer as GenAI-generated with its evidence expandable. It never asks on a schedule or on its own, and a GenAI failure still returns the structured result with the reason. Set to `false` to hide the GenAI button and refuse GenAI asks (`POST /api/v1/ask` with `use_genai` then returns `genai_error: "disabled"`); structured queries are unaffected. Also on the console's General alerts page (Ask the notifications)
- **metrics_enabled** (Optional - Default: `false`)
    - Env: `FN_ALERTS__GENERAL__METRICS_ENABLED`
    - Exposes Prometheus text metrics at `GET /metrics`: `fn_notifications_total{decision,reason}`, `fn_suppressed_total{reason}`, `fn_deliveries_total{provider,status}`, `fn_frigate_up`, `fn_mqtt_up`, `fn_build_info{version}` — no camera label. Off means `/metrics` is a plain 404. Counters are in-process (reset on restart) and fed by the same ledger funnel, so they agree with the delivery ledger. When a console password is set, `/metrics` requires it like the API
- **stats_digest** (Optional)
    - A daily/weekly plain-text digest of notification counts: by result, camera ranking, per-channel deliveries, busiest hours, recent failures
    - Aggregation runs on hourly counters in `stats.json` (test notifications excluded), so it is exact even when `ledger_retention` is small; a window that predates counting says so in the text
    - Sent through the scheduled-summary path: scheduled-kind control switches and `max_notifications_per_hour` apply, and the outcome is recorded in history
    - **enabled** (Optional - Default: `false`) - Turn the digest on
    - **frequency** (Optional - Default: `daily`) - `daily` covers the last 24 hours, `weekly` the last 7 days
    - **time** (Optional - Default: `08:00`) - Local time in `HH:MM` format (container local time; set `TZ`)
    - **weekday** (Optional - Default: `1`) - Weekly mode only: 0=Sunday … 6=Saturday
    - **targets** (Optional) - Provider profiles that receive the digest; if empty, every enabled provider receives it
    - The console (General alerts → Statistics summary) can preview the text and send it immediately (`POST /api/v1/stats_digest/preview`, `POST /api/v1/stats_digest/run`)
- **disconnect_alerts** (Optional)
    - System alerts when a monitored connection drops: one alert after the outage persists past the threshold, one more on recovery; shorter blips never alert, and flapping cannot spam (each new outage must again persist for the full threshold)
    - Sources: the Frigate API (probed via `/api/version` every 30s; the probe also keeps the dashboard health tile current), the MQTT broker connection (only when MQTT is enabled), and individual cameras (`camera_fps` 0 in `/api/stats` — Frigate receiving no frames; only evaluated while the API answers, so a Frigate outage does not double-alert every camera). A 90-second startup grace keeps the initial connect sequence from counting as an outage
    - Delivery respects the global switch only: camera, instant/scheduled and channel switches do not gate system alerts, and they bypass `max_notifications_per_hour`. Outcomes are recorded in history
    - **enabled** (Optional - Default: `false`) - Turn disconnect alerts on
    - **threshold_minutes** (Optional - Default: `5`) - Minutes an outage must last before alerting (1–120)
    - **frigate** / **mqtt** / **cameras** (Optional - Default: `true`) - Per-source toggles
    - **targets** (Optional) - Provider profiles that receive the alerts; if empty, every enabled provider receives them
    - The console card lives under General alerts → Disconnect alerts
- **genai** (Optional)
    - Settings for Frigate's [GenAI](https://docs.frigate.video/configuration/genai/genai_config/) feature support
    - When Frigate has GenAI configured, it generates AI descriptions for review events including a title, scene summary, threat level, and object descriptions
    - These are automatically included in notifications when available
    - **enabled** (Optional - Default: `true`)
        - Env: `FN_ALERTS__GENERAL__GENAI__ENABLED`
        - Set to `false` to exclude GenAI data from notifications
        - When enabled, notifications will include AI-generated title, summary, threat level, and other GenAI metadata when available from Frigate
    - **update_notif** (Optional - Default: `true`)
        - Env: `FN_ALERTS__GENERAL__GENAI__UPDATE_NOTIF`
        - GenAI data may arrive after the initial notification has already been sent
        - Set to `true` to send an updated notification when GenAI data becomes available
        - Updates are only sent for reviews that produced an initial notification
        - If the initial notification is still being sent (e.g. waiting for the snapshot or clip), the update waits for it to finish and then edits it
        - Set to `false` to only include GenAI data if it is available at the time of the initial notification
    - **summary_idle_time** (Optional - Default: `300`)
        - Env: `FN_ALERTS__GENERAL__GENAI__SUMMARY_IDLE_TIME`
        - After a burst of activity, when no new notifications have been sent for this many seconds, request a GenAI activity summary from Frigate
        - The summary covers all events across all cameras during the activity period
        - A summary is only sent when at least one review in that period was flagged by GenAI with a threat level above normal or other concerns; routine activity produces no summary
        - Requires Frigate to have a GenAI provider configured (on Frigate 0.18+, a provider with the `descriptions` role)
        - On Frigate 0.18+ the summary endpoint requires access to every camera, so the Frigate user configured under `frigate` must be an admin, a viewer, or a custom role covering all cameras
        - Set to `0` to disable activity summaries
    - **wait_timeout_seconds** (Optional - Default: `120`)
        - Env: `FN_ALERTS__GENERAL__GENAI__WAIT_TIMEOUT_SECONDS`
        - How long a `send_after_genai` profile (below) holds its notification waiting for GenAI data before sending it without (10–1800)
    - **send_after_genai** (per provider profile, Optional - Default: `false`)
        - Every provider profile accepts `send_after_genai: true` ("Send after GenAI" on the console channel card): the profile's notification is held until the review's GenAI metadata arrives, then ONE notification carrying the GenAI content is sent — no immediate alert plus a later GenAI update. For Telegram that is a single finished message (snapshot/clip and silence buttons included), not a snapshot first and a caption edit after
        - Requires `genai.enabled`: while GenAI is disabled the console toggle cannot be selected and a config save that newly enables the flag is rejected. If GenAI is disabled later, the flag stays but is inert (immediate send, as before)
        - The hold is bounded by `wait_timeout_seconds`: on expiry the notification goes out without GenAI content, and a GenAI update arriving after that takes the normal update path, so the GenAI text still lands. `update_notif: false` does not block the release — the metadata still triggers the held send, it just sends no update to the other profiles
        - Eligibility (filters, routing, switches, mute, cooldown, hourly cap) is decided at event time as usual; switches and timed mutes are re-checked at send time, so silencing during the wait suppresses the held notification. History shows the hold (waiting to send after GenAI) and its outcome
        - Reviews mode only (events mode has no GenAI review update to wait for); test notifications, scheduled summaries and disconnect alerts are unaffected. Pending holds persist in `$DATA_DIR/genai_wait.json` and resume across restarts (without a data directory they are memory-only)
    - **schedules** (Optional)
        - Request a GenAI summary from Frigate at fixed local times and send it as a notification
        - Each schedule runs at most once per day; times use the container's local time (set `TZ` on the container to match your Frigate host)
        - **time** (Required) - Local time in `HH:MM` format, for example `20:00`
        - **window** (Optional - Default: `today`) - Time window to summarize: `today` (midnight to run time) or `last_Nh` (N hours back, for example `last_11h` covers 20:00 to 07:00)
        - **targets** (Optional) - Provider profiles that receive the scheduled summary; if empty, every enabled provider receives it
        - **enabled** (Optional - Default: `true`) - Set to `false` to disable a schedule without removing it
        - **include_ledger** (Optional - Default: `true`) - Merge the delivery-ledger narrative into the digest (sent/suppressed counts, top suppression reasons, acknowledgements, channel failures). Old schedules without the key get the richer digest after upgrading; set `false` for the previous activity-only digest
        - **fallback** (Optional - Default: `stats`) - Last resort when GenAI chat (and Frigate's summarize for concern windows) fails: `stats` sends the statistics digest for the same window (then the event list when no counters exist), `list` sends the per-event list, `none` sends nothing. The ledger entry labels which rung produced the text (`digest_source=chat|summarize|stats|list`)
        - Each schedule can also be run on demand from the Web UI ("Run now"), or previewed without sending ("Preview summary", `POST /api/v1/digest/preview` with `{"index": N}` — it really calls Frigate's GenAI and caches repeats for 30 seconds)

- **proxy** (Optional)
    - Outbound proxy used when delivering notifications. It applies to notification traffic (and the monitor check-in) only; connections to the Frigate server itself are never proxied.
    - **url** (Optional)
        - Env: `FN_ALERTS__GENERAL__PROXY__URL`
        - Proxy address: `http://`, `https://`, `socks5://` or `socks5h://`, optionally with `user:password@` credentials, for example `http://192.168.1.10:7890`
        - Leave empty to deliver notifications without a proxy (the behaviour of previous versions)
    - **no_proxy** (Optional)
        - Env example: `FN_ALERTS__GENERAL__PROXY__NO_PROXY=192.168.0.0/16,localhost`
        - Hosts that must never be proxied: hostnames, domain suffixes, CIDRs, or `localhost`
        - The Frigate server host is always bypassed automatically, even if it is not listed here
        - List self-hosted LAN services here (for example a local Gotify, Bark, Apprise or Signal server), or set `direct` on those profiles instead
    - If the proxy is unreachable, the notification fails and the failure is shown in Needs attention / the ledger with the proxy address (any password masked); notifications are never silently sent direct instead
    - Every provider profile also accepts its own **proxy** setting (below) to override this default, use a different proxy, or force `direct` for that profile

```yaml title="Config File Snippet"
alerts:
  general:
    title: Frigate Alert
    cooldown: 10
    camera_cooldown:
      doorbell: 30
    timeformat: Mon, 02 Jan 2006 15:04:05 MST
    nosnap:
    snap_bbox:
    snap_timestamp:
    snap_crop:
    snap_hires:
    max_snap_retry:
    notify_once:
    notify_detections:
    audio_only:
    ledger_retention: 2000
    language: zh
    update_check_enabled: true
    metrics_enabled: false
    genai:
      enabled: true
      update_notif: true
      summary_idle_time: 300
      wait_timeout_seconds: 120
      schedules:
        - time: "20:00"
          window: today
        - time: "07:00"
          window: last_11h
```

### Routing

Routing rules narrow each alert to selected provider profiles, and GenAI escalation rules send a fresh alert when a review is later upgraded to a higher threat level. Both are configured under `alerts.routing` and edited from the Web UI (Notification policy → Routing rules).

- **rules** (Optional)
    - A list of routing rules, evaluated in order; the targets of every matching rule are combined
    - Each rule has a `name` and optional `cameras`, `labels`, `zones`, `sublabels` lists (OR within a list; an empty list matches everything) plus `min_threat` (0 Normal, 1 Suspicious, 2 Critical; `-1` matches any threat level, the default)
    - Zone conditions match the union of the event's current zones, the review's zone list and the zones the object entered during the event (`entered_zones`), so a driveway rule fires for an object that passed through the driveway even if it has since moved on; the same union applies to per-provider `filters.zones`. The global zone allow/block filter below keeps its current-zone semantics. In the console, zone fields offer Frigate's configured zones as chips (from `/api/config`) and still accept free text
    - An event with no GenAI data yet counts as threat level 0 for `min_threat`
    - `max_threat` (Optional, `-1` = no cap, the default) caps the threat level a rule matches, for "low threat only to the quiet channel" rules. A capped rule never matches an event whose threat is still unknown (no GenAI data yet): unknown is not Normal. `min_threat` + `max_threat` together form a band
    - `enabled` (Optional, default `true`): a disabled rule is skipped entirely; disabling every rule restores plain delivery
    - `targets` is a list of `{provider, index}` pairs (`index: -1` selects all profiles of that provider)
    - A `send_after_genai` profile is re-routed when its hold releases, with the threat level as then known; the recompute can only narrow the held set, and a hold narrowed to nobody is dropped and recorded in the delivery ledger
- **no_match** (Optional, `all` default / `none`)
    - What happens when rules exist but none matches: `all` keeps the previous behaviour (all enabled providers, subject to their filters); `none` is strict routing and sends nowhere. The decision and the matched rules are recorded in the delivery ledger either way
- **semantic_triggers** (Optional, off by default)
    - `enabled: true` consumes Frigate semantic triggers from the `{topic_prefix}/triggers` MQTT topic (`{name, camera, event_id, type, score}`). The event detail is fetched from the Frigate API and sent through the same funnel as any alert (switches, mutes, cooldown and hourly cap apply; the event-layer quiet/zone/label filters do not)
    - A trigger only sends through a rule listing its name in `triggers` (with optional `min_trigger_score`, 0-1); no claiming rule means no send, whatever `no_match` says, so a trigger never double-notifies next to the review alert. Ordinary alerts never match a trigger rule
    - The same (trigger, event) pair notifies at most once per 10 minutes; sent, unclaimed, duplicate and missing-event outcomes are all recorded in the delivery ledger as `kind=trigger`
- **escalation** (Optional)
    - GenAI data may arrive after the initial alert, when the event's threat level was still 0 — so a "critical goes everywhere" routing rule cannot fire on the initial alert. Escalation closes that gap
    - Each rule has a `min_threat` (default `1`, Suspicious) and `targets`
    - When a GenAI update for an already-notified review reaches `min_threat`, a FRESH alert is sent to the rule targets, in addition to the caption edit on the originally notified channels
    - Each (review, rule) pair fires at most once; a later update with a still-higher threat can fire a higher rule
    - Escalation alerts bypass the cooldown but count toward `max_notifications_per_hour`

```yaml title="Config File Snippet"
alerts:
  routing:
    no_match: all            # or none for strict routing
    semantic_triggers:
      enabled: false         # consume frigate/triggers when true
    rules:
      - name: "Front door suspicious to Telegram"
        cameras:
          - front_door
        labels:
          - person
        min_threat: 1
        targets:
          - provider: telegram
            index: 0
      - name: "Critical events everywhere"
        min_threat: 2
        targets:
          - provider: telegram
            index: -1
          - provider: webhook
            index: 0
      - name: "Low threat only to Bark (quiet)"
        max_threat: 0
        targets:
          - provider: bark
            index: 0
      - name: "Delivery person at the door"
        triggers: [delivery_person]
        min_trigger_score: 0.7
        targets:
          - provider: telegram
            index: -1
    escalation:
      - min_threat: 1
        targets:
          - provider: telegram
            index: -1
```

### Actions (notification buttons)

One action model behind every channel's buttons: **ack** (acknowledge
this review — stops GenAI escalation, cancels a pending
`send_after_genai` hold, syncs the Bark/ntfy copies, and is recorded
in the delivery ledger), **snooze** (30 minutes), **silence** (1
hour), **silence_morning** (until 07:00), **silence_all** (everything,
1 hour), **restore**, and the feedback verdicts **useful** /
**false_alarm** (quality judgements for the noise report, independent
of ack; see [Feedback](#feedback-noise-report-and-proposals)).
Silence actions land on the timed-mute layer, never on the control
switches.

- **callback_base_url** (Optional)
    - Env: `FN_ALERTS__ACTIONS__CALLBACK_BASE_URL`
    - The address phones use to reach this console for ntfy/Gotify
      action buttons, e.g. `http://192.0.2.10:8000` or a public HTTPS
      reverse-proxy address. ntfy/Gotify buttons are executed by the
      phone/browser itself, so it must be reachable from there: same
      LAN, a VPN (Tailscale/NetBird), or a public HTTPS reverse proxy.
      On mobile data without a VPN, a LAN address will not work and
      taps do nothing. Empty disables ntfy/Gotify buttons. Telegram
      buttons do not need it (outbound long polling).
    - Buttons carry a short-lived (72h) HMAC-signed token; the
      callback endpoint `POST /api/v1/actions/callback` needs no
      console password. The signing secret (`actions_secret`) is
      **not** part of state backups, so buttons issued before a
      restore stop working afterwards.

Per profile: `alerts.ntfy[].actions_enabled` / `alerts.gotify[].actions_enabled`
(default `false`) attach the buttons, and `action_buttons` on
ntfy/gotify (at most 3) and telegram (at most 4) picks the set;
empty means the provider default (ntfy/gotify: ack + silence +
silence_morning; telegram: the classic silence set). Gotify buttons
render only in the Gotify web UI >= 3.2.0 — the Android app does not
show them (it does honour the new `click.url` review link). With
ntfy buttons on, the old view action demotes to the click URL and
the notification carries a `sequence_id`, so the GenAI update
replaces it in place and an ack elsewhere clears it. A custom
`X-Actions` header still wins over the built-in buttons.

Bark has no buttons; instead `alerts.bark[].update_in_place`
(default `true`) sends a stable per-review `id` so the GenAI update
replaces the initial notification, and `alerts.bark[].ack_action`
(`update` default, or `delete`) decides what an acknowledgement
elsewhere does to the Bark copy. Deletion travels as a silent push
and may arrive late. Needs Bark app >= 1.5.2 and bark-server
>= 2.2.5; older versions ignore the id and stack as before.

```yaml title="Config File Snippet"
alerts:
  actions:
    callback_base_url: http://192.0.2.10:8000
  ntfy:
    - enabled: true
      server: https://ntfy.sh
      topic: my-alerts
      actions_enabled: true
      action_buttons: [ack, snooze, silence]
```


### Feedback (noise report and proposals)

Mark notifications **useful** or **false_alarm** (Telegram
`fn1:u:` / `fn1:f:` buttons, ntfy/Gotify signed callback buttons, or
the console ledger row) and the console's Feedback & noise page
aggregates them by camera x label, camera x zone and hour of day —
always with the marking coverage next to the false-alarm rate, so a
rate from three marks cannot read as a conclusion. A deterministic
proposal engine (no ML) suggests rule changes in five families:
quiet-channel routing for a noisy camera x label, a `max_threat=0`
variant when threat stayed Normal/unknown, single-zone false-alarm
concentration, raising a camera cooldown, and useful-but-suppressed
reviews. **Proposals are never applied automatically**: approving one
recomputes and revalidates it server-side, backs up state, reloads,
verifies, and rolls back wholesale on failure. Fixes the config model
cannot express (routing zones are an allow-list; there is no
"everywhere except") degrade to report text with no patch. Dismissing
hides a proposal for 30 days.

The useful/false-alarm buttons appear only where a profile explicitly
selects them in `action_buttons` — default button sets are unchanged.
Marks append to `feedback.jsonl` with a dimension snapshot (camera,
labels, zones, threat) and are kept 180 days; `feedback.jsonl` and
`proposals.json` are event/audit logs and are **not** part of state
backups, so a dismissed proposal may reappear after a restore.

- **enabled** (Optional, default `true`)
    - Env: `FN_ALERTS__FEEDBACK__ENABLED`
    - Record marks and build the report. Off stops recording and
      hides proposals; existing marks stay on disk.
- **min_samples** (Optional, default `5`, 1-100)
    - Env: `FN_ALERTS__FEEDBACK__MIN_SAMPLES`
    - Minimum marked notifications before a proposal may fire.
- **window_days** (Optional, default `14`, 7-90)
    - Env: `FN_ALERTS__FEEDBACK__WINDOW_DAYS`
    - Trailing window for the noise report and proposals.

```yaml title="Config File Snippet"
alerts:
  feedback:
    enabled: true
    min_samples: 5
    window_days: 14
  telegram:
    - enabled: true
      buttons_enabled: true
      action_buttons: [ack, useful, false_alarm, silence]
```

### Signals & Frigate profiles (v0.4.0)

Two Frigate signal families and Frigate's own profile switching,
all over the existing MQTT connection. **Defaults change nothing**:
no signal rules means no signal notifications, and the profile card
only displays state until you click a switch.

**Frigate profiles** (Frigate 0.18+): a profile is a named camera
configuration overlay, at most one active, switched at runtime
without a restart. The profile card on the console's Frigate
connection page shows the active
profile (from the retained `{prefix}/profile/state` topic) and the
available list (Frigate `GET /api/profiles`; when that call fails
the card degrades to typing a name). Switching publishes the name —
or `none` to deactivate — to `{prefix}/profile/set`, so no Frigate
admin HTTP session is needed. **Switching clears all Frigate
runtime toggle overrides** (temporary detect/record/etc. switches
reset). A scene can bind a profile (`frigate_profile` in the scene
form; empty leaves it untouched, `none` deactivates): activation
switches it, the scene reads active only once the profile echo
matches, and scene schedules thereby double as the profile
scheduler Frigate deliberately does not ship. Profile changes after
the first sighting land in the ledger as `kind=system` with their
source (this console/scene vs external). On Frigate < 0.18 the card
is disabled with an explanation.

- **profiles.enabled** (Optional, default `true`)
    - Env: `FN_ALERTS__PROFILES__ENABLED`
    - Display the active profile and allow switching. Off hides
      control; nothing ever switches by itself either way.

**State-classification rules** notify when a Frigate
state-classification model changes state
(`{prefix}/<camera>/classification/<model>`, plain text, published
on change only). The topic is not retained, so before the first
change the console honestly shows the state as unknown. Unconfigured
models are tracked in memory for display only — no ledger entry, no
notification.

**Audio rules** notify on the ON edge of
`{prefix}/<camera>/audio/<type>` (e.g. `smoke_alarm`,
`glass_break`, `scream`; needs Frigate audio detection with an
audio-role stream). The `dBFS`/`rms` numeric streams, the `all`
aggregate and `transcription` are not event types. Audio
transcription text is **never pushed**; a GenAI schedule can opt in
with `include_transcription: true` (default off) to merge captured
lines into its digest prompt — lines are only captured while some
schedule opts in.

Matched rules go through the instant-notification funnel (global,
camera and instant switches, global/camera mute, hourly cap) and
land in the ledger as `kind=signal`; a repeat inside the rule
cooldown is recorded suppressed (`signal_cooldown`).

**Object classification / face / plate write-back**: when Frigate
recognises a tracked object after the alert
(`tracked_object_update` types `classification`, `face`, `lpr`),
the result is written back onto the event's ledger entry
(`signals[]`, shown in the entry detail). When the recognised value
matches a routing rule's `sublabels`, one follow-up alert goes to
that rule's targets (at most once per event and rule) — the initial
alert usually fires before recognition, so a "family only" rule
could never match it. Unmatched updates only write back.

```yaml title="Config File Snippet"
alerts:
  profiles:
    enabled: true
  signals:
    classification:
      - camera: front_door      # empty = all cameras
        model: gate             # classification model name
        states: [open]          # empty = any change
        cooldown_seconds: 0
        targets:
          - provider: telegram
            index: 0            # -1 = all profiles; empty targets = all channels
    audio:
      - types: [smoke_alarm, glass_break]
        cooldown_seconds: 300   # default
        targets:
          - provider: telegram
            index: -1
```

### Quiet Hours

Define a quiet period & supress alerts during this time.

- **start** (Optional)
    - Env: `FN_ALERTS__QUIET__START`
    - When quiet period begins, in 24-hour format
    - Required if `end` is configured
- **end** (Optional)
    - Env: `FN_ALERTS__QUIET__END`
    - When quiet period ends, in 24-hour format
    - Required if `start` is configured

```yaml title="Config File Snippet"
alerts:
  quiet:
    start: 08:00
    end: 17:00
```

### Zones

This config section allows control over whether to generate alerts on all zones, or only specific ones. By default, the app will generate notifications on **all** Frigate events, regardless of whether the event includes zone info.

??? note "A note about how this works"
    
    **With MQTT**, Frigate will send a `new` event when a detection starts. Subsequent changes, like the detected object transitioning from one zone to another, will trigger `update` events. These `update` events will contain a list of current zone(s) that the object is in, as well as a list of all zones that the object has entered during the event.

    In order to reduce the number of notifications generated, this app will only alert on the *first time* the detected object enters a zone.

    In `reviews` mode this holds for the lifetime of the tracked object, even when it spans several Frigate reviews: an object that already alerted on a zone does not alert on it again in a later review. The zones an object alerted on are remembered until it has gone 1 hour without alerting on a new zone. A review alerts when at least one of its objects is in a zone it has not alerted on yet, and the alert covers only those objects; objects that already alerted are left out instead of holding back the whole review.

    For example, let's say you have a camera in your front yard with zones for sidewalk, driveway, and lawn - but only allow notifications for driveway and lawn. During an event someone was detected originally on the sidewalk, then driveway, lawn, and back to driveway. In this case, you should only receive two notifications. Once for the first time the person entered the driveway zone, and a second when they entered the lawn zone. 

    **With Web API event query**, we only query the event from Frigate one time. So currently, only one alert would be sent depending on the detected zones at the time the web API was queried for new events.

- **unzoned** (Optional - Default: `allow`)
    - Env: `FN_ALERTS__ZONES__UNZONED`
    - Controls alerts on events outside a zone
    - By default, events without a zone will generate alerts
    - Set to `drop` to prevent generating alerts from events without a zone
- **allow** (Optional)
    - Env: `FN_ALERTS__ZONES__ALLOW`
    - Specify a list of zones to allow notifications
    - All other zones will be ignored
    - If `unzoned` is set to `allow`, notifications will still be sent on events without any zone info
    - If configuring via environment variable, separate zone names by semicolon
- **block** (Optional)
    - Env: `FN_ALERTS__ZONES__BLOCK`
    - Specify a list of zones to always ignore
    - This takes precedence over the `allow` list
    - If configuring via environment variable, separate zone names by semicolon

```yaml title="Config File Snippet"
alerts:
  zones:
    unzoned: allow
    allow:
     - test_zone_01
    block:
     - test_zone_02
```

### Labels

Similar to [zones](#zones), notifications can be filtered based on labels. By default, the app will generate notifications regardless of any labels received from Frigate. Using this config section, certain labels can be blocked from sending notifications - or an allowlist can be provided to only generate alerts from specified labels.

- **min_score** (Optional - Default: `0`)
    - Env: `FN_ALERTS__LABELS__MIN_SCORE`
    - Filter by minimum label score, based on Frigate `top_score` value
    - Scores are a percent accuracy of object identification (0-100)
    - For example, to filter objects under 80% accuracy, set `min_score: 80`
    - By default, any score above 0 will generate an alert
- **Per-profile min_score** (Optional)
    - Each provider profile's filters can also carry a `min_score` map (`label: 0.0-1.0`), so different labels can have different minimum scores per channel — see [Alert Profiles & Filters](profilesandfilters.md)
    - A label's detections are dropped only when every scored detection of that label is below its minimum; detections without a score are never dropped
- **allow** (Optional)
    - Env: `FN_ALERTS__LABELS__ALLOW`
    - Specify a list of labels to allow notifications
    - If set, all other labels will be ignored
    - If not set, all labels will generate notifications
    - If configuring via environment variable, separate label names by semicolon
- **block** (Optional)
    - Env: `FN_ALERTS__LABELS__BLOCK`
    - Specify a list of labels to always ignore
    - This takes precedence over the `allow` list
    - If configuring via environment variable, separate label names by semicolon

```yaml title="Config File Snippet"
alerts:
  labels:
    min_score: 80
    allow:
     - person
     - dog
    block:
     - bird
```

### Sublabels

Filter by sublabels, just like normal [labels](#labels).

- **allow** (Optional)
    - Env: `FN_ALERTS__SUBLABELS__ALLOW`
    - Specify a list of sublabels to allow notifications
    - If set, all other sublabels will be ignored
    - If not set, all sublabels will generate notifications
    - If configuring via environment variable, separate sublabel names by semicolon
- **block** (Optional)
    - Env: `FN_ALERTS__SUBLABELS__BLOCK`
    - Specify a list of sublabels to always ignore
    - This takes precedence over the `allow` list
    - If configuring via environment variable, separate sublabel names by semicolon

```yaml title="Config File Snippet"
alerts:
  sublabels:
    allow:
     - ABCD
     - EFGH
    block:
     - XYZ
```

### License Plate

Include license plate recognition data in notifications, if enabled in Frigate.

- **enabled** (Optional - Default: `false`)
    - Env: `FN_ALERTS__LICENSE_PLATE__ENABLED`
    - Specify whether to wait for license plate recognition data when Frigate detects a car & license plate
    - This will re-check the Frigate for license plate information every 2 seconds with a 10 second maximum
- **allow** (Optional)
    - Env: `FN_ALERTS__LICENSE_PLATE__ALLOW`
    - Specify a list of license plates to allow notifications
    - If set, all other license plates will be ignored
    - If not set, all license plates will generate notifications
    - If configuring via environment variable, separate license plates by semicolon
- **block** (Optional)
    - Env: `FN_ALERTS__LICENSE_PLATE__BLOCK`
    - Specify a list of license plates to always ignore
    - This takes precedence over the `allow` list
    - If configuring via environment variable, separate license plates by semicolon

```yaml title="Config File Snippet"
alerts:
  license_plate:
    enabled: true
    allow:
     - ABCD
     - EFGH
    block:
     - XYZ
```

### Apprise API

!!!important
    Notifications via Apprise require an external service: [https://github.com/caronc/apprise-api](https://github.com/caronc/apprise-api)

    Please follow the instructions on the [apprise api](https://github.com/caronc/apprise-api) repo for set up & configuration. This service exposes a REST API that Frigate-Notify-Plus uses to forward notifications to various notification providers.

    ⚠️ Not all Apprise notification providers support sending attachments. See the full list [here](https://github.com/caronc/apprise/wiki).

- **enabled** (Optional - Default: `false`)
    - Env: `FN_ALERTS__APPRISE_API__ENABLED`
    - Set to `true` to enable alerting via Apprise API
- **server** (Required)
    - Env: `FN_ALERTS__APPRISE_API__SERVER`
    - Full URL of the desired [apprise api](https://github.com/caronc/apprise-api) container
    - Required if this alerting method is enabled
- **token** (Required - Unless `urls` is used)
    - Env: `FN_ALERTS__APPRISE_API__TOKEN`
    - Config token in apprise api
    - Required if this alerting method is enabled
- **urls** (Required - Unless `token` is used)
    - Env: `FN_ALERTS__APPRISE_API__URLS`
    - Destination Apprise URLs to forward notifications to
    - See supported providers & example URL formats [here](https://github.com/caronc/apprise?tab=readme-ov-file#supported-notifications)
    - If configuring via environment variable, separate URLs by semicolon
- **tags** (Optional - Required if `token` is used)
    - Env: `FN_ALERTS__APPRISE_API__TAGS`
    - If using a config token, specify target tags to notify
    - If configuring via environment variable, separate tags by semicolon
- **title** (Optional)
    - Optionally overrride global message title for this notification provider
    - Title value can utilize [template variables](./templates.md#available-variables)
- **ignoressl** (Optional - Default: `false`)
    - Env: `FN_ALERTS__APPRISE_API__IGNORESSL`
    - Set to `true` to allow self-signed certificates
- **template** (Optional)
    - Env: `FN_ALERTS__APPRISE_API__TEMPLATE`
    - Optionally specify a custom notification template
    - For more information on template syntax, see [Alert Templates](./templates.md#alert-templates)

- **proxy** (Optional)
    - Env: `FN_ALERTS__APPRISE_API__PROXY`
    - Outbound proxy override for this profile: leave empty to follow `alerts.general.proxy`, set to `direct` to force a direct connection, or set a proxy URL of its own (`http://`, `https://`, `socks5://` or `socks5h://`, optionally with credentials)

```yaml title="Config File Snippet"
alerts:
  apprise_api:
    enabled: false
    server:
    token:
    urls:
      - ntfy://xxxxxxxx/frigate
      - discord://xxxxxxxxxxx
    tags:
      - ntfy
    title:
    ignoressl: true
    template:
```

### Bark

Bark sends iOS push notifications via a Bark server (the public server at `https://api.day.app`, or a self-hosted server). The event snapshot is attached as the notification image: Bark carries an image URL and the phone fetches it (Bark has no base64 image support). With `frigate.public_url` set, the image is addressed by the public URL, which the phone must be able to reach. Without a public URL, the Frigate LAN address is sent as-is — the image loads when the phone is on the LAN/VPN, and outside the LAN only the image is missing while the notification still arrives.

- **enabled** (Optional - Default: `false`)
    - Env: `FN_ALERTS__BARK__ENABLED`
    - Set to `true` to enable alerting via Bark
- **server** (Optional - Default: `https://api.day.app`)
    - Env: `FN_ALERTS__BARK__SERVER`
    - Bark server URL
- **device_key** (Required)
    - Env: `FN_ALERTS__BARK__DEVICE_KEY`
    - The device key from the Bark app on your iPhone
- **sound** (Optional)
    - Env: `FN_ALERTS__BARK__SOUND`
    - Notification sound, for example `alarm.caf`
- **badge** (Optional - Default: `0`)
    - Env: `FN_ALERTS__BARK__BADGE`
    - Badge number shown on the app icon; `0` omits the badge field
- **icon** (Optional)
    - Env: `FN_ALERTS__BARK__ICON`
    - Notification icon URL
- **url** (Optional)
    - Env: `FN_ALERTS__BARK__URL`
    - URL opened when the Bark notification is tapped
- **group** (Optional)
    - Env: `FN_ALERTS__BARK__GROUP`
    - Notification group
- **level** (Optional)
    - Env: `FN_ALERTS__BARK__LEVEL`
    - Notification level: `active`, `timeSensitive`, or `passive`; empty sends the server default
- **update_in_place** (Optional - Default: `true`)
    - Sends a stable per-review `id` so the GenAI update replaces the initial notification instead of stacking a second one. On by default since v0.3.0; needs Bark app >= 1.5.2 and bark-server >= 2.2.5 (older versions ignore the id and stack as before). Set to `false` to keep the old stacking behaviour. See [Actions](#actions-notification-buttons)
- **ack_action** (Optional - Default: `update`)
    - What an acknowledgement on another channel does to this Bark copy: `update` rewrites it as acknowledged, `delete` removes it (deletion travels as a silent push and may arrive late)

- **proxy** (Optional)
    - Env: `FN_ALERTS__BARK__PROXY`
    - Outbound proxy override for this profile: leave empty to follow `alerts.general.proxy`, set to `direct` to force a direct connection, or set a proxy URL of its own (`http://`, `https://`, `socks5://` or `socks5h://`, optionally with credentials)

```yaml title="Config File Snippet"
alerts:
  bark:
    - enabled: true
      server: https://api.day.app
      device_key: xxxxxxxxxxxxxxxx
      level: active
      update_in_place: true
      ack_action: update
```

### Discord

- **enabled** (Optional - Default: `false`)
    - Env: `FN_ALERTS__DISCORD__ENABLED`
    - Set to `true` to enable alerting via Discord webhooks
- **webhook** (Required)
    - Env: `FN_ALERTS__DISCORD__WEBHOOK`
    - Full URL of the desired Discord webhook to send alerts through
    - Required if this alerting method is enabled
    - Check [Discord's](https://support.discord.com/hc/en-us/articles/228383668-Intro-to-Webhooks) docs for how to create a webhook
- **disable_embed** (Optional)
    - Env: `FN_ALERTS__DISCORD__DISABLE_EMBED`
    - By default, notifications are sent as Discord embedded message
    - Set to `true` to disable this
- **title** (Optional)
    - Env: `FN_ALERTS__DISCORD__TITLE`
    - Optionally overrride global message title for this notification provider
    - Title value can utilize [template variables](./templates.md#available-variables)
- **template** (Optional)
    - Env: `FN_ALERTS__DISCORD__TEMPLATE`
    - Optionally specify a custom notification template
    - For more information on template syntax, see [Alert Templates](./templates.md#alert-templates)

- **proxy** (Optional)
    - Env: `FN_ALERTS__DISCORD__PROXY`
    - Outbound proxy override for this profile: leave empty to follow `alerts.general.proxy`, set to `direct` to force a direct connection, or set a proxy URL of its own (`http://`, `https://`, `socks5://` or `socks5h://`, optionally with credentials)

```yaml title="Config File Snippet"
alerts:  
  discord:
    enabled: false
    webhook: https://<your-discord-webhook-here>
    title:
    template:
```

### Gotify

- **enabled** (Optional - Default: `false`)
    - Env: `FN_ALERTS__GOTIFY__ENABLED`
    - Set to `true` to enable alerting via Gotify
- **server** (Required)
    - Env: `FN_ALERTS__GOTIFY__SERVER`
    - IP or hostname of the target Gotify server
    - Required if this alerting method is enabled
- **token** (Required)
    - Env: `FN_ALERTS__GOTIFY__TOKEN`
    - App token associated with this app in Gotify
    - Required if this alerting method is enabled
- **priority** (Optional - Default: `0`)
    - Optionally specify message priority
    - Valid range: 0-10
- **title** (Optional)
    - Env: `FN_ALERTS__GOTIFY__TITLE`
    - Optionally overrride global message title for this notification provider
    - Title value can utilize [template variables](./templates.md#available-variables)
- **ignoressl** (Optional - Default: `false`)
    - Env: `FN_ALERTS__GOTIFY__IGNORESSL`
    - Set to `true` to allow self-signed certificates
- **template** (Optional)
    - Env: `FN_ALERTS__GOTIFY__TEMPLATE`
    - Optionally specify a custom notification template
    - For more information on template syntax, see [Alert Templates](./templates.md#alert-templates)
- **actions_enabled** (Optional - Default: `false`)
    - Attach acknowledge/silence action buttons (`client::action`). They render only in the Gotify web UI >= 3.2.0 — the Android app does not show them — and the browser must reach `alerts.actions.callback_base_url`. See [Actions](#actions-notification-buttons)
- **action_buttons** (Optional)
    - Which buttons to attach (at most 3 of `ack`, `snooze`, `silence`, `silence_morning`, `silence_all`, `restore`); empty means `ack` + `silence` + `silence_morning`
- Tapping a Gotify notification opens the Frigate review (`client::notification.click.url`, added in v0.3.0), and the app token is sent in the `X-Gotify-Key` header instead of the URL query, so it no longer lands in proxy/access logs

- **proxy** (Optional)
    - Env: `FN_ALERTS__GOTIFY__PROXY`
    - Outbound proxy override for this profile: leave empty to follow `alerts.general.proxy`, set to `direct` to force a direct connection, or set a proxy URL of its own (`http://`, `https://`, `socks5://` or `socks5h://`, optionally with credentials)

```yaml title="Config File Snippet"
alerts:  
  gotify:
    enabled: false
    server: gotify.your.domain.tld
    token: ABCDEF
    priority:
    title:
    ignoressl: true
    template:
```

### Matrix

- **enabled** (Optional - Default: `false`)
    - Env: `FN_ALERTS__MATRIX__ENABLED`
    - Set to `true` to enable alerting via Matrix webhooks
- **server** (Required)
    - Env: `FN_ALERTS__MATRIX__SERVER`
    - Full URL of the desired Matrix homeserver
    - Required if this alerting method is enabled
- **username** (Required)
    - Env: `FN_ALERTS__MATRIX__USERNAME`
    - Username of Matrix user
- **password** (Required)
    - Env: `FN_ALERTS__MATRIX__PASSWORD`
    - Password for Matrix user
- **roomid** (Required)
    - Env: `FN_ALERTS__MATRIX__ROOMID`
    - Target Room ID to send notifications
    - Format: `"!<roomid>:<matrixhomeserver>"`
        - Note: This **must** be wrapped in quotes
    - Notification user must be invited to this room
- **ignoressl** (Optional - Default: `false`)
    - Env: `FN_ALERTS__MATRIX__IGNORESSL`
    - Set to `true` to allow self-signed certificates
- **template** (Optional)
    - Env: `FN_ALERTS__MATRIX__TEMPLATE`
    - Optionally specify a custom notification template
    - For more information on template syntax, see [Alert Templates](./templates.md#alert-templates)

- **proxy** (Optional)
    - Env: `FN_ALERTS__MATRIX__PROXY`
    - Outbound proxy override for this profile: leave empty to follow `alerts.general.proxy`, set to `direct` to force a direct connection, or set a proxy URL of its own (`http://`, `https://`, `socks5://` or `socks5h://`, optionally with credentials)

```yaml title="Config File Snippet"
  matrix:
    enabled: false
    server: https://matrix.your.domain.tld
    username: someuser
    password: somepass
    roomid: "!abcd1234:matrix.your.domain.tld"
    ignoressl: true
    template:
```

### Mattermost

- **enabled** (Optional - Default: `false`)
    - Env: `FN_ALERTS__MATTERMOST__ENABLED`
    - Set to `true` to enable alerting via Mattermost webhooks
- **webhook** (Required)
    - Env: `FN_ALERTS__MATTERMOST__WEBHOOK`
    - Full URL of the desired Mattermost webhook to send alerts through
    - Required if this alerting method is enabled
    - Check [Mattermost's](https://developers.mattermost.com/integrate/webhooks/incoming/) docs for how to create a webhook
- **channel** (Optional)
    - Env: `FN_ALERTS__MATTERMOST__CHANNEL`
    - Override destination channel to post messages, if allowed by Mattermost config
- **username** (Optional)
    - Env: `FN_ALERTS__MATTERMOST__USERNAME`
    - Override username to post messages as, if allowed by Mattermost config
- **priority** (Optional - Default: `standard`)
    - Env: `FN_ALERTS__MATTERMOST__PRIORITY`
    - Set message priority
    - Options: `standard`, `important`, `urgent`
- **ignoressl** (Optional - Default: `false`)
    - Env: `FN_ALERTS__MATTERMOST__IGNORESSL`
    - Set to `true` to allow self-signed certificates
- **headers** (Optional)
    - Env: `FN_ALERTS__MATTERMOST__HEADERS`
    - Send additional HTTP headers with Mattermost webhook
    - Header values can utilize [template variables](./templates.md#available-variables)
    - Header format: `Header: Value`
    - Example: `Authorization: Basic abcd1234`
- **template** (Optional)
    - Env: `FN_ALERTS__MATTERMOST__TEMPLATE`
    - Optionally specify a custom notification template
    - For more information on template syntax, see [Alert Templates](./templates.md#alert-templates)

- **proxy** (Optional)
    - Env: `FN_ALERTS__MATTERMOST__PROXY`
    - Outbound proxy override for this profile: leave empty to follow `alerts.general.proxy`, set to `direct` to force a direct connection, or set a proxy URL of its own (`http://`, `https://`, `socks5://` or `socks5h://`, optionally with credentials)

```yaml title="Config File Snippet"
  mattermost:
    enabled: false
    webhook: https://mattermost.your.domain.tld
    channel: frigate-notifications
    username: frigate-notify-plus
    priority: standard
    ignoressl: true
    headers:
    template:
```

### Ntfy

!!!note
    If you're self-hosting Ntfy, you'll need to ensure support for [attachments](https://docs.ntfy.sh/config/#attachments) is enabled.

- **enabled** (Optional - Default: `false`)
    - Env: `FN_ALERTS__NTFY__ENABLED`
    - Set to `true` to enable alerting via Ntfy
- **server** (Required)
    - Env: `FN_ALERTS__NTFY__SERVER`
    - Full URL of the desired Ntfy server
    - Required if this alerting method is enabled
- **topic** (Required)
    - Env: `FN_ALERTS__NTFY__TOPIC`
    - Destination topic that will receive alert notifications
    - Required if this alerting method is enabled
- **ignoressl** (Optional - Default: `false`)
    - Env: `FN_ALERTS__NTFY__IGNORESSL`
    - Set to `true` to allow self-signed certificates
- **title** (Optional)
    - Env: `FN_ALERTS__NTFY__TITLE`
    - Optionally overrride global message title for this notification provider
    - Title value can utilize [template variables](./templates.md#available-variables)
- **headers** (Optional)
    - Env: `FN_ALERTS__NTFY__HEADERS`
    - Send additional HTTP headers to Ntfy server
    - Header values can utilize [template variables](./templates.md#available-variables)
    - Header format: `Header: Value`
    - Example: `Authorization: Basic abcd1234`
    - **Note:** Notifications via Ntfy are sent with a default action button that links to the event clip. This can be overridden by defining a custom `X-Action` header here
- **template** (Optional)
    - Env: `FN_ALERTS__NTFY__TEMPLATE`
    - Optionally specify a custom notification template
    - For more information on template syntax, see [Alert Templates](./templates.md#alert-templates)
- **actions_enabled** (Optional - Default: `false`)
    - Attach up to 3 acknowledge/silence http action buttons, executed by the phone itself: the phone must reach `alerts.actions.callback_base_url` (same LAN, VPN, or public HTTPS reverse proxy); on mobile data without a VPN a LAN address does nothing. With buttons on, the view action demotes to the click URL and a `sequence_id` lets the GenAI update replace the notification in place. See [Actions](#actions-notification-buttons)
- **action_buttons** (Optional)
    - Which buttons to attach (at most 3 of `ack`, `snooze`, `silence`, `silence_morning`, `silence_all`, `restore`); empty means `ack` + `silence` + `silence_morning`

- **proxy** (Optional)
    - Env: `FN_ALERTS__NTFY__PROXY`
    - Outbound proxy override for this profile: leave empty to follow `alerts.general.proxy`, set to `direct` to force a direct connection, or set a proxy URL of its own (`http://`, `https://`, `socks5://` or `socks5h://`, optionally with credentials)

```yaml title="Config File Snippet"
alerts: 
  ntfy:
    enabled: true
    server: https://ntfy.your.domain.tld
    topic: frigate
    ignoressl: true
    title:
    headers:
    template:
```

### Pushover

- **enabled** (Optional - Default: `false`)
    - Env: `FN_ALERTS__PUSHOVER__ENABLED`
    - Set to `true` to enable alerting via Pushover
- **token** (Required)
    - Env: `FN_ALERTS__PUSHOVER__TOKEN`
    - Pushover application API token
    - Required if this alerting method is enabled
- **userkey** (Required)
    - Env: `FN_ALERTS__PUSHOVER__USERKEY`
    - Recipient user or group key from Pushover dashboard
    - Required if this alerting method is enabled
- **devices** (Optional)
    - Env: `FN_ALERTS__PUSHOVER__DEVICES`
    - Optionally specify list of devices to send notifications to
    - If left empty, all devices will receive the notification
- **sound** (Optional)
    - Env: `FN_ALERTS__PUSHOVER__SOUND`
    - Specify custom sound for notifications from this app
    - For available values, see the [Pushover Docs](https://pushover.net/api#sounds)
- **priority** (Optional)
    - Env: `FN_ALERTS__PUSHOVER__PRIORITY`
    - Optionally set message priority
    - Valid priorities are -2, -1, 0, 1, 2
- **retry** (Optional)
    - Env: `FN_ALERTS__PUSHOVER__RETRY`
    - Message retry in seconds until message is acknowledged
    - If `priority` is set to 2, this is required
    - Minimum value is 30 seconds
- **expire** (Optional)
    - Env: `FN_ALERTS__PUSHOVER__EXPIRE`
    - Expiration timer for message retry
    - If `priority` is set to 2, this is required
- **ttl** (Optional)
    - Env: `FN_ALERTS__PUSHOVER__TTL`
    - Optionally set lifetime of message, in seconds
    - If set, message notifications are deleted from devices after this time
- **title** (Optional)
    - Env: `FN_ALERTS__PUSHOVER__TITLE`
    - Optionally overrride global message title for this notification provider
    - Title value can utilize [template variables](./templates.md#available-variables)
- **template** (Optional)
    - Env: `FN_ALERTS__PUSHOVER__TEMPLATE`
    - Optionally specify a custom notification template
    - For more information on template syntax, see [Alert Templates](./templates.md#alert-templates)

- **proxy** (Optional)
    - Env: `FN_ALERTS__PUSHOVER__PROXY`
    - Outbound proxy override for this profile: leave empty to follow `alerts.general.proxy`, set to `direct` to force a direct connection, or set a proxy URL of its own (`http://`, `https://`, `socks5://` or `socks5h://`, optionally with credentials)

```yaml title="Config File Snippet"
  pushover:
    enabled: true
    token: aaaaaaaaaaaaaaaaaaaaaa
    userkey: bbbbbbbbbbbbbbbbbbbbbb
    devices: device1,device2
    sound:
    priority: 0
    retry:
    expire:
    ttl:
    title:
    template:
```

### Signal

!!!important
    Signal notifications rely on an external service to handle communication to Signal: [https://github.com/bbernhard/signal-cli-rest-api](https://github.com/bbernhard/signal-cli-rest-api)

    Please follow the instructions on the [signal-cli-rest-api](https://github.com/bbernhard/signal-cli-rest-api) repo for set up & configuration. This service exposes a REST API that Frigate-Notify-Plus uses to forward notifications to Signal.

- **enabled** (Optional - Default: `false`)
    - Env: `FN_ALERTS__SIGNAL__ENABLED`
    - Set to `true` to enable alerting via Ntfy
- **server** (Required)
    - Env: `FN_ALERTS__SIGNAL__SERVER`
    - Full URL of the desired [signal-cli-rest-api](https://github.com/bbernhard/signal-cli-rest-api) container
    - Required if this alerting method is enabled
- **account** (Required)
    - Env: `FN_ALERTS__SIGNAL__ACCOUNT`
    - Signal account used to send notifications
    - This is the full phone number including country code (ex. `+12223334444`)
    - Required if this alerting method is enabled
- **recipients** (Required)
    - Env: `FN_ALERTS__SIGNAL__RECIPIENTS`
    - One or more Signal recipients that will receive notifications
    - This is the full phone number including country code (ex. `+12223334444`)
    - Required if this alerting method is enabled
- **ignoressl** (Optional - Default: `false`)
    - Env: `FN_ALERTS__SIGNAL__IGNORESSL`
    - Set to `true` to allow self-signed certificates
- **template** (Optional)
    - Env: `FN_ALERTS__SIGNAL__TEMPLATE`
    - Optionally specify a custom notification template
    - For more information on template syntax, see [Alert Templates](./templates.md#alert-templates)

- **proxy** (Optional)
    - Env: `FN_ALERTS__SIGNAL__PROXY`
    - Outbound proxy override for this profile: leave empty to follow `alerts.general.proxy`, set to `direct` to force a direct connection, or set a proxy URL of its own (`http://`, `https://`, `socks5://` or `socks5h://`, optionally with credentials)

```yaml title="Config File Snippet"
alerts:
  signal:
    enabled: false
    server: https://signal-cli-rest-api.your.domain.tld
    account: +12223334444
    recipients:
     - +15556667777
    ignoressl: true
    template:
```

### SMTP

- **enabled** (Optional - Default: `false`)
    - Env: `FN_ALERTS__SMTP__ENABLED`
    - Set to `true` to enable alerting via SMTP
- **server** (Required)
    - Env: `FN_ALERTS__SMTP__SERVER`
    - IP or hostname of the target SMTP server
    - Required if this alerting method is enabled
- **port** (Required)
    - Env: `FN_ALERTS__SMTP__PORT`
    - Port of the target SMTP server
    - Required if this alerting method is enabled
- **tls** (Optional - Default: `false`)
    - Env: `FN_ALERTS__SMTP__TLS`
    - Set to `true` if SMTP TLS is required
- **authtype** (Optional = Default: `plain`)
    - ENV: `FN__ALERTS__SMTP__AUTHTYPE`
    - Set SMTP Authentication type
    - Valid options: `plain, plain-noenc, login, login-noenc, noauth, cram-md5, xoauth2, scram-sha-1, scram-sha-1-plus, scram-sha-256, scram-sha-256-plus, autodiscover`
- **user** (Optional)
    - Env: `FN_ALERTS__SMTP__USER`
    - Add SMTP username for authentication
    - If username & password are not set, then authentication is disabled
- **password** (Optional)
    - Env: `FN_ALERTS__SMTP__PASSWORD`
    - Password of SMTP user
    - Required if `user` is set
- **from** (Optional)
    - Env: `FN_ALERTS__SMTP__FROM`
    - Set sender address for outgoing messages
    - If left blank but authentication is configured, then `user` will be used
- **recipient** (Required)
    - Env: `FN_ALERTS__SMTP__RECIPIENT`
    - Comma-separated list of email recipients
    - Required if this alerting method is enabled
- **thread** (Optional - Default: `day`)
    - Env: `FN_ALERTS__SMTP__THREAD`
    - Control how SMTP notifications are threaded, if your email client supports it
    - Valid threading options are `day` or `camera`
    - **Note:** per `camera` threads will still roll-over each day
    - **Note:** If you modify the default frigate-notify-plus message title, you may break threading if the subject changes between notifications
- **template** (Optional)
    - Env: `FN_ALERTS__SMTP__TEMPLATE`
    - Optionally specify a custom notification template
    - For more information on template syntax, see [Alert Templates](./templates.md#alert-templates)
- **title** (Optional)
    - Env: `FN_ALERTS__SMTP__TITLE`
    - Optionally overrride global message title for this notification provider
    - Title value can utilize [template variables](./templates.md#available-variables)
- **ignoressl** (Optional - Default: `false`)
    - Env: `FN_ALERTS__SMTP__IGNORESSL`
    - Set to `true` to allow self-signed certificates
- **msguuid** (Optional - Default: `false`)
    - Env: `FN_ALERTS__SMTP__MSGUUID`
    - Set to `true` to generate message-id from uuid

- **proxy** (Optional)
    - Env: `FN_ALERTS__SMTP__PROXY`
    - Outbound proxy override for this profile: leave empty to follow `alerts.general.proxy`, set to `direct` to force a direct connection, or set a proxy URL of its own (`http://`, `https://`, `socks5://` or `socks5h://`, optionally with credentials)

```yaml title="Config File Snippet"
alerts:  
  smtp:
    enabled: false
    server: smtp.your.domain.tld
    port: 587
    tls: true
    authtype: login
    from: test_user@your.domain.tld
    user: test_user@your.domain.tld
    password: test_pass
    recipient: nvr_group@your.domain.tld, someone_else@your.domain.tld
    title:
    msguuid:
    template:
    ignoressl:
```

### Telegram

!!! note
    There is an [issue](https://github.com/0x2142/frigate-notify/issues/54#issuecomment-2148564526) with Telegram alerts if you use URL-embedded credentials for your Frigate links, for example: `https://user:pass@frigate.domain.tld`

    Telegram appears to incorrectly process these URLs, which will cause the camera & clip links  to become unclickable within Telegram.

In order to use Telegram for alerts, a bot token & chat ID are required.

To obtain a bot token, follow [this](https://core.telegram.org/bots#how-do-i-create-a-bot) doc to message @BotFather.

Once you have a bot token, make sure to initiate a chat message with your bot. Then visit the following URL:

- `https://api.telegram.org/bot<BOT_TOKEN>/getUpdates`
- Replace `<BOT_TOKEN>` with the API token provided by @BotFather.

Within the response, locate your message to the bot, then grab the ID under `message > chat > id`. An example response is shown below, where `999999999` is the ID we need to save:

```json
{
  "update_id": 1234567,
  "message": {
    "chat": {
      "id": 999999999,
      "first_name": "Test User",
      "username": "test-username1234",
      "type": "private"
    }
  }
}
```

- **enabled** (Optional - Default: `false`)
    - Env: `FN_ALERTS__TELEGRAM__ENABLED`
    - Set to `true` to enable alerting via Telegram
- **chatid** (Required)
    - Env: `FN_ALERTS__TELEGRAM__CHATID`
    - Chat ID for the alert recipient
    - Required if this alerting method is enabled
- **token** (Required)
    - Env: `FN_ALERTS__TELEGRAM__TOKEN`
    - Bot token generated from [@BotFather](https://core.telegram.org/bots#how-do-i-create-a-bot)
    - Required if this alerting method is enabled
- **send_clip** (Optional - Default: `false`)
    - Env: `FN_ALERTS__TELEGRAM__SEND_CLIP`
    - Optionally send event video clip instead of snapshot image
    - **Note**: Clips may take a short while to become available. Use [`max_snap_retry`](#general) to control how long frigate-notify-plus will wait for the clip to become available
- **send_clip_after_snapshot** (Optional - Default: `false`)
    - Env: `FN_ALERTS__TELEGRAM__SEND_CLIP_AFTER_SNAPSHOT`
    - Optionally send the snapshot image immediately, then replace that same message with the event video clip once it becomes available
    - Unlike `send_clip` (which waits for the clip before sending anything), this delivers the snapshot right away and upgrades it to video in-place — so a fast notification is always sent, and the snapshot is kept if the clip never becomes available or exceeds `clip_max_size`
    - Takes precedence over `send_clip` when both are enabled
    - **Note**: Clips may take a short while to become available. Use [`max_snap_retry`](#general) to control how long frigate-notify-plus will wait for the clip to become available
- **clip_max_size** (Optional - Default: `50`)
    - Env: `FN_ALERTS__TELEGRAM__CLIP_MAX_SIZE`
    - Maximum clip size, in MB, that will be uploaded when replacing the snapshot via `send_clip_after_snapshot`. Larger clips are skipped and the snapshot is kept
    - Telegram's cloud Bot API caps bot uploads at **50 MB**. If you run a [self-hosted Local Bot API server](https://core.telegram.org/bots/api#using-a-local-bot-api-server) you can raise this up to `2000`
- **clip_transcode** (Optional - Default: `false`)
    - Env: `FN_ALERTS__TELEGRAM__CLIP_TRANSCODE`
    - Optionally re-encode the clip to a smaller H.264/AAC video before it is uploaded, so it is lighter to download. Applies to both `send_clip` and `send_clip_after_snapshot`
    - Requires `ffmpeg`, which is included in the Docker image. If running the binary directly, `ffmpeg` must be installed
    - When enabled, `clip_max_size` applies to the transcoded clip
    - If the transcode fails or exceeds `clip_transcode_timeout`, the snapshot is sent or kept instead
    - If the transcoded clip is not smaller than the original, the original is sent
    - Only one clip is transcoded at a time. Each one logs its size before & after and the time taken
- **clip_transcode_height** (Optional - Default: `720`)
    - Env: `FN_ALERTS__TELEGRAM__CLIP_TRANSCODE_HEIGHT`
    - Maximum height, in pixels, of the transcoded clip. Width follows the aspect ratio, and smaller clips are not upscaled
- **clip_transcode_bitrate** (Optional - Default: `1000`)
    - Env: `FN_ALERTS__TELEGRAM__CLIP_TRANSCODE_BITRATE`
    - Maximum video bitrate, in kbit/s, of the transcoded clip. Audio adds 64 kbit/s
    - The default produces roughly 1.3 MB for a 10 second clip, or 8 MB for a minute
- **clip_transcode_timeout** (Optional - Default: `120`)
    - Env: `FN_ALERTS__TELEGRAM__CLIP_TRANSCODE_TIMEOUT`
    - Maximum time, in seconds, to wait for `ffmpeg` to transcode a clip
- **clip_transcode_vaapi_device** (Optional)
    - Env: `FN_ALERTS__TELEGRAM__CLIP_TRANSCODE_VAAPI_DEVICE`
    - Optionally transcode on a GPU via VAAPI by specifying its render device, for example `/dev/dri/renderD128`. This is faster & uses far less CPU than the default software encoder, at somewhat lower quality for the same bitrate
    - The device must be passed into the container. The Docker image includes the Intel VA driver (x86_64 only)
    - If the GPU transcode fails for any reason, the clip is transcoded in software instead
- **buttons_enabled** (Optional - Default: `false`)
    - Env: `FN_ALERTS__TELEGRAM__BUTTONS_ENABLED`
    - Attach inline silence buttons to every notification from this profile: **Mute 1 hour** (mute this camera 1 hour), **Mute until morning** (until 07:00 local), **Mute everything 1 hour**. After a tap the keyboard becomes **Muted until HH:MM · tap to restore**; tapping restores. The mute is a timed layer only — it never flips the HomeKit/MQTT control switches, expires on its own, and is visible (and cancellable) in the console mute list. Scheduled summaries carry no buttons; test notifications carry a path-check button that never mutes. In a group chat anyone in the chat can tap
    - Taps are received by `getUpdates` long polling (pure outbound, no inbound port or public URL needed), through the same proxy as sending
    - **Warning — exclusive updates**: Telegram allows exactly one updates consumer per bot token. Enabling buttons takes over **all** updates for this bot: if the same bot is used anywhere else to receive (Home Assistant's telegram_bot polling/webhook mode, a script, a webhook), that other use will break or fight this service (409 conflicts, taps split between consumers), and ordinary messages to the bot are consumed here too. Sending from elsewhere is unaffected. **Use a dedicated bot for frigate-notify-plus.** If the bot already has a webhook set, buttons stay inactive (the webhook is never deleted for you) and the console profile card shows the conflict; the same card shows live polling/conflict/error state (`GET /api/v1/telegram/buttons`)
    - Taps queued while the service was down are not executed late after a restart — tap again. Polling failures never affect sending
- **message_thread_id** (Optional)
    - Env: `FN_ALERTS__TELEGRAM__MESSAGE_THREAD_ID`
    - Optionally send notification to a message thread by ID
- **template** (Optional)
    - Env: `FN_ALERTS__TELEGRAM__TEMPLATE`
    - Optionally specify a custom notification template
    - For more information on template syntax, see [Alert Templates](./templates.md#alert-templates)

- **proxy** (Optional)
    - Env: `FN_ALERTS__TELEGRAM__PROXY`
    - Outbound proxy override for this profile: leave empty to follow `alerts.general.proxy`, set to `direct` to force a direct connection, or set a proxy URL of its own (`http://`, `https://`, `socks5://` or `socks5h://`, optionally with credentials)

```yaml title="Config File Snippet"
alerts:  
  telegram:
    enabled: true
    chatid: 123456789
    message_thread_id: 100
    send_clip:
    send_clip_after_snapshot:
    clip_max_size: 50
    clip_transcode:
    clip_transcode_height: 720
    clip_transcode_bitrate: 1000
    clip_transcode_timeout: 120
    clip_transcode_vaapi_device:
    buttons_enabled:
    action_buttons: [silence, silence_morning, silence_all]  # optional, at most 4; empty keeps this classic set
    token: 987654321:ABCDEFGHIJKLMNOP
    template:
```

### Webhook

!!! note
    Webhook alerts are JSON only, and do not contain an image from the event.

```json title="Default webhook message"
{
    "time": "",
    "id": "",
    "camera": "",
    "label": "",
    "score": "",
    "current_zones": "",
    "entered_zones": "",
    "has_clip": "",
    "has_snapshot": "",
    "links": {
         "camera": "",
         "clip": "",
         "snapshot": ""
    },
    "genai": {
         "title": "",
         "summary": "",
         "description": "",
         "threat_level": "",
         "confidence": "",
         "concerns": "",
         "observations": []
    }
}
```

!!! note
    The `genai` field is only included when GenAI data is available from Frigate. If Frigate does not have GenAI configured or no GenAI data is present for the event, this field will be omitted.

- **enabled** (Optional - Default: `false`)
    - Env: `FN_ALERTS__WEBHOOK__ENABLED`
    - Set to `true` to enable alerting via webhook
- **server** (Required)
    - Env: `FN_ALERTS__WEBHOOK__SERVER`
    - Full URL of the desired webhook server
    - Required if this alerting method is enabled
- **ignoressl** (Optional - Default: `false`)
    - Env: `FN_ALERTS__WEBHOOK__IGNORESSL`
    - Set to `true` to allow self-signed certificates
- **method** (Optional - Default: `POST`)
    - Env: `FN_ALERTS__WEBHOOK__METHOD`
    - Set HTTP method for webhook notifications
    - Supports `GET` and `POST`
- **params** (Optional)
    - Env: `FN_ALERTS__WEBHOOK__PARAMS`
    - Set optional HTTP params that will be appended to URL
    - Params can utilize [template variables](./templates.md#available-variables)
    - Format: `param: value`
    - Example: `token: abcd1234`
- **headers** (Optional)
    - Env: `FN_ALERTS__WEBHOOK__HEADERS`
    - Send additional HTTP headers to webhook receiver
    - Header values can utilize [template variables](./templates.md#available-variables)
    - Header format: `Header: Value`
    - Example: `Authorization: Basic abcd1234`
- **template** (Optional)
    - Env: `FN_ALERTS__WEBHOOK__TEMPLATE`
    - Optionally specify a custom notification template
    - Only applies when `method` is `POST`
    - For more information on template syntax, see [Alert Templates](./templates.md#alert-templates)
    - Note: Webhook templates **must** be valid JSON

- **proxy** (Optional)
    - Env: `FN_ALERTS__WEBHOOK__PROXY`
    - Outbound proxy override for this profile: leave empty to follow `alerts.general.proxy`, set to `direct` to force a direct connection, or set a proxy URL of its own (`http://`, `https://`, `socks5://` or `socks5h://`, optionally with credentials)

```yaml title="Config File Snippet"
  webhook:
    enabled: false
    server: 
    ignoressl:
    method:
    params:
    headers:
    template:
```

## Monitor

If enabled, this application will check in with tools like [HealthChecks](https://github.com/healthchecks/healthchecks) or [Uptime Kuma](https://github.com/louislam/uptime-kuma) on a regular interval for health / status monitoring.

- **enabled** (Optional - Default: `false`)
    - Env: `FN_MONITOR__ENABLED`
    - Set to `true` to enable health checks
- **url** (Required)
    - Env: `FN_MONITOR__URL`
    - URL path for health check service
    - Required if monitoring is enabled
- **interval** (Required - Default: `60`)
    - Env: `FN_MONITOR__INTERVAL`
    - Frequency of check-in events
    - Required if monitoring is enabled
- **ignoressl** (Optional - Default: `false`)
    - Env: `FN_MONITOR__IGNORESSL`
    - Set to `true` to allow self-signed certificates

```yaml title="Config File Snippet"
monitor:
  enabled: false
  url: 
  interval: 
  ignoressl: 
```

## State backups and console password

The console's Backup & security page manages two things
that deliberately live outside `config.yml`:

**State backups.** Timestamped zip snapshots under
`<data-dir>/backups` (next to the config file in the legacy layout),
taken automatically on every config save and after switch-store
changes (debounced, at most one per 10 minutes), plus manual
snapshots from the console; the newest 20 are kept. An archive
contains `config.yml`, `switches.json` (switches, scenes, sensors,
schedules), `mute.json`, `stats.json` and `templates/*.template`,
with a `manifest.json` of SHA-256 checksums. It never contains the
HomeKit pairing (`homekit/`), `history.jsonl`, `auth.json`, or
transient state (`telegram_state.json`, `genai_wait.json`), or the
action-button signing secret (`actions_secret`/`ack.json`) — so
restoring cannot unpair your home, replay Telegram button taps,
change the console password, or resurrect notification buttons
issued before the restore (they stop working afterwards). Restore validates the archive and the
restored config first, snapshots the current state as `pre-restore`,
then applies the files and reloads. **Archives contain the same
plaintext secrets as `config.yml`** — they are written with `0600`
permissions; keep downloads somewhere private.

**Restore rehearsal (v0.3.0).** Before restoring, the console can
rehearse a stored or uploaded backup (`POST /api/v1/backups/{name}/rehearse`,
`POST /api/v1/backups/rehearse` for an upload, which is never written
to disk): archive integrity, offline config validation, and a diff
against current state (files added/changed/same, config sections
changed, switch counts, backup vs current version, whether secrets
are present, warnings and blockers) — without touching live state.
Restore itself now uses the same offline validation, so it is no
longer blocked just because Frigate is unreachable at restore time
(the reload after restore still probes Frigate as usual); a rehearsal
that says "restorable" is not contradicted by a Frigate outage.

**Redacted export (v0.3.0).** Downloading with `?redacted=1`
(`GET /api/v1/backups/download?name=...&redacted=1`) strips secrets
for sharing/diagnosis and marks the manifest `redacted`. A redacted
export **cannot be restored** — this version refuses it and the
rehearsal explains why. Warning: older versions do not know the
marker and would restore a redacted archive as-is (with secrets
missing), so never feed a redacted export to an older version.

**Console password (optional, off by default).** The console is
LAN-only and unauthenticated unless you set a password on the same
page (minimum 8 characters). With one set, the console and
`/api/v1/*` require a session: the browser gets an HttpOnly cookie
after login, API clients can send the login token as
`Authorization: Bearer <token>`; `GET /api/v1/healthz` and
`/api/v1/readyz` stay open for probes, and unauthenticated API calls
return `401` JSON. The password is stored only as a
PBKDF2-HMAC-SHA256 hash in `auth.json` next to the config file.
Changing or disabling it requires the current password and revokes
all sessions; five failed logins lock that address out for five
minutes. This is defence in depth for a trusted LAN (or behind a
reverse proxy) — it does not make exposing the port to the internet
a good idea. Forgot the password? Stop the service, delete
`auth.json`, and start again.
