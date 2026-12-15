# API

Frigate-Notify-Plus has a REST API available for managing configuration, notifications, and retrieving app status.

## Setup

The API is disabled by default. To enable, set `enabled: true` under **app > api** in the app configuration:

```yaml title="Config File Snippet"
app:
  api:
    enabled: true
    port: 8000
```

For more details, see the [config](./config/file.md#app) docs.

## Usage

Once the API is enabled, interactive documentation can be found at `:8000/docs`.

API endpoints will be under the following prefix: `:8000/api/v1`.

OpenAPI spec available at `:8000/openapi.json` or `:8000/openapi.yaml`.

## Supported Operations

### Config

 - (GET / PUT) `/api/v1/config`
     - Retrieve or set application configuration

### Control

 - (GET / POST) `/api/v1/notif_state`
     - Retrieve or set global notification state
     - Can be used to dynamically silence all notifications from Frigate-Notify-Plus

 - (POST) `/api/v1/notif_test`
     - Trigger test notification via all configured notification providers
     - Can be used to test alert filters, templates, or alert provider configuration
     - Note: This works by manually querying Frigate for the last received event & sending a notification based on that event
         - Notifications sent via this method will bypass global filters, but are **still processed** by alert-level filters

 - (POST) `/api/v1/reload`
     - Trigger reload of configuration & restart of application

### Status

 - (GET) `/api/v1/status`
     - Retrieve application status
     - Includes:
         - App health status & reachability of Frigate API and MQTT broker (if used)
         - Stats on last Frigate event & last notification sent
         - Stats on alerts sent/failed & errors for each notification provider

 - (GET) `/api/v1/version`
     - Retrieve application version

 - (GET) `/api/v1/healthz`
     - Retrieve application health status
     - Returns `ok` if app is healthy

 - (GET) `/api/v1/readyz`
     - Retrieve application ready status
     - Returns `ok` if app is ready

 - (GET) `/api/v1/version/check`
     - Current vs latest released version (server-cached, checked at most every 6 hours; `enabled: false` when `alerts.general.update_check_enabled` is off). `?force=1` checks now (rate-limited to once per 30s); the response carries `checked_at` and `check_error` so a failed check is distinguishable from up-to-date
 - (GET) `/api/v1/diagnostics`
     - Logs & diagnostics for bug reports: version, health, data/log paths and the last 100 log lines with secrets and credential-bearing URLs masked
 - (GET) `/api/v1/diagnostics/download`
     - The diagnostic bundle as a text file: version/health/paths, the redacted config and the redacted log tail. Behind the console password when one is set, like every `/api/v1/` route

### Delivery ledger & actions (v0.3.0)

 - (GET) `/api/v1/history`
     - Delivery-ledger entries: sent / partial / failed / held back (`suppressed` in the API), with `reason_code`, decision steps, per-channel deliveries and routing explanation; filter by `camera`, `result`, `decision`, `reason`, `kind`, `channel`, `q`, `from`, `to`, paginate with `limit`/`offset`
 - (GET) `/api/v1/history/export?format=json|csv`
     - Export the filtered ledger entries
 - (GET) `/api/v1/ledger/summary?window=24h`
     - Decision/reason counts for a window
 - (POST) `/api/v1/actions/callback`
     - Notification-button callback (ntfy/Gotify). No console password: the HMAC-signed, 72-hour action token in the `X-FN-Action-Token` header is the credential; rate-limited, CORS preflight supported
 - (GET) `/api/v1/actions/status`
     - Callback-address configuration and per-channel button availability/limitations

### Scheduled GenAI summaries (v0.4.0, formerly "GenAI digest 2.0")

 - (POST) `/api/v1/digest/preview`
     - Preview one scheduled GenAI summary without sending: `{index}` runs the real generation chain (ledger facts merged per `include_ledger`, fallback `chat|summarize|stats|list` labelled as `digest_source`) and returns `{text, source, window, facts, cached}`; it really calls Frigate's GenAI and caches repeats for 30 seconds. 422 when the index has no schedule or GenAI is off

### Feedback & noise (v0.4.0)

 - (POST) `/api/v1/feedback`
     - Mark one review from the console: `{review_id, verdict}` with verdict `useful`, `false_alarm`, or empty to revoke; independent of ack
 - (GET) `/api/v1/feedback/noise?window=14d`
     - Noise report over a trailing window (`Nd` or a Go duration, 1-90 days; default `alerts.feedback.window_days`): sent/marked/useful/false-alarm with marking coverage, by camera x label, camera x zone and hour of day
 - (GET) `/api/v1/feedback/proposals`
     - Deterministic rule proposals recomputed from current data, each with evidence counts and either an expressible config patch or a report-only rationale. Suggestions only — nothing applies without approval
 - (POST) `/api/v1/feedback/proposals/{id}/approve`
     - Human-approved application: recompute-validate the proposal still holds (409 when stale), validate the patched config, take a state backup, reload, verify, roll back wholesale on failure. Report-only proposals are refused (422)
 - (POST) `/api/v1/feedback/proposals/{id}/dismiss`
     - Dismiss one proposal for 30 days
 - (POST) `/api/v1/feedback/proposals/{id}/undismiss` (v0.6.0)
     - Undo a dismissal (the toast Undo action)

### Ask the notifications (v0.4.0)

 - (POST) `/api/v1/ask`
     - Structured ledger query with an optional GenAI answer: `{question?, filters{camera,result,channel,q,reason,kind,decision,from,to}, use_genai, lang}` returns `{facts, entries, entry_count, entries_truncated, answer?, source: structured|genai, genai_error?, genai_available, window}`. Facts and evidence entries (newest 200) are deterministic and always returned; the GenAI answer is manually triggered only, grounded in the matched entries (at most 200 lines, truncation stated), and any GenAI failure degrades to the structured result with a `genai_error` code (`disabled`, `genai_disabled`, `rate_limited`, `chat_failed: …`). GenAI mode is rate-limited to 10 asks/minute per IP. Only retained ledger entries are visible

### Signals & Frigate profiles (v0.4.0)

 - (GET) `/api/v1/frigate/profiles`
     - `{enabled, active, known, available[], source: api|manual|unsupported|disabled, frigate_minor_version, classification_states[]}`: active profile from the retained MQTT `profile/state` topic, available list from Frigate `GET /api/profiles` (manual-entry degradation when it fails), `unsupported` on Frigate < 0.18, plus tracked state-classification values (absent = unknown, the topic is not retained)
 - (POST) `/api/v1/frigate/profile`
     - Switch profile: `{name}` publishes to the MQTT `profile/set` topic (`none` deactivates); 422 invalid name, 409 disabled or Frigate < 0.18, 503 MQTT disabled/disconnected. Switching clears Frigate runtime toggle overrides
 - Scene create/update accept `frigate_profile` (empty = untouched on activation, `none` = deactivate; absent on update preserves the binding)

### Backups (v0.3.0)

 - (POST) `/api/v1/backups/{name}/rehearse` and (POST) `/api/v1/backups/rehearse`
     - Dry-run a restore (stored backup, or an uploaded archive that is never written to disk): integrity, offline config validation, diff and blockers; changes nothing
 - (GET) `/api/v1/backups/download?name=...&redacted=1`
     - Redacted export with secrets stripped, for sharing; cannot be restored

### Metrics

 - (GET) `/metrics`
     - Prometheus text exposition; 404 unless `alerts.general.metrics_enabled` is on, and behind the console password when one is set
