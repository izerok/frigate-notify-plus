# Console map (four groups)

Since v0.5.0 the console is organised by task into four groups; v0.6.0/v0.7.0 polish the feedback layer and density on that skeleton, v0.8.0/v0.9.0 polish interaction and first use, and v0.10.0 cuts learning cost (product definition on the wizard first screen, setup-state pill, channel picker hints, common-items directory on the policy page, plain-language stat cards, in-page directory on Backup & security). Backend API and config format have zero migration, and every old hash route redirects to its new home.

![Console overview (Carbon light)](screenshots/en/dashboard.png)

- **Monitor** — Overview (stat strip, Needs attention with direct-fix actions, recent alerts, quick controls) · Delivery ledger · Feedback & noise
- **Control** — Switches & scenes (scenes, switch list, timed mute, motion sensors)
- **Configure** — Channels · Notification policy (Sending rules / GenAI / Threat priority / Quiet hours & filters, four tabs, one save) · Frigate connection (incl. the config-set (Profile) card) · Message templates
- **System** — Backup & security (incl. HomeKit pairing, MQTT topic docs and demo) · App & appearance

Settings search is global (Ctrl/Cmd+K, full keyboard flow) and understands pinyin (full and initials), one-typo words, multi-word phrases and colloquial terms (历史/免打扰/太吵…), including unconfigured channels and camera/scene/switch names. Alt+M toggles the 1-hour mute from anywhere; the sidebar is a real nav landmark with links. Pages initialise lazily and long lists render in chunks; the console HTML is served gzipped with ETag revalidation. Field help folds behind "?" with a "Show all help" toggle. Toasts queue with Undo; core controls flip optimistically and roll back with plain-language errors; a stale-data banner appears when the backend dies. Mobile bottom bar: Overview / Ledger / Feedback / Switches & scenes / Configure; ≥44px touch targets, bottom-sheet confirms, pull-to-refresh, 721–1024px icon rail, 12px font floor. Seven themes × manual light/dark.
