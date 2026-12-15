# Digest 2.0 & feedback

## Digest 2.0

Scheduled GenAI digests merge the delivery-ledger narrative (sent, suppressed and why, acks, channel failures). Fallback chain chat → summarize → stats → event list, source labelled at every level; preview runs the real generation chain (cached 30s) before anything sends. Schedules live in Notification policy. API: `POST /api/v1/digest/preview`.

## Feedback & noise

Mark alerts useful/false-alarm (buttons or console); Monitor → Feedback & noise shows a noise report with marking coverage by camera × label, camera × zone and hour.

Rule proposals are deterministic with evidence counts and are **never applied silently**: you approve each one (recompute-validate, validate patched config, automatic backup, reload, verify, wholesale rollback on failure). Dismissals last 30 days and can be undone. With low marking coverage, mark for a few days before trusting proposals.
