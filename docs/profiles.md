# Frigate config sets (Profiles) & signals

The Frigate connection page carries a config-set card (Frigate calls a whole-config set a Profile; this is unrelated to notification channel settings): active config set, switch/deactivate over MQTT, no Frigate admin session and no Home Assistant required. Scenes can bind a config set (empty = untouched, `none` = deactivate), so scene schedules double as config-set schedules. Switching clears Frigate runtime toggle overrides.

Active state comes from the retained MQTT `profile/state` topic; the available list from Frigate `GET /api/profiles` (manual-entry degradation). Unsupported on Frigate < 0.18; clear errors when MQTT is disabled/disconnected.

State-classification and audio rules (smoke alarm, glass break…) notify as signals; face/plate/object classification writes back onto [ledger](ledger.md) entries. API: `GET /api/v1/frigate/profiles`, `POST /api/v1/frigate/profile`.
