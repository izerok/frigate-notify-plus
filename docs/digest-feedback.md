# Scheduled summaries & feedback

## Scheduled summaries

Scheduled summaries merge the delivery-ledger narrative (sent, held back and why, acks, channel failures); the statistics version is the no-AI fallback of the same feature. Entry points: the Scheduled summaries chip in the Notification policy directory, and Notification policy → GenAI. Fallback chain chat → summarize → stats → event list, source labelled at every level; preview runs the real generation chain (cached 30s) before anything sends. Schedules live in Notification policy. API: `POST /api/v1/digest/preview`.

## Feedback & noise

Mark alerts “this was useful / this was a false alarm” (buttons or console); Monitor → Feedback & noise shows a noise report with marking coverage by camera × label, camera × zone and hour.

Rule proposals are deterministic with evidence counts and are **never applied silently**: you approve each one (recompute-validate, validate patched config, automatic backup, reload, verify, wholesale rollback on failure). Dismissals last 30 days and can be undone. With low marking coverage, mark for a few days before trusting proposals.
