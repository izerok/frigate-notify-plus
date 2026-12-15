# Action buttons: ack / snooze / mute

One action model across Telegram, ntfy and Gotify; Bark updates in place and syncs acks made elsewhere.

- **Telegram**: inline buttons, keyboard flips to a state view you can undo from. Dedicated bot advised; off by default.
- **ntfy / Gotify**: taps call the console from the phone — same LAN, VPN, or public HTTPS reverse proxy required; off-network taps do nothing.
- **Gotify**: buttons only in web UI ≥ 3.2.0, not the Android app.
- **Bark**: in-place updates by default (stable id; Bark app ≥ 1.5.2, bark-server ≥ 2.2.5); GenAI no longer stacks a second push.

The same buttons mark alerts useful/false-alarm for [feedback & noise](digest-feedback.md); marking is independent of ack.
