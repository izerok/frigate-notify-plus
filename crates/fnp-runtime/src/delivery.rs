//! Delivery infrastructure (M3-B): redelivery queue worker,
//! standby reroute execution, MQTT backfill, disconnect alerts +
//! silence sentinel, external heartbeat. Decisions are fnp-core
//! (`delivery` module), persistence is fnp-store; this module is
//! orchestration + the small HTTP surface those features need
//! (Frigate review/stats fetch, monitor ping) that fnp-frigate
//! does not expose yet.
//!
//! Go parity notes (v0.19–v0.26): every feature is default-off
//! exactly where Go defaults it off (`delivery_retry`,
//! `mqtt_backfill`, `disconnect_alerts`, `monitor`); enabling any
//! of them in the console takes effect without a restart because
//! config is re-read on every tick/pass.

use crate::engine::{DispatchOutcome, Engine, local_now, lock, now_unix, switch_state};
use fnp_channels::{DeliveryStatus, Message as ChannelMessage, Profile};
use fnp_core::delivery as core_delivery;
use fnp_core::failure::{Failure, classify_http_status};
use fnp_core::judge::{self, ReviewEvent};
use fnp_store::delivery::{BackfillStatus, EnqueueOutcome, QueueActionError, QueuedDelivery};
use fnp_store::ledger::LedgerEntry;
use serde_json::{Value as JsonValue, json};
use std::sync::Arc;
use std::time::Duration;

/// How one dispatch participates in fallback + the redelivery
/// queue (Go `queueContext`).
pub(crate) struct QueueCtx {
    pub kind: &'static str,
    /// Dispatch kind may queue at all (ordinary alerts and
    /// disconnect/recovery system alerts only; test/GenAI/
    /// escalation/summary/digest/reremind/trigger never queue).
    pub eligible: bool,
    pub allow_fallback: bool,
    pub parent_id: String,
    pub label: String,
    pub backfill: bool,
    pub system_title: String,
    pub system_body: String,
}

impl QueueCtx {
    pub fn alert(parent_id: &str, backfill: bool) -> Self {
        Self {
            kind: core_delivery::QUEUE_KIND_ALERT,
            eligible: true,
            allow_fallback: true,
            parent_id: parent_id.to_string(),
            label: String::new(),
            backfill,
            system_title: String::new(),
            system_body: String::new(),
        }
    }
    pub fn none() -> Self {
        Self {
            kind: core_delivery::QUEUE_KIND_ALERT,
            eligible: false,
            allow_fallback: false,
            parent_id: String::new(),
            label: String::new(),
            backfill: false,
            system_title: String::new(),
            system_body: String::new(),
        }
    }
}

/// API-facing queue action errors (integration route maps these to
/// HTTP status: NotFound 404, InFlight/RetryOff 409, Go parity).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueApiError {
    NotFound,
    InFlight,
    RetryOff,
}

impl std::fmt::Display for QueueApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => write!(f, "no such pending redelivery"),
            Self::InFlight => write!(f, "redelivery already in flight"),
            Self::RetryOff => write!(f, "delivery retry is off"),
        }
    }
}
impl std::error::Error for QueueApiError {}

impl From<QueueActionError> for QueueApiError {
    fn from(e: QueueActionError) -> Self {
        match e {
            QueueActionError::NotFound => Self::NotFound,
            QueueActionError::InFlight => Self::InFlight,
        }
    }
}

/// External heartbeat runtime status (URL never stored here).
#[derive(Default)]
pub(crate) struct MonitorRuntime {
    pub scheduler: core_delivery::MonitorScheduler,
    pub last_attempt: i64,
    pub last_ok: i64,
    pub consecutive_failures: u32,
    pub last_error_category: String,
}

/// Backfill single-flight + outage stamp.
#[derive(Default)]
pub(crate) struct BackfillRuntime {
    pub running: bool,
    pub down_since: i64,
}

fn jitter_factor() -> f64 {
    // ±20% spread from the wall clock's sub-second part; no rand
    // dependency for one jitter draw.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    (nanos % 4001) as f64 / 10000.0 - 0.2
}

impl Engine {
    // ---------------------------------------------------------
    // Config snapshots (typed view; fnp-config models these keys
    // since M3 integration, validate enforces the Go ranges)
    // ---------------------------------------------------------

    pub(crate) fn delivery_retry_config(&self) -> core_delivery::DeliveryRetryConfig {
        let general = self.typed().general;
        core_delivery::DeliveryRetryConfig::clamped(
            general.delivery_retry_enabled,
            general.delivery_retry_max_age_hours,
            general.delivery_retry_max_entries,
        )
    }

    pub(crate) fn backfill_enabled(&self) -> bool {
        self.typed().general.mqtt_backfill_enabled
    }

    /// `(enabled, effective, effective_reason)` — effective mirrors
    /// the run condition (toggle on + Frigate MQTT enabled +
    /// reviews mode) so the console never claims a toggle that
    /// cannot run.
    fn backfill_effective(&self) -> (bool, bool, &'static str) {
        let enabled = self.backfill_enabled();
        if !enabled {
            return (false, false, "");
        }
        let typed = self.typed();
        if !typed.mode.eq_ignore_ascii_case("reviews") {
            return (true, false, "mode_not_reviews");
        }
        if !typed.frigate.mqtt_enabled {
            return (true, false, "mqtt_disabled");
        }
        (true, true, "")
    }

    pub(crate) fn disconnect_config(&self) -> core_delivery::DisconnectConfig {
        let alerts = self.typed().general.disconnect_alerts;
        core_delivery::DisconnectConfig {
            enabled: alerts.enabled,
            threshold_minutes: alerts.threshold_minutes,
            reminder_minutes: alerts.reminder_minutes,
            frigate: alerts.frigate,
            mqtt: alerts.mqtt,
            cameras: alerts.cameras,
            targets: alerts
                .targets
                .iter()
                .map(|t| (t.provider.clone(), t.index))
                .collect(),
        }
        .clamped()
    }

    pub(crate) fn monitor_config(&self) -> core_delivery::MonitorConfig {
        let typed = self.typed();
        core_delivery::MonitorConfig {
            enabled: typed.monitor_enabled,
            url: typed.monitor_url.clone(),
            interval_secs: typed.monitor_interval,
            ignoressl: typed.monitor_ignoressl,
        }
    }

    // ---------------------------------------------------------
    // Fallback reroute + enqueue (Go deliverAndQueue)
    // ---------------------------------------------------------

    /// Deliver to the routed targets, reroute through standbys
    /// when allowed and nothing delivered, then queue transient
    /// failures for redelivery. A primary whose standby reroute
    /// delivered is not queued — the user already got the alert.
    pub(crate) async fn deliver_and_queue(
        &self,
        message: &ChannelMessage,
        event: &ReviewEvent,
        targets: Option<&[String]>,
        ctx: &QueueCtx,
    ) -> DispatchOutcome {
        // System alerts (disconnect/recovery, incl. their queued
        // redeliveries) use the dedicated face that only honours
        // the global switch + enabled + target selection.
        let mut outcome = if ctx.kind == core_delivery::QUEUE_KIND_SYSTEM {
            self.dispatch_system_targets(message, event, targets).await
        } else {
            self.dispatch_targets(message, event, targets).await
        };
        if ctx.allow_fallback {
            outcome = self.apply_fallback_planned(message, event, outcome).await;
        }
        if ctx.eligible {
            self.enqueue_failures(message, event, ctx, &mut outcome);
        }
        outcome
    }

    /// Standby reroute execution over the fnp-core plan: only when
    /// every eligible target failed (any-sent short-circuits), one
    /// hop, no duplicate standby sends, disabled standby-only
    /// profiles may receive but a channel switch still blocks.
    /// Every action lands in the ledger deliveries with
    /// `fallback`/`fallback_from`/`fallback_reason`.
    async fn apply_fallback_planned(
        &self,
        message: &ChannelMessage,
        event: &ReviewEvent,
        mut outcome: DispatchOutcome,
    ) -> DispatchOutcome {
        if outcome.any_sent || !outcome.any_failed {
            return outcome;
        }
        let cfgs = self.profile_cfgs();
        let profiles = self.profiles();
        let gates = lock(&self.switches).gates();
        let attempted: Vec<String> = outcome
            .deliveries
            .iter()
            .filter_map(|d| {
                Some(format!(
                    "{}#{}",
                    d.get("provider")?.as_str()?,
                    d.get("index")?.as_u64()?
                ))
            })
            .collect();
        let failed: Vec<(String, Option<String>)> = outcome
            .deliveries
            .iter()
            .filter(|d| d.get("status").and_then(|v| v.as_str()) == Some("failed"))
            .map(|d| {
                let key = format!(
                    "{}#{}",
                    d.get("provider").and_then(|v| v.as_str()).unwrap_or(""),
                    d.get("index").and_then(|v| v.as_u64()).unwrap_or(0)
                );
                let standby = cfgs
                    .iter()
                    .find(|c| c.key() == key)
                    .and_then(|c| c.fallback.as_ref())
                    .map(|(provider, index)| format!("{provider}#{index}"));
                (key, standby)
            })
            .collect();
        let primary_error = |outcome: &DispatchOutcome, from: &str| -> String {
            outcome
                .deliveries
                .iter()
                .find(|d| {
                    format!(
                        "{}#{}",
                        d.get("provider").and_then(|v| v.as_str()).unwrap_or(""),
                        d.get("index").and_then(|v| v.as_u64()).unwrap_or(0)
                    ) == from
                })
                .and_then(|d| d.get("failure"))
                .and_then(|f| f.get("code"))
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string()
        };
        let actions = core_delivery::plan_fallback(
            &failed,
            &attempted,
            |key| profiles.iter().any(|p| p.key() == key),
            |key| {
                profiles
                    .iter()
                    .find(|p| p.key() == key)
                    .is_some_and(|p| fnp_core::channel_enabled(&gates, &p.provider, p.index))
            },
        );
        let opts = self.send_options();
        for action in actions {
            use core_delivery::FallbackAction as A;
            let (standby, from) = match &action {
                A::Reroute { standby, from }
                | A::Duplicate { standby, from }
                | A::Missing { standby, from }
                | A::SwitchOff { standby, from } => (standby.clone(), from.clone()),
            };
            let reason = core_delivery::truncate_reason(&primary_error(&outcome, &from));
            let (provider, index) = standby
                .rsplit_once('#')
                .map(|(p, i)| (p.to_string(), i.parse::<usize>().unwrap_or(0)))
                .unwrap_or((standby.clone(), 0));
            let mut row = match action {
                A::Reroute { .. } => {
                    let Some(profile) = profiles.iter().find(|p| p.key() == standby) else {
                        continue;
                    };
                    tracing::info!(
                        from = %from, to = %standby, reason_code = "fallback_reroute",
                        "primary channel failed and nothing delivered; rerouting to standby"
                    );
                    // Standby gets its own button state / Pushover
                    // priority resolution, like a primary send.
                    let mut standby_message = message.clone();
                    standby_message.button_state =
                        self.button_state(&message.camera, &message.review_id);
                    standby_message.pushover_priority = self.pushover_priority(profile, event);
                    let delivery = fnp_channels::send(profile, &standby_message, &opts).await;
                    self.note_channel_health(&delivery);
                    match delivery.status {
                        DeliveryStatus::Sent => {
                            outcome.any_sent = true;
                            outcome.any_eligible = true;
                        }
                        DeliveryStatus::Failed => {
                            outcome.any_failed = true;
                            outcome.any_eligible = true;
                        }
                        DeliveryStatus::UnsupportedM1 => outcome.any_eligible = true,
                        DeliveryStatus::Skipped => {}
                    }
                    if delivery.template_failed {
                        outcome.template_failed = true;
                    }
                    delivery.to_json()
                }
                A::Duplicate { .. } | A::Missing { .. } | A::SwitchOff { .. } => {
                    let code = match action {
                        A::Duplicate { .. } => "fallback_duplicate",
                        A::Missing { .. } => "fallback_missing",
                        _ => "channel_switch_off",
                    };
                    outcome.skipped.push((
                        code.into(),
                        format!("{code}: standby {standby} (from {from})"),
                    ));
                    json!({
                        "provider": provider,
                        "index": index,
                        "status": "skipped",
                        "detail": code,
                        "attempts": 0,
                        "latency_ms": 0,
                        "template_failed": false,
                    })
                }
            };
            if let Some(obj) = row.as_object_mut() {
                obj.insert("fallback".into(), json!(true));
                obj.insert("fallback_from".into(), json!(from));
                if !reason.is_empty() {
                    obj.insert("fallback_reason".into(), json!(reason));
                }
            }
            outcome.deliveries.push(row);
        }
        outcome
    }

    /// Effective Pushover priority for queue eligibility, same
    /// resolution the sender applies: a non-zero profile
    /// `priority` wins over the threat mapping (Go
    /// `pushoverPriority`), so an emergency send is never queued
    /// and a normal send is never mistaken for emergency.
    fn pushover_priority(&self, profile: &Profile, event: &ReviewEvent) -> Option<i64> {
        if profile.provider != "pushover" {
            return None;
        }
        let configured = profile.get_i64("priority", 0);
        if configured != 0 {
            return Some(configured);
        }
        let threat = fnp_core::advanced::threat_of(event);
        Some(
            self.typed()
                .advanced
                .threat_priority
                .priority_for("pushover", threat)
                .unwrap_or(0),
        )
    }

    /// Queue the transient failures of one dispatch (Go
    /// `deliverAndQueue` tail). Marks queued rows in the outcome
    /// deliveries (`queued`/`next_attempt_at`) for the ledger.
    fn enqueue_failures(
        &self,
        _message: &ChannelMessage,
        event: &ReviewEvent,
        ctx: &QueueCtx,
        outcome: &mut DispatchOutcome,
    ) {
        let cfg = self.delivery_retry_config();
        if !cfg.enabled {
            return;
        }
        // Which primaries were rescued by a standby?
        let rescued: Vec<String> = outcome
            .deliveries
            .iter()
            .filter(|d| {
                d.get("status").and_then(|v| v.as_str()) == Some("sent")
                    && d.get("fallback").and_then(|v| v.as_bool()) == Some(true)
            })
            .filter_map(|d| {
                d.get("fallback_from")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
            })
            .collect();
        let profiles = self.profiles();
        let now = now_unix();
        let mut evicted_all: Vec<QueuedDelivery> = Vec::new();
        let mut dropped: Vec<QueuedDelivery> = Vec::new();
        for row in outcome.deliveries.iter_mut() {
            if row.get("status").and_then(|v| v.as_str()) != Some("failed") {
                continue;
            }
            if row.get("fallback").and_then(|v| v.as_bool()) == Some(true) {
                continue; // standby failures are not queued (one hop)
            }
            let failure = row.get("failure").cloned().unwrap_or(JsonValue::Null);
            if failure.get("retryable").and_then(|v| v.as_bool()) != Some(true) {
                continue;
            }
            let provider = row
                .get("provider")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let index = row.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let key = format!("{provider}#{index}");
            if rescued.contains(&key) {
                continue;
            }
            let profile = profiles.iter().find(|p| p.key() == key);
            let priority = profile.and_then(|p| self.pushover_priority(p, event));
            if !core_delivery::queue_eligible_provider(&provider, priority) {
                continue;
            }
            let id = if !event.review_id.is_empty() {
                format!("{}|{}|{}", ctx.kind, key, event.review_id)
            } else {
                format!(
                    "{}|{}|{}|{}|{}",
                    ctx.kind, key, ctx.label, event.camera, event.start_time
                )
            };
            let retry_after = failure.get("retry_after_secs").and_then(|v| v.as_u64());
            let mut queued_event = event.clone();
            queued_event.thumb_path = String::new();
            let entry = QueuedDelivery {
                id,
                kind: ctx.kind.to_string(),
                event: queued_event,
                provider: provider.clone(),
                index,
                parent_id: ctx.parent_id.clone(),
                label: ctx.label.clone(),
                allow_fallback: ctx.allow_fallback,
                backfill: ctx.backfill,
                system_title: ctx.system_title.clone(),
                system_body: ctx.system_body.clone(),
                attempts: 0,
                enqueued_at: now,
                next_at: now + core_delivery::backoff_secs(1, retry_after, jitter_factor()),
                expires_at: now + cfg.max_age_secs(),
                last_category: failure
                    .get("class")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                last_http_status: failure
                    .get("http_status")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as u16),
            };
            match lock(&self.delivery_queue).enqueue(entry.clone(), cfg.max_entries) {
                EnqueueOutcome::Queued { next_at, evicted } => {
                    evicted_all.extend(evicted);
                    if let Some(obj) = row.as_object_mut() {
                        obj.insert("queued".into(), json!(true));
                        obj.insert("next_attempt_at".into(), json!(next_at));
                    }
                    tracing::info!(
                        provider = %provider, index, event_id = %event.review_id,
                        next_attempt = next_at,
                        "delivery failed transiently, queued for redelivery"
                    );
                }
                EnqueueOutcome::DroppedFull { evicted } => {
                    evicted_all.extend(evicted);
                    dropped.push(entry);
                    tracing::warn!(
                        provider = %provider, index, event_id = %event.review_id,
                        "redelivery queue full with all entries in flight, dropping incoming"
                    );
                }
            }
        }
        for entry in evicted_all.iter().chain(dropped.iter()) {
            self.record_redelivery_outcome(entry, "dropped", "queue_full", None);
        }
        self.delivery_wake.notify_waiters();
    }

    // ---------------------------------------------------------
    // Redelivery worker
    // ---------------------------------------------------------

    /// One worker pass: expire aged-out entries, claim due heads
    /// (per-profile FIFO, bounded concurrency) and spawn attempts.
    /// Does nothing while the toggle is off — entries loaded or
    /// queued earlier stay untouched until it is turned back on.
    pub(crate) fn process_delivery_queue(self: &Arc<Self>, now: i64) {
        if !self.delivery_retry_config().enabled {
            return;
        }
        let (expired, claimed) = {
            let mut queue = lock(&self.delivery_queue);
            let expired = queue.expire_due(now);
            let claimed = queue.claim_due(now, core_delivery::DELIVERY_QUEUE_CONCURRENCY);
            (expired, claimed)
        };
        for entry in &expired {
            self.record_redelivery_outcome(entry, "expired", "ttl_expired", None);
        }
        for entry in claimed {
            let engine = self.clone();
            tokio::spawn(async move {
                engine.attempt_redelivery(entry).await;
            });
        }
    }

    async fn attempt_redelivery(self: &Arc<Self>, entry: QueuedDelivery) {
        let now = now_unix();
        let attempts = entry.attempts + 1;
        // Pre-send drops (profile/gate) do not count as attempts.
        let drop_entry = |engine: &Self, reason: &str| {
            let stored = lock(&engine.delivery_queue).finish(
                &entry.id,
                entry.attempts,
                &entry.last_category,
                entry.last_http_status,
                None,
            );
            if let Some(stored) = stored {
                engine.record_redelivery_outcome(&stored, "dropped", reason, None);
            }
        };
        // Profile re-resolved from live config: deleted, disabled
        // or channel switch off drops the entry with a record.
        // System alerts ignore the channel switch (global switch
        // only, same as their first dispatch).
        let gates = lock(&self.switches).gates();
        let system = entry.kind == core_delivery::QUEUE_KIND_SYSTEM;
        let profile = self
            .profiles()
            .into_iter()
            .find(|p| p.provider == entry.provider && p.index == entry.index);
        let Some(profile) = profile.filter(|p| {
            p.enabled && (system || fnp_core::channel_enabled(&gates, &p.provider, p.index))
        }) else {
            tracing::info!(
                provider = %entry.provider, index = entry.index,
                "queued redelivery dropped - profile no longer resolves"
            );
            drop_entry(self, "channel_switch_off");
            return;
        };
        let (global, instant, camera_on) = switch_state(&gates, &entry.event.camera);
        let (muted_global, muted_camera) = {
            let mute = lock(&self.mute);
            (
                mute.global_active(now),
                mute.camera_active(&entry.event.camera, now),
            )
        };
        let gate_drop = core_delivery::redelivery_gate_drop(
            &entry.kind,
            &core_delivery::RedeliveryGates {
                global_enabled: global,
                camera_enabled: camera_on != Some(false),
                instant_enabled: instant,
                muted_global,
                muted_camera,
            },
        );
        if let Some(reason) = gate_drop {
            tracing::info!(
                provider = %entry.provider, reason_code = reason,
                "queued redelivery dropped - gate closed at redelivery"
            );
            drop_entry(self, reason);
            return;
        }
        // Rebuild the message from the stored event; snapshot is
        // re-fetched, text-only when Frigate no longer has it.
        let message = if entry.kind == core_delivery::QUEUE_KIND_SYSTEM {
            let typed = self.typed();
            ChannelMessage {
                title: entry.system_title.clone(),
                body: entry.system_body.clone(),
                camera: entry.event.camera.clone(),
                labels: entry.event.labels(),
                review_id: entry.event.review_id.clone(),
                general_title: typed.general.title.clone(),
                language: typed.general.language.clone(),
                ..ChannelMessage::default()
            }
        } else {
            let typed = self.typed();
            let (snapshot, snapshot_url, _note) = if typed.general.attach_snapshot {
                self.fetch_snapshot(&entry.event).await
            } else {
                (None, None, None)
            };
            self.build_alert_message_from(&entry.event, snapshot, snapshot_url, entry.backfill)
        };
        let targets = vec![profile.key()];
        let ctx = QueueCtx {
            kind: if entry.kind == core_delivery::QUEUE_KIND_SYSTEM {
                core_delivery::QUEUE_KIND_SYSTEM
            } else {
                core_delivery::QUEUE_KIND_ALERT
            },
            eligible: false, // rescheduling is handled below, not re-enqueue
            allow_fallback: entry.allow_fallback,
            parent_id: entry.parent_id.clone(),
            label: entry.label.clone(),
            backfill: entry.backfill,
            system_title: entry.system_title.clone(),
            system_body: entry.system_body.clone(),
        };
        let outcome = self
            .deliver_and_queue(&message, &entry.event, Some(&targets), &ctx)
            .await;
        let primary = outcome.deliveries.iter().find(|d| {
            d.get("provider").and_then(|v| v.as_str()) == Some(entry.provider.as_str())
                && d.get("index").and_then(|v| v.as_u64()) == Some(entry.index as u64)
                && d.get("fallback").and_then(|v| v.as_bool()) != Some(true)
        });
        let delivered = outcome.any_sent;
        let failure = primary
            .and_then(|d| d.get("failure"))
            .cloned()
            .unwrap_or(JsonValue::Null);
        let category = failure
            .get("class")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let http_status = failure
            .get("http_status")
            .and_then(|v| v.as_u64())
            .map(|v| v as u16);
        let retryable = failure.get("retryable").and_then(|v| v.as_bool()) == Some(true);
        let priority = self.pushover_priority(&profile, &entry.event);
        if delivered {
            let stored = lock(&self.delivery_queue).finish(
                &entry.id,
                attempts,
                &category,
                http_status,
                None,
            );
            if let Some(stored) = stored {
                self.record_redelivery_outcome(&stored, "sent", "", Some(outcome.deliveries));
            }
        } else if retryable
            && core_delivery::queue_eligible_provider(&entry.provider, priority)
            && now < entry.expires_at
        {
            let retry_after = failure.get("retry_after_secs").and_then(|v| v.as_u64());
            let next_at =
                now + core_delivery::backoff_secs(attempts + 1, retry_after, jitter_factor());
            lock(&self.delivery_queue).finish(
                &entry.id,
                attempts,
                &category,
                http_status,
                Some(next_at),
            );
            tracing::info!(
                provider = %entry.provider, attempts, next_attempt = next_at,
                "redelivery failed transiently, rescheduled"
            );
        } else {
            let stored = lock(&self.delivery_queue).finish(
                &entry.id,
                attempts,
                &category,
                http_status,
                None,
            );
            if let Some(stored) = stored {
                self.record_redelivery_outcome(
                    &stored,
                    "dropped",
                    "provider_failed",
                    Some(outcome.deliveries),
                );
            }
        }
        self.delivery_wake.notify_waiters();
    }

    /// Ledger row for a finished queue entry: kind `redelivery`,
    /// parent chain to the original dispatch, detail codes
    /// `delivery_redelivered` / `delivery_expired` /
    /// `delivery_dropped` (Go `recordRedeliveryOutcome`).
    /// Intermediate retry failures are not recorded.
    pub(crate) fn record_redelivery_outcome(
        &self,
        entry: &QueuedDelivery,
        outcome: &str,
        reason: &str,
        deliveries: Option<Vec<JsonValue>>,
    ) {
        let zh = self.typed().general.language.starts_with("zh");
        let (decision, detail, detail_code) = match outcome {
            "sent" => (
                "sent",
                if zh {
                    format!(
                        "{} · 补推成功（第 {} 次补推）",
                        entry.provider, entry.attempts
                    )
                } else {
                    format!(
                        "{} · redelivered (attempt {})",
                        entry.provider, entry.attempts
                    )
                },
                "delivery_redelivered",
            ),
            "expired" => (
                "failed",
                if zh {
                    format!("{} · 补推已过期未发送", entry.provider)
                } else {
                    format!("{} · redelivery expired unsent", entry.provider)
                },
                "delivery_expired",
            ),
            _ => (
                "failed",
                if zh {
                    format!("{} · 补推已放弃（{}）", entry.provider, reason)
                } else {
                    format!("{} · redelivery dropped ({})", entry.provider, reason)
                },
                "delivery_dropped",
            ),
        };
        let mut row = LedgerEntry {
            ts: now_unix(),
            kind: "redelivery".to_string(),
            decision: decision.to_string(),
            reason_code: if reason.is_empty() {
                None
            } else {
                Some(reason.to_string())
            },
            camera: if entry.event.camera.is_empty() {
                "全部相机".to_string()
            } else {
                entry.event.camera.clone()
            },
            label: entry.event.labels().first().cloned().unwrap_or_default(),
            labels: entry.event.labels(),
            review_id: entry.event.review_id.clone(),
            parent_id: Some(entry.parent_id.clone()).filter(|v| !v.is_empty()),
            title: if entry.label.is_empty() {
                format!("{} · {}", entry.event.camera, entry.provider)
            } else {
                entry.label.clone()
            },
            detail,
            source: "delivery_retry".to_string(),
            gates: json!([{
                "gate": "delivery_retry",
                "outcome": if outcome == "sent" { "pass" } else { "drop" },
                "detail": outcome,
            }]),
            deliveries: json!(deliveries.unwrap_or_else(|| {
                vec![json!({
                    "provider": entry.provider,
                    "index": entry.index,
                    "status": "failed",
                    "failure": {
                        "class": entry.last_category,
                        "http_status": entry.last_http_status,
                        "retryable": false,
                        "code": entry.last_category,
                        "message": "",
                    },
                    "attempts": entry.attempts,
                    "latency_ms": 0,
                    "template_failed": false,
                })]
            })),
            ..LedgerEntry::default()
        };
        row.extra.insert("detail_code".into(), json!(detail_code));
        row.extra.insert(
            "detail_args".into(),
            json!({
                "provider": entry.provider,
                "index": entry.index.to_string(),
                "attempts": entry.attempts.to_string(),
                "outcome": outcome,
                "category": entry.last_category,
                "reason_code": reason,
            }),
        );
        row.extra
            .insert("providers".into(), json!([entry.provider]));
        if entry.backfill {
            row.extra.insert("backfill".into(), json!(true));
        }
        self.record(row);
    }

    // ---------------------------------------------------------
    // Queue API surface (integration route wires HTTP onto these)
    // ---------------------------------------------------------

    pub fn delivery_queue_snapshot(&self) -> JsonValue {
        let enabled = self.delivery_retry_config().enabled;
        json!({
            "delivery_queue": lock(&self.delivery_queue).snapshot_json(enabled),
            "mqtt_backfill": self.backfill_status_json(),
        })
    }

    /// Move one pending entry to due-now and wake the worker.
    /// Refused while the toggle is off (queue paused) and while an
    /// attempt is in flight. FIFO still applies at claim time.
    pub fn delivery_queue_retry(&self, id: &str) -> Result<JsonValue, QueueApiError> {
        if !self.delivery_retry_config().enabled {
            return Err(QueueApiError::RetryOff);
        }
        lock(&self.delivery_queue).retry_now(id, now_unix())?;
        self.delivery_wake.notify_waiters();
        Ok(json!({
            "delivery_queue": lock(&self.delivery_queue)
                .snapshot_json(true),
        }))
    }

    /// Drop one pending entry at the user's request; the drop is
    /// ledger-recorded (`manual_cancelled`). Allowed while the
    /// toggle is off.
    pub fn delivery_queue_cancel(&self, id: &str) -> Result<JsonValue, QueueApiError> {
        let entry = lock(&self.delivery_queue).cancel(id)?;
        self.record_redelivery_outcome(&entry, "dropped", "manual_cancelled", None);
        Ok(json!({
            "delivery_queue": lock(&self.delivery_queue)
                .snapshot_json(self.delivery_retry_config().enabled),
        }))
    }
}

// ---------------------------------------------------------------------
// HTTP helper (Frigate fetch + monitor ping)
// ---------------------------------------------------------------------

fn classify_reqwest(e: &reqwest::Error) -> Failure {
    if e.is_timeout() {
        return Failure::timeout("request timed out");
    }
    let text = e.to_string().to_lowercase();
    if text.contains("certificate") || text.contains("tls") && text.contains("invalid") {
        // SPEC §4.3 pitfall 5: rustls certificate errors are
        // config, not network (the library misclassifies them).
        return Failure::config("TLS certificate verification failed");
    }
    if e.is_connect() {
        return Failure::network("connection failed");
    }
    Failure::network("request failed")
}

pub(crate) fn build_http_client(
    timeout: Duration,
    ignoressl: bool,
    proxy: Option<&str>,
    cookie_store: bool,
) -> Result<reqwest::Client, Failure> {
    // reqwest is rustls-no-provider: install ring once (same as
    // serve() and the channel/frigate client builders).
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut builder = reqwest::Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(5))
        .danger_accept_invalid_certs(ignoressl)
        .cookie_store(cookie_store)
        // Never inherit env proxies (SPEC §4.3 pitfall 3).
        .no_proxy();
    if let Some(proxy) = proxy.filter(|p| !p.trim().is_empty()) {
        let proxy = reqwest::Proxy::all(proxy.trim())
            .map_err(|_| Failure::config("invalid proxy URL in config"))?;
        builder = builder.proxy(proxy);
    }
    builder
        .build()
        .map_err(|_| Failure::config("cannot build HTTP client"))
}

async fn read_capped(resp: reqwest::Response, cap: usize) -> Result<Vec<u8>, Failure> {
    if let Some(len) = resp.content_length() {
        if len > cap as u64 {
            return Err(Failure::config(format!(
                "response too large ({len} bytes, cap {cap})"
            )));
        }
    }
    let mut resp = resp;
    let mut buf: Vec<u8> = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| classify_reqwest(&e))? {
        if buf.len() + chunk.len() > cap {
            return Err(Failure::config(format!("response exceeded {cap} byte cap")));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

/// Whether `host` matches a no_proxy entry (exact, suffix, `*`,
/// or CIDR for IPv4). Mirrors the channel proxy semantics closely
/// enough for the monitor ping; Frigate traffic is never proxied.
pub(crate) fn no_proxy_match(host: &str, entries: &[String]) -> bool {
    let host = host.to_lowercase();
    for entry in entries {
        let entry = entry.trim().to_lowercase();
        if entry.is_empty() {
            continue;
        }
        if entry == "*" || host == entry || host.ends_with(&format!(".{entry}")) {
            return true;
        }
        if let Some((net, bits)) = entry.split_once('/') {
            if let (Ok(host_ip), Ok(net_ip), Ok(bits)) = (
                host.parse::<std::net::Ipv4Addr>(),
                net.parse::<std::net::Ipv4Addr>(),
                bits.parse::<u32>(),
            ) {
                if bits <= 32 {
                    let mask = if bits == 0 {
                        0
                    } else {
                        u32::MAX << (32 - bits)
                    };
                    if u32::from(host_ip) & mask == u32::from(net_ip) & mask {
                        return true;
                    }
                }
            }
        }
    }
    false
}

impl Engine {
    /// GET a Frigate API path (never proxied, custom headers,
    /// one login-and-retry on 401 when credentials exist — same
    /// contract as fnp-frigate's client, which does not expose a
    /// generic JSON GET for review/stats yet).
    async fn frigate_get_json(&self, path: &str) -> Result<JsonValue, Failure> {
        let cfg = self.frigate_config();
        if cfg.server.trim().is_empty() {
            return Err(Failure::config("no Frigate server configured"));
        }
        let client = build_http_client(cfg.timeout, cfg.ignoressl, None, true)?;
        let url = format!(
            "{}/{}",
            cfg.server.trim_end_matches('/'),
            path.trim_start_matches('/')
        );
        let send = |client: &reqwest::Client| {
            let mut req = client.get(&url);
            for (name, value) in &cfg.headers {
                req = req.header(name.as_str(), value.as_str());
            }
            req.send()
        };
        let mut resp = send(&client).await.map_err(|e| classify_reqwest(&e))?;
        if resp.status().as_u16() == 401 && !cfg.username.is_empty() {
            let login_url = format!("{}/api/login", cfg.server.trim_end_matches('/'));
            let login = client
                .post(&login_url)
                .json(&json!({ "user": cfg.username, "password": cfg.password }))
                .send()
                .await
                .map_err(|e| classify_reqwest(&e))?;
            if !login.status().is_success() {
                return Err(classify_http_status(login.status().as_u16(), None));
            }
            resp = send(&client).await.map_err(|e| classify_reqwest(&e))?;
        }
        if !resp.status().is_success() {
            return Err(classify_http_status(resp.status().as_u16(), None));
        }
        let bytes = read_capped(resp, 5 * 1024 * 1024).await?;
        serde_json::from_slice::<JsonValue>(&bytes)
            .map_err(|_| Failure::config("Frigate response was not valid JSON"))
    }

    /// Frigate reachability probe for the disconnect monitor:
    /// `/api/version` decides API health; `/api/stats` camera_fps
    /// decides camera observations (stats failure alone does not
    /// mark the API down, it just yields no camera observations).
    async fn probe_frigate(&self) -> (bool, Vec<(String, f64)>) {
        if self.typed().frigate.server.trim().is_empty() {
            return (false, Vec::new());
        }
        let version = self.frigate_get_text("/api/version").await;
        let Ok(version) = version else {
            return (false, Vec::new());
        };
        let plausible = version.len() <= 64
            && !version.contains('<')
            && version.chars().next().is_some_and(|c| c.is_ascii_digit())
            && version.contains('.');
        if !plausible {
            return (false, Vec::new());
        }
        let mut cameras = Vec::new();
        if let Ok(stats) = self.frigate_get_json("/api/stats").await {
            if let Some(map) = stats.get("cameras").and_then(|v| v.as_object()) {
                for (name, cam) in map {
                    let fps = cam
                        .get("camera_fps")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0);
                    cameras.push((name.clone(), fps));
                }
            }
        }
        cameras.sort_by(|a, b| a.0.cmp(&b.0));
        (true, cameras)
    }

    async fn frigate_get_text(&self, path: &str) -> Result<String, Failure> {
        // /api/version answers a bare version string, not JSON.
        let cfg = self.frigate_config();
        if cfg.server.trim().is_empty() {
            return Err(Failure::config("no Frigate server configured"));
        }
        let client = build_http_client(cfg.timeout, cfg.ignoressl, None, true)?;
        let url = format!(
            "{}/{}",
            cfg.server.trim_end_matches('/'),
            path.trim_start_matches('/')
        );
        let send = |client: &reqwest::Client| {
            let mut req = client.get(&url);
            for (name, value) in &cfg.headers {
                req = req.header(name.as_str(), value.as_str());
            }
            req.send()
        };
        let mut resp = send(&client).await.map_err(|e| classify_reqwest(&e))?;
        if resp.status().as_u16() == 401 && !cfg.username.is_empty() {
            // Auth-protected Frigate must not read as "down".
            let login_url = format!("{}/api/login", cfg.server.trim_end_matches('/'));
            let login = client
                .post(&login_url)
                .json(&json!({ "user": cfg.username, "password": cfg.password }))
                .send()
                .await
                .map_err(|e| classify_reqwest(&e))?;
            if !login.status().is_success() {
                return Err(classify_http_status(login.status().as_u16(), None));
            }
            resp = send(&client).await.map_err(|e| classify_reqwest(&e))?;
        }
        if !resp.status().is_success() {
            return Err(classify_http_status(resp.status().as_u16(), None));
        }
        let bytes = read_capped(resp, 64 * 1024).await?;
        Ok(String::from_utf8_lossy(&bytes)
            .trim()
            .trim_matches('"')
            .trim()
            .to_string())
    }

    // ---------------------------------------------------------
    // Unified summary silence gate + hourly cap (summary class)
    // ---------------------------------------------------------

    /// Reason a summary-class notification must not ring now
    /// (global switch / all-camera mute / global quiet / every
    /// named camera muted), or None when it may ring.
    pub(crate) fn summary_silence_reason(
        &self,
        cameras: &[String],
        now: i64,
    ) -> Option<&'static str> {
        let typed = self.typed();
        let gates = lock(&self.switches).gates();
        let (global, _, _) = switch_state(&gates, "");
        let mute = lock(&self.mute);
        let cameras_muted_all = if cameras.is_empty() {
            None
        } else {
            Some(cameras.iter().all(|c| mute.camera_active(c, now)))
        };
        core_delivery::summary_silence_drop(&core_delivery::SummarySilence {
            global_enabled: global,
            muted_global: mute.global_active(now),
            quiet_global: fnp_core::advanced::QuietWindow::new(
                judge::parse_hhmm(&typed.quiet_start),
                judge::parse_hhmm(&typed.quiet_end),
            )
            .in_quiet(local_now(now).minute_of_day),
            cameras_muted_all,
        })
    }

    /// Rolling-hour cap consume for summary-class sends that sit
    /// outside the judgement funnel (backfill overflow). Shares
    /// the funnel's `dispatched` stamps so the cap is one budget.
    pub(crate) fn hourly_cap_allow(&self, now: i64) -> bool {
        let cap = self.typed().general.max_notifications_per_hour;
        if cap <= 0 {
            return true;
        }
        let mut store = lock(&self.judge_state);
        store.state.dispatched.retain(|ts| now - ts < 3600);
        if store.state.dispatched.len() >= cap as usize {
            return false;
        }
        store.state.dispatched.push(now);
        if let Err(e) = store.save() {
            tracing::error!(error = %e, "judge state save failed");
        }
        true
    }
}

impl Engine {
    // ---------------------------------------------------------
    // MQTT backfill (opt-in, default off)
    // ---------------------------------------------------------

    pub(crate) fn note_mqtt_down(&self) {
        let mut runtime = lock(&self.backfill_runtime);
        if runtime.down_since == 0 {
            runtime.down_since = now_unix();
        }
    }

    /// Advance the backfill watermark for every live review;
    /// persists while backfill is enabled so a crash during the
    /// outage does not lose the position.
    pub(crate) fn note_review_seen(&self, start_time: f64) {
        if start_time <= 0.0 {
            return;
        }
        let persist = self.backfill_enabled();
        lock(&self.backfill).note_review_seen(start_time, persist);
    }

    pub fn backfill_status_json(&self) -> JsonValue {
        let (enabled, effective, reason) = self.backfill_effective();
        let store = lock(&self.backfill);
        let last = store.last_result.clone().unwrap_or_default();
        json!({
            "enabled": enabled,
            "effective": effective,
            "effective_reason": reason,
            "last_check_at": last.last_check_at,
            "down_minutes": last.down_minutes,
            "recovered": last.recovered,
            "skipped": last.skipped,
            "expired": last.expired,
            "overflow": last.overflow,
            "fetch_truncated": last.fetch_truncated,
            "fetch_limit": last.fetch_limit,
            "last_error": last.last_error,
            "last_error_at": last.last_error_at,
            "watermark": store.watermark,
            "state_error": store.last_error,
        })
    }

    fn record_backfill_failure(&self, category: &str, now: i64, down_minutes: i64) {
        let mut store = lock(&self.backfill);
        let mut last = store.last_result.clone().unwrap_or_default();
        last.last_error = category.to_string();
        last.last_error_at = now;
        if last.last_check_at == 0 {
            last.down_minutes = down_minutes;
        }
        store.last_result = Some(last);
        store.save();
    }

    /// One backfill pass after an MQTT (re)connect — the first
    /// connect covers process startup. Safe to call on every
    /// connect: disabled, wrong mode or an already-running pass
    /// all return immediately. The gap since the last review seen
    /// is fetched once from the Frigate API and replayed through
    /// the normal review path, so current switches, mutes,
    /// filters, cooldown and merge re-check exactly as live.
    pub(crate) async fn maybe_backfill(self: &Arc<Self>) {
        let (_enabled, effective, _reason) = self.backfill_effective();
        if !effective {
            return;
        }
        {
            let mut runtime = lock(&self.backfill_runtime);
            if runtime.running {
                return;
            }
            runtime.running = true;
        }
        struct Running<'a>(&'a Engine);
        impl Drop for Running<'_> {
            fn drop(&mut self) {
                lock(&self.0.backfill_runtime).running = false;
            }
        }
        let _running = Running(self);
        let now = now_unix();
        let down_since = {
            let mut runtime = lock(&self.backfill_runtime);
            let down = runtime.down_since;
            runtime.down_since = 0;
            down
        };
        let watermark = lock(&self.backfill).watermark;
        let after = core_delivery::backfill_fetch_after(watermark, now);
        let down_minutes = if down_since != 0 {
            ((now - down_since) / 60).max(0)
        } else if watermark > 0.0 {
            ((now - watermark as i64) / 60).max(0)
        } else {
            0
        };
        let path = format!(
            "/api/review?include_thumbnails=0&limit={}&after={after:.6}",
            core_delivery::BACKFILL_FETCH_CAP
        );
        let fetched = match self.frigate_get_json(&path).await {
            Ok(value) => value,
            Err(f) => {
                tracing::warn!(
                    code = %f.code,
                    "MQTT backfill: review fetch failed, will retry on next reconnect"
                );
                self.record_backfill_failure("fetch_failed", now, down_minutes);
                return;
            }
        };
        let Some(rows) = fetched.as_array() else {
            tracing::warn!("MQTT backfill: review fetch undecodable");
            self.record_backfill_failure("undecodable", now, down_minutes);
            return;
        };
        let mut reviews: Vec<(core_delivery::BackfillReview, ReviewEvent)> =
            rows.iter().filter_map(parse_backfill_review).collect();
        reviews.sort_by(|a, b| {
            a.0.start_time
                .partial_cmp(&b.0.start_time)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let fetched_count = rows.len();
        let metas: Vec<core_delivery::BackfillReview> =
            reviews.iter().map(|(meta, _)| meta.clone()).collect();
        let known_ids: std::collections::HashSet<String> = {
            let ledger = lock(&self.ledger);
            ledger
                .entries()
                .iter()
                .filter_map(|row| {
                    row.get("review_id")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                })
                .collect()
        };
        let plan = core_delivery::plan_backfill(&metas, now, |id| {
            !id.is_empty() && known_ids.contains(id)
        });
        let mut status = BackfillStatus {
            last_check_at: now,
            down_minutes,
            recovered: plan.replay.len(),
            skipped: plan.skipped,
            expired: plan.expired,
            overflow: plan.overflow,
            fetch_truncated: fetched_count >= core_delivery::BACKFILL_FETCH_CAP,
            fetch_limit: if fetched_count >= core_delivery::BACKFILL_FETCH_CAP {
                core_delivery::BACKFILL_FETCH_CAP
            } else {
                0
            },
            last_error: String::new(),
            last_error_at: 0,
        };
        {
            let mut store = lock(&self.backfill);
            if plan.watermark > store.watermark {
                store.watermark = plan.watermark;
            }
        }
        // Replay through the full live path, marked recovered.
        let replay_ids: std::collections::HashSet<String> =
            plan.replay.iter().map(|r| r.id.clone()).collect();
        for (meta, event) in &reviews {
            if replay_ids.contains(&meta.id) {
                self.handle_review_from(event.clone(), true).await;
            }
        }
        if status.overflow > 0 {
            // Ledger first, summary second: the watermark already
            // passed these reviews, without entries they would be
            // permanently invisible. Report the recorded count so
            // summary and ledger cannot disagree.
            let recorded = self.record_backfill_overflow(&plan.overflow_reviews);
            if recorded != status.overflow {
                tracing::warn!(
                    overflow = status.overflow,
                    recorded,
                    "MQTT backfill overflow ledger count differs from plan"
                );
                status.overflow = recorded;
            }
            if status.overflow > 0 {
                self.send_backfill_overflow_summary(status.overflow, &plan.overflow_cameras)
                    .await;
            }
        }
        self.record_backfill_result(&status);
        {
            let mut store = lock(&self.backfill);
            store.last_result = Some(status.clone());
            store.save();
        }
        tracing::info!(
            fetched = fetched_count,
            recovered = status.recovered,
            skipped = status.skipped,
            expired = status.expired,
            overflow = status.overflow,
            "MQTT backfill pass done"
        );
    }

    fn record_backfill_result(&self, status: &BackfillStatus) {
        if status.recovered + status.skipped + status.expired + status.overflow == 0 {
            return; // reconnect blip with no gap must not spam the ledger
        }
        let zh = self.typed().general.language.starts_with("zh");
        let mut body = if zh {
            format!(
                "MQTT 断联约 {} 分钟：补回处理 {} 条、跳过已发/已记 {} 条、过期未补 {} 条",
                status.down_minutes, status.recovered, status.skipped, status.expired
            )
        } else {
            format!(
                "MQTT was down about {} min: {} review(s) recovered, {} already known skipped, {} too old to recover",
                status.down_minutes, status.recovered, status.skipped, status.expired
            )
        };
        if status.overflow > 0 {
            body += &if zh {
                format!("，另有 {} 条超量合并为一条汇总", status.overflow)
            } else {
                format!(", {} more folded into one summary", status.overflow)
            };
        }
        body += if zh { "。" } else { "." };
        if status.fetch_truncated {
            body += &if zh {
                format!(
                    "这次只拉回最近 {} 条，断联期间更早的活动可能没算进来。",
                    status.fetch_limit
                )
            } else {
                format!(
                    " Only the newest {} reviews were pulled back; older ones in the gap may be missing from these counts.",
                    status.fetch_limit
                )
            };
        }
        let mut entry = LedgerEntry {
            ts: now_unix(),
            kind: "system".to_string(),
            decision: "sent".to_string(),
            camera: "全部相机".to_string(),
            title: if zh {
                "断联回补结果".to_string()
            } else {
                "MQTT backfill result".to_string()
            },
            detail: body,
            source: "backfill".to_string(),
            ..LedgerEntry::default()
        };
        entry
            .extra
            .insert("detail_code".into(), json!("mqtt_backfill"));
        entry.extra.insert(
            "detail_args".into(),
            json!({
                "down_minutes": status.down_minutes.to_string(),
                "recovered": status.recovered.to_string(),
                "skipped": status.skipped.to_string(),
                "expired": status.expired.to_string(),
                "overflow": status.overflow.to_string(),
                "fetch_truncated": status.fetch_truncated,
                "fetch_limit": status.fetch_limit,
            }),
        );
        entry.extra.insert("backfill".into(), json!(true));
        self.record(entry);
    }

    /// One suppressed ledger entry per overflow review; returns
    /// how many now have a ledger entry.
    fn record_backfill_overflow(&self, reviews: &[core_delivery::BackfillReview]) -> usize {
        let zh = self.typed().general.language.starts_with("zh");
        let mut recorded = 0;
        for review in reviews {
            let started = review.start_time as i64;
            let body = if zh {
                format!(
                    "MQTT 断联期间：{} 在 {}（{}），超过单次回补上限，合并进超量汇总，没有单独响。",
                    review.labels.join(", "),
                    review.camera,
                    crate::engine::formatted_time(started)
                )
            } else {
                format!(
                    "During the MQTT outage: {} on {} at {} — past the per-run replay cap, folded into the overflow summary instead of ringing on its own.",
                    review.labels.join(", "),
                    review.camera,
                    crate::engine::formatted_time(started)
                )
            };
            let mut entry = LedgerEntry {
                ts: started,
                kind: "alert".to_string(),
                decision: "suppressed".to_string(),
                reason_code: Some("backfill_overflow".to_string()),
                camera: review.camera.clone(),
                label: review.labels.first().cloned().unwrap_or_default(),
                labels: review.labels.clone(),
                review_id: review.id.clone(),
                title: format!("{} · {}", review.camera, review.labels.join(", ")),
                detail: body,
                source: "backfill".to_string(),
                gates: json!([{
                    "gate": "backfill",
                    "outcome": "drop",
                    "detail": "backfill_overflow",
                }]),
                ..LedgerEntry::default()
            };
            entry
                .extra
                .insert("detail_code".into(), json!("backfill_overflow_entry"));
            entry.extra.insert("zones".into(), json!(review.zones));
            entry.extra.insert("backfill".into(), json!(true));
            if self.record(entry).is_some() {
                recorded += 1;
            }
        }
        recorded
    }

    /// ONE summary for reviews past the replay cap. Respects the
    /// unified silence gate (quiet period does not ring) and the
    /// hourly cap; every outcome is ledger-recorded.
    async fn send_backfill_overflow_summary(&self, n: usize, cameras: &[String]) {
        if n == 0 {
            return;
        }
        let now = now_unix();
        let zh = self.typed().general.language.starts_with("zh");
        let title = if zh {
            "断联期间还有活动".to_string()
        } else {
            "More activity during the outage".to_string()
        };
        let mut body = if zh {
            format!("MQTT 断联期间还有 {n} 条活动，没有逐条补发。打开控制台账本可以逐条看。")
        } else {
            format!(
                "{n} more review(s) happened while MQTT was down and were not replayed one by one. Open the console ledger to see them."
            )
        };
        if !cameras.is_empty() {
            body += &if zh {
                format!(" 相机：{}。", cameras.join(", "))
            } else {
                format!(" Cameras: {}.", cameras.join(", "))
            };
        }
        let mut entry = LedgerEntry {
            ts: now,
            kind: "system".to_string(),
            camera: "全部相机".to_string(),
            title: title.clone(),
            detail: format!("{title} · {body}"),
            source: "backfill".to_string(),
            ..LedgerEntry::default()
        };
        entry
            .extra
            .insert("detail_code".into(), json!("mqtt_backfill_overflow"));
        entry.extra.insert(
            "detail_args".into(),
            json!({ "count": n.to_string(), "cameras": cameras.join(",") }),
        );
        entry.extra.insert("backfill".into(), json!(true));
        if let Some(reason) = self.summary_silence_reason(cameras, now) {
            entry.decision = "suppressed".to_string();
            entry.reason_code = Some(reason.to_string());
            entry.extra.insert("drop_reason".into(), json!(reason));
            self.record(entry);
            return;
        }
        let typed = self.typed();
        let event = ReviewEvent {
            severity: "alert".into(),
            message_type: "new".into(),
            start_time: now as f64,
            ..ReviewEvent::default()
        };
        let message = ChannelMessage {
            title,
            body,
            general_title: typed.general.title.clone(),
            language: typed.general.language.clone(),
            webhook_extra: json!({ "backfill_overflow": n, "cameras": cameras })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            ..ChannelMessage::default()
        };
        // No eligible provider is recorded before the cap is
        // consumed, so a summary nobody could receive does not
        // eat the hourly budget.
        let any_enabled = self.profiles().iter().any(|p| p.enabled);
        if !any_enabled {
            entry.decision = "suppressed".to_string();
            entry.reason_code = Some("no_eligible_provider".to_string());
            self.record(entry);
            return;
        }
        if !self.hourly_cap_allow(now) {
            entry.decision = "suppressed".to_string();
            entry.reason_code = Some("hourly_cap".to_string());
            entry
                .extra
                .insert("drop_reason".into(), json!("hourly_cap"));
            self.record(entry);
            return;
        }
        let ctx = QueueCtx {
            allow_fallback: true,
            ..QueueCtx::none()
        };
        let outcome = self.deliver_and_queue(&message, &event, None, &ctx).await;
        entry.deliveries = json!(outcome.deliveries);
        entry.decision = outcome.decision().to_string();
        entry.reason_code = outcome.reason_code();
        if entry.detail.is_empty() {
            entry.detail = outcome.detail();
        }
        self.record(entry);
    }
}

/// Parse one Frigate `/api/review` row into planning metadata +
/// the ReviewEvent the live path judges. Review rows carry
/// `data.detections` (ids), `data.objects`, `data.zones`,
/// `data.audio`; severity `alert`/`detection`.
fn parse_backfill_review(row: &JsonValue) -> Option<(core_delivery::BackfillReview, ReviewEvent)> {
    let id = row.get("id")?.as_str()?.to_string();
    let camera = row
        .get("camera")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let start_time = row
        .get("start_time")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let data = row.get("data");
    let list = |key: &str| -> Vec<String> {
        data.and_then(|d| d.get(key))
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    let objects = list("objects");
    let audio = list("audio");
    let zones = list("zones");
    let detection_ids = list("detections");
    let labels = if objects.is_empty() {
        audio.clone()
    } else {
        objects.clone()
    };
    let detections = detection_ids
        .iter()
        .enumerate()
        .map(|(i, det_id)| fnp_core::judge::Detection {
            id: det_id.clone(),
            label: objects
                .get(i)
                .or_else(|| objects.first())
                .cloned()
                .unwrap_or_default(),
            zones: zones.clone(),
            ..Default::default()
        })
        .collect();
    let event = ReviewEvent {
        review_id: id.clone(),
        camera: camera.clone(),
        severity: row
            .get("severity")
            .and_then(|v| v.as_str())
            .unwrap_or("alert")
            .to_string(),
        message_type: "new".to_string(),
        detections,
        zones: zones.clone(),
        audio,
        start_time,
        end_time: row.get("end_time").and_then(|v| v.as_f64()),
        thumb_path: row
            .get("thumb_path")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        genai: None,
    };
    Some((
        core_delivery::BackfillReview {
            id,
            camera,
            start_time,
            labels,
            zones,
        },
        event,
    ))
}

impl Engine {
    // ---------------------------------------------------------
    // Disconnect alerts + silence sentinel
    // ---------------------------------------------------------

    pub fn sentinel_json(&self) -> JsonValue {
        json!({
            "sentinel": lock(&self.sentinel).clone(),
            "disconnect_alerts_enabled": self.disconnect_config().enabled,
        })
    }

    /// One monitor pass: probe, observe, dispatch. The sentinel
    /// observes even when disconnect alerts are off, so the
    /// console can show a silent outage (and since when) without
    /// forcing the user to enable alerting first; only dispatch
    /// is gated by the toggle.
    pub(crate) async fn disconnect_tick(&self, now: i64) {
        let cfg = self.disconnect_config();
        let typed = self.typed();
        let grace_until = self.started_at + core_delivery::DISCONNECT_STARTUP_GRACE_SECS;
        let server_set = !typed.frigate.server.trim().is_empty();
        let (api_ok, cameras) = if server_set {
            self.probe_frigate().await
        } else {
            (false, Vec::new())
        };
        let mut observations: Vec<(String, String, bool)> = Vec::new();
        if cfg.frigate && server_set {
            observations.push(("frigate".into(), "Frigate".into(), api_ok));
        }
        if cfg.mqtt && typed.frigate.mqtt_enabled {
            let healthy = {
                let slot = lock(&self.mqtt);
                lock(&slot.health).healthy_at(now)
            };
            observations.push(("mqtt".into(), "MQTT".into(), healthy));
        }
        if cfg.cameras && api_ok {
            for (name, fps) in &cameras {
                observations.push((format!("camera:{name}"), name.clone(), *fps > 0.0));
            }
        }
        let threshold = cfg.threshold_minutes * 60;
        let reminder = cfg.reminder_minutes * 60;
        let mut firings: Vec<(String, String, core_delivery::DisconnectFiring)> = Vec::new();
        {
            let mut store = lock(&self.disconnect);
            let seen: std::collections::HashSet<&str> =
                observations.iter().map(|(k, _, _)| k.as_str()).collect();
            for (key, label, ok) in &observations {
                let state = store.states.entry(key.clone()).or_default();
                let firing = state.observe(*ok, now, threshold, reminder, grace_until, cfg.enabled);
                if firing.alert || firing.recovered || firing.remind {
                    firings.push((key.clone(), label.clone(), firing));
                }
            }
            // Sources no longer observed drop silently — no
            // recovery alert for a camera that no longer exists.
            store.states.retain(|key, _| seen.contains(key.as_str()));
            if cfg.enabled {
                store.save_if_changed();
            }
            // Publish the sentinel from the same states so the
            // status bar and the alerting machine never disagree.
            // Sources not observed are omitted (unknown), never ok.
            let sentinel: Vec<JsonValue> = observations
                .iter()
                .map(|(key, _label, ok)| {
                    let down_since = store.states.get(key).map(|st| st.down_since).unwrap_or(0);
                    json!({
                        "key": key,
                        "state": if *ok { "ok" } else { "down" },
                        "down_since": if *ok || down_since == 0 {
                            JsonValue::Null
                        } else {
                            json!(down_since)
                        },
                        "down_for_secs": if *ok || down_since == 0 {
                            JsonValue::Null
                        } else {
                            json!((now - down_since).max(0))
                        },
                    })
                })
                .collect();
            *lock(&self.sentinel) = sentinel;
        }
        if !cfg.enabled {
            return;
        }
        for (key, label, firing) in firings {
            self.dispatch_disconnect_alert(&key, &label, &firing, &cfg.targets)
                .await;
        }
    }

    /// Send one outage/recovery/reminder system alert to the
    /// chosen targets (all enabled profiles when empty),
    /// respecting the global switch only — camera/instant/channel
    /// switches do not gate it and it bypasses the hourly cap.
    /// Transient failures queue as system redeliveries.
    async fn dispatch_disconnect_alert(
        &self,
        key: &str,
        label: &str,
        firing: &core_delivery::DisconnectFiring,
        targets: &[(String, i64)],
    ) {
        let typed = self.typed();
        let zh = typed.general.language.starts_with("zh");
        let minutes = (firing.down_for_secs as f64 / 60.0).round() as i64;
        let name = if let Some(camera) = key.strip_prefix("camera:") {
            if zh {
                format!("相机 {camera}")
            } else {
                format!("Camera {camera}")
            }
        } else {
            label.to_string()
        };
        let legacy_name = if let Some(camera) = key.strip_prefix("camera:") {
            format!("相机 {camera}")
        } else {
            label.to_string()
        };
        let (title, body, label_text, label_code) = if firing.recovered {
            (
                format!("✅ {name}{}", if zh { " 已恢复" } else { " recovered" }),
                if zh {
                    format!("{name} 连接已恢复（中断约 {minutes} 分钟）。")
                } else {
                    format!("{name} connection recovered (down for about {minutes} minutes).")
                },
                format!("系统告警 · {legacy_name} 已恢复"),
                "system_recovered",
            )
        } else if firing.remind {
            (
                format!(
                    "⚠️ {name}{}",
                    if zh {
                        " 仍断联"
                    } else {
                        " still disconnected"
                    }
                ),
                if zh {
                    format!("{name} 已持续断开约 {minutes} 分钟，仍未恢复，请检查。")
                } else {
                    format!(
                        "{name} has been disconnected for about {minutes} minutes and is still down."
                    )
                },
                format!("系统告警 · {legacy_name} 仍断联"),
                "system_reminder",
            )
        } else {
            (
                format!("⚠️ {name}{}", if zh { " 断联" } else { " disconnected" }),
                if zh {
                    format!("{name} 已持续断开约 {minutes} 分钟，请检查。")
                } else {
                    format!(
                        "{name} has been disconnected for about {minutes} minutes; please check."
                    )
                },
                format!("系统告警 · {legacy_name} 断联"),
                "system_down",
            )
        };
        let camera = key.strip_prefix("camera:").unwrap_or_default().to_string();
        let now = now_unix();
        let event = ReviewEvent {
            camera: camera.clone(),
            severity: "alert".into(),
            message_type: "new".into(),
            start_time: now as f64,
            ..ReviewEvent::default()
        };
        let mut entry = LedgerEntry {
            ts: now,
            kind: "system".to_string(),
            camera: if camera.is_empty() {
                "全部相机".to_string()
            } else {
                camera.clone()
            },
            title: title.clone(),
            detail: label_text.clone(),
            source: "disconnect".to_string(),
            ..LedgerEntry::default()
        };
        entry.extra.insert("detail_code".into(), json!("system"));
        entry.extra.insert(
            "detail_args".into(),
            json!({
                "source_key": key,
                "source_name": label,
                "minutes": minutes.to_string(),
                "label_code": label_code,
            }),
        );
        let gates = lock(&self.switches).gates();
        let (global, _, _) = switch_state(&gates, "");
        if !global {
            tracing::info!(source = key, "disconnect alert dropped - global switch off");
            entry.decision = "suppressed".to_string();
            entry.reason_code = Some("global_switch_off".to_string());
            entry.detail = format!("{label_text} · 全局通知已关闭");
            self.record(entry);
            return;
        }
        let target_keys: Vec<String> = self
            .profiles()
            .iter()
            .filter(|p| p.enabled)
            .filter(|p| {
                targets.is_empty()
                    || targets.iter().any(|(provider, index)| {
                        &p.provider == provider && (*index < 0 || p.index as i64 == *index)
                    })
            })
            .map(|p| p.key())
            .collect();
        if target_keys.is_empty() {
            entry.decision = "suppressed".to_string();
            entry.reason_code = Some("no_eligible_provider".to_string());
            entry.detail = format!("{label_text} · 没有可用渠道");
            self.record(entry);
            return;
        }
        // Ledger first so the queue parent chain is stable.
        entry.decision = "held".to_string();
        let placeholder_id = match lock(&self.ledger).append(entry.clone()) {
            Ok(id) => id,
            Err(e) => {
                tracing::error!(error = %e, "disconnect ledger placeholder failed; not sent unrecorded");
                return;
            }
        };
        entry.id = placeholder_id.clone();
        let message = ChannelMessage {
            title: title.clone(),
            body: body.clone(),
            camera: camera.clone(),
            general_title: typed.general.title.clone(),
            language: typed.general.language.clone(),
            webhook_extra: json!({
                "system_alert": label_code,
                "source_key": key,
                "down_minutes": minutes,
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            ..ChannelMessage::default()
        };
        let ctx = QueueCtx {
            kind: core_delivery::QUEUE_KIND_SYSTEM,
            eligible: true,
            allow_fallback: false,
            parent_id: placeholder_id.clone(),
            label: label_text.clone(),
            backfill: false,
            system_title: title,
            system_body: body,
        };
        let outcome = self
            .deliver_and_queue(&message, &event, Some(&target_keys), &ctx)
            .await;
        entry.deliveries = json!(outcome.deliveries);
        entry.decision = outcome.decision().to_string();
        entry.reason_code = outcome.reason_code();
        entry.detail = format!("{} · {label_text}", target_keys.join(", "));
        if let Err(e) = lock(&self.ledger).update(&placeholder_id, &entry) {
            tracing::error!(error = %e, "disconnect ledger finalize failed");
        }
        tracing::info!(
            source = key,
            recovered = firing.recovered,
            "disconnect alert dispatched"
        );
    }

    // ---------------------------------------------------------
    // External heartbeat (monitor)
    // ---------------------------------------------------------

    pub fn monitor_status_json(&self) -> JsonValue {
        let cfg = self.monitor_config();
        let runtime = lock(&self.monitor);
        let configured = !cfg.url.is_empty();
        json!({
            "enabled": cfg.enabled,
            "url_configured": configured,
            "interval_seconds": cfg.interval(),
            "state": if !cfg.enabled || !configured {
                "n/a"
            } else if runtime.consecutive_failures > 0 {
                "error"
            } else if runtime.last_ok > 0 {
                "ok"
            } else {
                "pending"
            },
            "last_attempt": runtime.last_attempt,
            "last_ok": runtime.last_ok,
            "consecutive_failures": if cfg.enabled && configured {
                runtime.consecutive_failures
            } else {
                0
            },
            "last_error_category": if cfg.enabled && configured {
                runtime.last_error_category.clone()
            } else {
                String::new()
            },
        })
    }

    /// One scheduler pass (1s cadence): ping when due. A config
    /// change pings promptly; disabling clears the failure state
    /// so the console never shows a stale error for an off check.
    pub(crate) async fn monitor_tick(&self, now: i64) {
        let cfg = self.monitor_config();
        let due = {
            let mut runtime = lock(&self.monitor);
            if !cfg.enabled || cfg.url.is_empty() {
                runtime.consecutive_failures = 0;
                runtime.last_error_category.clear();
            }
            runtime.scheduler.tick(&cfg, now)
        };
        if due {
            self.run_monitor_ping(&cfg, now).await;
        }
    }

    /// Ping once, retrying a single time after 2s on failure (the
    /// GET is idempotent), and record the classified outcome. The
    /// URL is never logged.
    async fn run_monitor_ping(&self, cfg: &core_delivery::MonitorConfig, now: i64) -> bool {
        let mut result = self.ping_monitor_url(cfg).await;
        if result.is_err() {
            tokio::time::sleep(Duration::from_secs(2)).await;
            result = self.ping_monitor_url(cfg).await;
        }
        let mut runtime = lock(&self.monitor);
        runtime.last_attempt = now;
        match result {
            Ok(()) => {
                runtime.last_ok = now;
                runtime.consecutive_failures = 0;
                runtime.last_error_category.clear();
                tracing::debug!("completed monitoring check-in");
                true
            }
            Err(failure) => {
                runtime.consecutive_failures += 1;
                runtime.last_error_category = failure.code.clone();
                tracing::warn!(
                    category = %failure.code,
                    consecutive_failures = runtime.consecutive_failures,
                    "unable to reach monitoring check-in URL"
                );
                false
            }
        }
    }

    async fn ping_monitor_url(&self, cfg: &core_delivery::MonitorConfig) -> Result<(), Failure> {
        let typed = self.typed();
        let host = cfg
            .url
            .split("://")
            .nth(1)
            .unwrap_or_default()
            .split('/')
            .next()
            .unwrap_or_default()
            .rsplit('@')
            .next()
            .unwrap_or_default()
            .split(':')
            .next()
            .unwrap_or_default()
            .to_string();
        let proxy = if typed.general.proxy_url.is_empty()
            || no_proxy_match(&host, &typed.general.proxy_no_proxy)
        {
            None
        } else {
            Some(typed.general.proxy_url.as_str())
        };
        let client = build_http_client(Duration::from_secs(10), cfg.ignoressl, proxy, false)?;
        let resp = client
            .get(&cfg.url)
            .send()
            .await
            .map_err(|e| classify_reqwest(&e))?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(classify_http_status(resp.status().as_u16(), None))
        }
    }

    /// Console test button: ping the saved URL once (with the
    /// usual single retry). Takes no URL from the request — the
    /// endpoint must not become an SSRF probe.
    pub async fn monitor_test_ping(&self) -> Result<JsonValue, String> {
        let cfg = self.monitor_config();
        if cfg.url.is_empty() {
            return Err("no monitor URL configured".to_string());
        }
        let now = now_unix();
        let ok = self.run_monitor_ping(&cfg, now).await;
        lock(&self.monitor).scheduler.note_manual_ping(&cfg, now);
        Ok(json!({
            "monitor": self.monitor_status_json(),
            "ok": ok,
        }))
    }
}

impl Engine {
    /// Manual backfill trigger for the API/diagnostics surface
    /// (same single-flight pass the MQTT reconnect runs).
    pub async fn run_backfill_now(self: &Arc<Self>) {
        self.maybe_backfill().await;
    }

    /// Manual disconnect-monitor pass for the API/diagnostics
    /// surface (same pass the 30s worker runs).
    pub async fn run_disconnect_tick(&self, now: i64) {
        self.disconnect_tick(now).await;
    }
}
