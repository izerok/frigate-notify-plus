# Console map (four groups)

Since v0.5.0 the console is organised by task into four groups; v0.6.0/v0.7.0 polish the feedback layer and density on that skeleton. Backend API and config format have zero migration, and every old hash route redirects to its new home.

![Console overview (Carbon light)](screenshots/en/dashboard.png)

- **Monitor** — Overview (stat strip, Needs attention with direct-fix actions, recent alerts, quick controls) · Delivery ledger · Feedback & noise
- **Control** — Switches & scenes (scenes, switch list, timed mute, motion sensors)
- **Configure** — Channels · Notification policy (Sending rules / GenAI / Threat priority / Quiet & filters, four tabs, one save) · Frigate connection (incl. the profile card) · Message templates
- **System** — Backup & security (incl. HomeKit pairing, MQTT topic docs and demo) · App & appearance

Settings search is global (Ctrl/Cmd+K, aliases, full keyboard flow). Field help folds behind "?" with a "Show all help" toggle. Toasts queue with Undo; core controls flip optimistically and roll back with plain-language errors; a stale-data banner appears when the backend dies. Mobile bottom bar: Overview / Ledger / Feedback / Switches & scenes / Configure; ≥44px touch targets, bottom-sheet confirms, pull-to-refresh, 721–1024px icon rail, 12px font floor. Seven themes × manual light/dark.
