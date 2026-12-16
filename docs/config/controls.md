# Control Switches

Control switches decide whether a notification may go out at all. There are
three kinds, and one store — `switches.json` next to `config.yml` — is the
single source of truth for all of them. The console, the REST API, MQTT and
HomeKit all read and write that store, so a flip in any one place shows up
everywhere else. A restart restores the last state (before v0.1.3 the global
switch was memory-only and reset to ON).

| Switch | Slug | What it controls |
|---|---|---|
| Global | `global` | Every notification. This is what the topbar pill and `POST /api/v1/notif_state` flip. |
| Per-camera | `camera_<id>` | One camera, e.g. `camera_front_door`. Created on first sight of the camera (default ON). A camera Frigate no longer reports has its switch pruned when the console fetches Frigate metadata. |
| Custom | your slug | Bound to one camera, to one channel profile (`telegram#0`), to **instant notifications**, to **scheduled notifications**, or to nothing at all (`all`). Created in the console or via `POST /api/v1/controls`. |

A switch that is OFF drops the alert before cooldown, hourly cap and
delivery, and the drop is recorded in history ("all notifications off" / "camera notifications off" / "instant notifications off" / "scheduled notifications off"). The drop consumes nothing: no cooldown, no cap, no
`LastNotification` stamp. Test notifications intentionally bypass the
switches. A channel switch bound to `telegram#0` removes that one profile
from the sender list while it is OFF; the other profiles keep working.

Two funnels, two gates. Instant notifications are everything that goes
through `sendAlert` — event alerts, audio-only reviews, GenAI caption
updates and threat escalations — and a custom switch bound to **instant
notifications** gates exactly that funnel. Scheduled notifications are
everything that goes through `dispatchSummary` — clock schedules
("scheduled summaries") and idle activity summaries alike — and a
custom switch bound to **scheduled notifications** gates exactly that
funnel. The two gates are independent: instant OFF does not stop a
scheduled summary, scheduled OFF does not stop an event alert. When
several switches of one kind exist, **all** of them must be ON for that
funnel to send. With no switch of a kind, the funnel is open. A custom
switch bound to `all` ("does not control notifications") gates **nothing** — it is
a standalone control bit for MQTT / HomeKit automations, not a
notification gate; that is why the two example switches below
(`instant_notify` / `scheduled_notify`) only started controlling
notifications once they were rebuilt with the new target kinds (v0.1.5).

## MQTT (generic, no discovery)

Switch state is published on the same MQTT connection the app already uses
for Frigate events (same ClientID — a second connection would kick the
first off the broker). The topic prefix defaults to
`frigate-notify-plus` (`alerts.controls.topic_prefix`).

| Topic | Retained | QoS | Payload |
|---|---|---|---|
| `<prefix>/switch/<slug>/state` | yes | 1 | `ON` / `OFF` |
| `<prefix>/switch/<slug>/set` | **no** | 1 | `ON` / `OFF` |
| `<prefix>/scene/<slug>/state` | yes | 1 | `ON` / `OFF` (reflective, see Scenes) |
| `<prefix>/scene/<slug>/set` | **no** | 1 | `ON` activates; `OFF` is ignored (no inverse) and state is re-published |
| `<prefix>/sensor/<camera>/motion` | yes | 1 | `ON` / `OFF` (motion sensor, see Motion sensors; only while enabled) |
| `<prefix>/available` | yes | 1 | `online` / `offline` (last-will) |

Rules of the contract:

- State is retained, commands are never retained.
- `set` and `state` are separate topics; a `set` is only ever answered by a
  state echo, never by writing the `set` topic back.
- Payloads are absolute `ON`/`OFF`, never `TOGGLE`. Anything else — and
  empty payloads (the retained-state delete marker) — is ignored.
- Every accepted `set` is echoed as retained state, normally within 500 ms.
- On (re)connect the app republishes the birth message (`online`), every
  retained state and re-subscribes to every `set` topic (paho does not
  re-subscribe by itself). Graceful shutdown sends retained `offline`; an
  abnormal disconnect is covered by the last-will.
- Deleting a switch clears its retained state (empty retained payload) and
  drops its `set` subscription. Accessory/switch ids are never reused.
- This is a generic contract for any MQTT client. There is no Home
  Assistant discovery in v0.1.3; configure the switch by hand. Example
  (manual MQTT switch, no discovery). The switch in this example is
  named `instant_notify` — since v0.1.5, a switch rebuilt with target
  kind `instant` genuinely controls instant notifications; before that
  it was a standalone control bit that gated nothing:

```yaml
switch:
  - platform: mqtt
    name: "Instant notify"
    state_topic: "frigate-notify-plus/switch/instant_notify/state"
    command_topic: "frigate-notify-plus/switch/instant_notify/set"
    availability_topic: "frigate-notify-plus/available"
    payload_on: "ON"
    payload_off: "OFF"
    state_on: "ON"
    state_off: "OFF"
```

```sh
# Watch a switch (retained state arrives immediately):
mosquitto_sub -h <broker> -t 'frigate-notify-plus/switch/global/state' -v
# Flip it like any client would:
mosquitto_pub -h <broker> -t 'frigate-notify-plus/switch/global/set' -m OFF
```

WebAPI polling mode has no MQTT client, so the Backup & security page
reports "MQTT not enabled" and the demo refuses to run until MQTT is enabled
on the Frigate connection page. Note that Frigate's own `frigate/notifications/set|state`
is a different layer: Frigate decides whether events are pushed at all,
this service decides whether received events are sent to channels.

## HomeKit (native, no Home Assistant)

The app embeds a HomeKit (HAP) bridge — the `izerok/hap` fork of
`brutella/hap` v0.0.35, which adds public `AddAccessory` /
`RemoveAccessory` / `UpdateAccessoryName` so switches sync live — so an
iPhone pairs directly with the app. No Home Assistant, no HomeKit Bridge
plugin, no hub needed for local control (a home hub — Apple TV, HomePod
or a resident iPad — is still needed for remote access and automations).

- One bridge, "Frigate Notify", plus one Switch accessory per control
  switch, on port **51826**.
- Pairing state lives in `<data-dir>/homekit` (the HAP store) plus
  `identity.json` in the same directory (PIN + SetupId).
- The PIN (8 digits) and SetupId are randomly generated on first run and
  persisted. There is no default PIN. The console shows the QR code
  (`X-HM://` URI) and the setup code; the QR is also served at
  `/api/v1/controls/homekit/qr.png`.
- First pairing shows an "Uncertified Accessory" warning — tap "Add
  Anyway". No MFi certification is needed for non-commercial open-source
  use, and there is no "Works with Apple Home" badge.

### Pairing

1. Open the iPhone Home app, tap + → Add Accessory.
2. Scan the QR code on the Backup & security page (Backup & security,
   `#/system/homekit`), or tap "I Don't Have a Code"
   and enter the setup code manually.
3. The switches appear in Home — tap to toggle. The console cannot
   confirm pairing by itself; if nothing appears, check the phone is on
   the same LAN as the app.

### After pairing

- Toggling a switch in the Home app flips the same store, so MQTT state
  and the console follow immediately (and the other way round).
- Adding or removing a switch syncs the accessory live (a few seconds at
  most); pairing is unaffected. The console says so on the controls
  page, and each switch row shows its HomeKit sync state (synced /
  syncing / pending / failed, with a retry button on failure).
- Renaming a switch pushes the new name to the accessory live, and iOS
  may keep showing the old name — it caches accessory names.
- **Hiding a switch from HomeKit** (v0.1.9): every switch row on the
  Switches & scenes page — global, per-camera and custom alike — has a
  "Hide in HomeKit" button. A hidden switch has no
  HomeKit accessory at all: hiding removes it from the Home app live,
  and the row shows a muted "Hidden in HomeKit" badge instead of the sync
  state (`hk_sync` reads `hidden`). The console and MQTT keep
  controlling the switch while it is hidden — its retained state topic
  stays published and `set` commands still work — and the dashboard
  switch widget still lists it. The switch keeps its aid while hidden,
  so showing it again re-adds the accessory with the same HAP identity:
  the Home app tile, its room and its automations survive a hide/show
  cycle (verified against a live HAP server in tests; real-device
  confirmation is still pending). Hiding while the bridge is stopped
  simply excludes the switch from the next bridge start.
- **Forget all pairings** deletes every iPhone pairing and restarts the
  bridge; the bridge identity (PIN/SetupId) is unchanged, so the same
  setup code works again.
- **Reset bridge identity** deletes the identity and all pairings,
  generates a fresh PIN/SetupId and restarts. The bridge appears as a
  brand-new accessory: every iPhone must pair again with the new code.

## Schedules

Every switch can carry timed rules (console: the **Schedule** button on its
row; API: `PUT /api/v1/controls/schedule/<slug>`), e.g. weekdays 08:00 OFF,
18:00 ON. Days use Go numbering (0=Sunday .. 6=Saturday), times are local
`HH:MM`, at most 14 rules per switch; two rules landing on the same minute
resolve to the later rule in the list. A scheduled flip goes through the
same path as a manual one — MQTT retained state, HomeKit accessory and
`last_command_source` (schedule) all update.

Semantics: a schedule is an independent time layer next to quiet hours
(which only suppress sending) and timed mute; neither blocks it. A manual
flip stands until the next scheduled transition — the scheduler never
fights the user. On restart, a transition missed while the process was
down is applied, but only when it is newer than the switch's last change,
so a manual flip made before the restart is never undone by an older rule.
Switch rows carry `schedules` and the computed `next_transition`.

## Scenes

A scene is a named set of switch target states (Away / Home / Night / custom),
applied in one action from the console (Scenes card), over MQTT
(`<prefix>/scene/<slug>/set` with payload `ON`), or from HomeKit, where each
scene is its own switch accessory (hideable like a switch, aid kept).

Scene state is **reflective**, never stored: it reads `ON` exactly when
every member switch currently matches its target, on the MQTT retained
state topic, in the Home app, and in the console ("in effect"). Flip a member by
hand and the scene reads OFF; that also makes the HomeKit scene switch a
usable automation trigger ("when Away turns on"). Turning a scene OFF has
no defined inverse and is a no-op that re-pushes the reflective state.
Member flips record `last_command_source` as 场景. An action referencing a
deleted switch keeps the scene from ever reading active and is skipped
(logged) on activation, so the dangling reference stays visible to fix.

A scene can also bind a **Frigate profile** (`frigate_profile`, set in
the scene form; Frigate 0.18+): activation publishes it to
`frigate/profile/set` (`none` deactivates, empty leaves the profile
untouched), and the reflective state then also requires the active
profile to match — the scene reads OFF until Frigate's retained
`profile/state` echo lands. Scene schedules thereby double as profile
schedules. Switching a profile clears Frigate's runtime toggle
overrides; the profile card on the Frigate connection page says so
next to the buttons.

## Motion sensors

Each camera can opt in to a motion sensor (console: the **Motion sensors**
card; default off). An enabled sensor is a HomeKit **MotionSensor**
accessory (`<camera> motion`, hideable like a switch, aid kept while
hidden) plus the retained MQTT topic
`<prefix>/sensor/<camera>/motion` (`ON`/`OFF`).

The trigger is Frigate's detection pipeline, **not raw pixel motion**:
a review carrying detections (reviews mode) or a tracked-object event
(events mode) marks the camera motion-detected; audio-only reviews do
not. The sensor auto-resets after a global quiet period with no new
trigger (default 60 seconds, adjustable in the console or via
`PUT /api/v1/controls/sensors/reset`). Notification switches, quiet
hours, timed mute and the notification filters deliberately do **not**
gate the sensor — it reports what Frigate saw, so automations can
react while notifications are off. Live motion state is in-memory: a
restart starts every sensor at no-motion. Disabling a sensor removes
the accessory and clears the retained MQTT state (the aid is kept, so
re-enabling restores the same accessory); deleting the camera — in
the console, or Frigate no longer reporting it — deletes the sensor
entirely and its aid is never reused.

## Console

Since v0.5.0 the console is grouped Monitor / Control / Configure /
System and the old settings directory page is gone. **Switches &
scenes** (`#/controls`, Control group) is the daily operation surface:
scenes first with prominent activate keys, the switch list (each row
has a schedule editor), a timed-mute card (per-camera and
mute-all; a mute can carry an optional reason — maintenance / guests / sleeping / other — stored as an optional field in `mute.json`, shown with its expiry and auto-restore note wherever the mute appears, old files load unchanged) and the motion-sensors card; scene create/edit and the
new-switch form fold away. One-time setup lives in **Backup &
security** (`#/system`): the HomeKit pairing card (QR/PIN, bridge
actions), the MQTT topic docs and status, the MQTT demo client and
the HomeKit tips. The Frigate profile card sits on the **Frigate
connection** page (`#/frigate/profile`). The demo really publishes a
`set` through the broker — the same path a Home Assistant client
uses — and waits for the state echo before reporting success; if no
echo arrives it says so instead of showing a green check. The
Overview carries quick controls (scene keys, frequent switches,
mute 1 hour) and the Overview and Switches & scenes pages poll every
5 seconds. Old hash routes keep working as aliases:
`#/config/controls` lands on Switches & scenes,
`#/controls/{mqtt,homekit,demo,tips}` (and the `#/config/controls/…`
forms) land on the matching Backup & security leaf, and
`#/controls/profile` on the Frigate connection profile card.

## API

| Endpoint | Description |
|---|---|
| `GET /api/v1/controls` | List all switches (each row carries `hk_sync` / `hk_sync_error` / `hk_synced_at`) |
| `POST /api/v1/controls` | Create a custom switch `{name, slug, target:{kind, id}}` — kind is `camera` \| `all` \| `channel` \| `instant` \| `scheduled`; `instant` / `scheduled` / `all` take no id |
| `GET /api/v1/controls/<slug>` | One switch |
| `POST /api/v1/controls/<slug>/set` | Flip a switch `{enabled, source?}` |
| `DELETE /api/v1/controls/<slug>` | Delete a custom or per-camera switch (global cannot be deleted) |
| `POST /api/v1/controls/<slug>/rename` | Rename a custom switch `{name}` (syncs to HomeKit live) |
| `POST /api/v1/controls/<slug>/homekit-hidden` | Hide/show a switch in HomeKit `{hidden}` — any switch incl. global; aid kept, MQTT/console unaffected; rows carry `homekit_hidden` |
| `PUT /api/v1/controls/schedule/<slug>` | Replace a switch's timed rules `{rules:[{days:[0-6], time:"HH:MM", on}]}` (empty clears); rows carry `schedules` + `next_transition` |
| `GET /api/v1/controls/scenes` | List scenes with reflective `active` state |
| `POST /api/v1/controls/scenes` | Create a scene `{name, slug, actions:[{slug, on}]}` |
| `PUT /api/v1/controls/scenes/<slug>` | Replace a scene's name and actions |
| `DELETE /api/v1/controls/scenes/<slug>` | Delete a scene (members untouched) |
| `POST /api/v1/controls/scenes/<slug>/activate` | Apply every action (member flips record source 场景） |
| `POST /api/v1/controls/scenes/<slug>/homekit-hidden` | Hide/show a scene in HomeKit `{hidden}` |
| `GET /api/v1/controls/sensors` | List per-camera motion sensors + `reset_seconds` |
| `POST /api/v1/controls/sensors/<camera>/enabled` | Enable/disable one camera's motion sensor `{enabled}` |
| `POST /api/v1/controls/sensors/<camera>/homekit-hidden` | Hide/show a sensor in HomeKit `{hidden}` (aid kept) |
| `PUT /api/v1/controls/sensors/reset` | Set the auto-reset quiet period `{seconds}` (1-3600, default 60) |
| `GET /api/v1/controls/mqtt` | MQTT transport status + topic shapes |
| `GET /api/v1/controls/homekit` | HAP bridge status (incl. `sync_state`, `sync_error`, `restart_state`, `setup_uri`, `setup_code`, `paired`, `paired_count`) |
| `POST /api/v1/controls/homekit/resync` | Reconcile the running bridge with the switch store (live add/remove, state re-push) |
| `POST /api/v1/controls/homekit/restart` | Manually restart the HAP bridge (pairing unaffected) |
| `POST /api/v1/controls/homekit/forget-pairings` | Forget all pairings, restart bridge |
| `POST /api/v1/controls/homekit/reset-identity` | New identity + PIN, restart bridge |
| `POST /api/v1/controls/demo` | Publish a `set` through the broker (simulated MQTT client) |
| `GET /api/v1/controls/homekit/qr.png` | Pairing QR code (PNG) |
| `GET/POST /api/v1/notif_state` | The global switch's alias (unchanged path, now persisted) |

`last_command_source` on a switch is one of `MQTT`, `HomeKit`, `控制台`,
`API`, `定时计划` (schedule), `场景` (scene activation) (and `模拟 MQTT`,
reserved). A demo flip round-trips through the
broker, so it is honestly recorded as `MQTT`.

## Config

```yaml
alerts:
  controls:
    mqtt_enabled: true        # publish switch state to MQTT (needs frigate.mqtt enabled)
    topic_prefix: frigate-notify-plus
    homekit_enabled: true     # run the built-in HomeKit bridge on :51826
```
