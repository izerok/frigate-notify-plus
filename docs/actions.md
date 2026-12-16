# Action buttons: acknowledge / mute

One action model across Telegram, ntfy and Gotify; Bark updates in place and syncs acks made elsewhere.

- **Telegram**: inline buttons, keyboard flips to a state view you can undo from. Dedicated bot advised; off by default.
- **ntfy / Gotify**: taps call the console from the phone — same LAN, VPN, or public HTTPS reverse proxy required; off-network taps do nothing.
- **Gotify**: buttons only in web UI ≥ 3.2.0, not the Android app.
- **Bark**: in-place updates by default (stable id; Bark app ≥ 1.5.2, bark-server ≥ 2.2.5); GenAI no longer stacks a second push.

The same buttons mark alerts useful/false-alarm for [feedback & noise](digest-feedback.md); marking is independent of ack.

## Critical re-reminders (unacknowledged)

Off by default (`alerts.general.threat_reremind.enabled`). When on, a GenAI
**Critical** alert that was delivered but never acknowledged is re-sent every
`interval_minutes` (5–60, default 10), at most `max_reminders` times (1–3,
default 2). Suspicious never re-reminds. Acknowledging, muting the camera (or
everything), or turning the feature off stops the chain immediately; quiet
hours, notification switches and the hourly cap apply to repeats, and a
blocked repeat stops the chain instead of retrying. Hard ceilings: 8
concurrent chains and 6 re-reminders per hour across the whole system.
Chains live in memory only, so a restart drops them. Every repeat and stop
is recorded in the delivery ledger (`kind=reremind`). Channels without
acknowledge buttons can acknowledge from the console history page
(Critical entries → “Acknowledge”).
