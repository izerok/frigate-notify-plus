# Delivery ledger

The ledger answers "why didn't it notify me": every alert's outcome — sent, partial, failed, held back, waiting for GenAI — records its reason and decision steps; partial channel failures show per channel. Every held-back or failed row carries a fix button to the exact setting (cooldown/hourly-cap field, lift the mute, quiet hours, that channel's card, switches, filter rules), so "why" and "how to fix" are one tap apart. Monitor → Delivery ledger.

Held-back reasons include quiet hours, zone/label/score filters, cooldown, mute, switch off and no channel available. Face/plate/object classification writes back onto the entry.

Filter by camera, result, reason, channel and time (date shortcuts today/7d/all, 20 per page); summary chips and Overview stat cards deep-link in; export the filtered set. API: `GET /api/v1/history`, `/history/export`, `/ledger/summary` (see [API](api.md)). Only retained entries are visible; retention is configured in Notification policy.
