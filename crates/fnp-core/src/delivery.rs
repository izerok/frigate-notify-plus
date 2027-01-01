//! Delivery-infrastructure decisions (M3-B): redelivery queue
//! policy, standby reroute planning, MQTT backfill planning,
//! disconnect-alert state machine, external heartbeat scheduling
//! and the unified summary silence gate. Pure functions only —
//! IO, persistence and sending live in fnp-store / fnp-runtime.
//!
//! Semantics mirror the Go v0.19–v0.26 behaviour
//! (`notifier/delivery_queue.go`, `fallback.go`, `backfill.go`,
//! `disconnect.go`, `monitor.go`, `summary_gate.go`,
//! `events/backfill.go`); every feature stays default-off exactly
//! where Go defaults it off.

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------
// Redelivery queue (`alerts.general.delivery_retry`)
// ---------------------------------------------------------------------

/// Opt-in redelivery queue config. Default off; bounds are the Go
/// normalize defaults (6h / 100 entries) clamped to the Go validate
/// ranges (max_age_hours 1..=72, max_entries 1..=1000) so a config
/// the Go validator would reject can never widen the queue here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryRetryConfig {
    pub enabled: bool,
    pub max_age_hours: i64,
    pub max_entries: usize,
}

impl Default for DeliveryRetryConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            max_age_hours: 6,
            max_entries: 100,
        }
    }
}

impl DeliveryRetryConfig {
    pub fn clamped(enabled: bool, max_age_hours: Option<i64>, max_entries: Option<i64>) -> Self {
        Self {
            enabled,
            max_age_hours: max_age_hours.unwrap_or(6).clamp(1, 72),
            max_entries: max_entries.unwrap_or(100).clamp(1, 1000) as usize,
        }
    }
    pub fn max_age_secs(&self) -> i64 {
        self.max_age_hours * 3600
    }
}

/// Backoff bounds: 30s doubling to a 30m cap (Go
/// `deliveryBackoffBase`/`deliveryBackoffCap`).
pub const DELIVERY_BACKOFF_BASE_SECS: i64 = 30;
pub const DELIVERY_BACKOFF_CAP_SECS: i64 = 30 * 60;
/// Per-profile FIFO single-flight, at most this many profiles
/// redelivering at once, so a recovering channel is not stormed.
pub const DELIVERY_QUEUE_CONCURRENCY: usize = 2;

/// Wait before redelivery attempt `attempt` (1-based: the first
/// redelivery waits `backoff_secs(1, ..)`), before jitter. A
/// server-provided Retry-After wins when longer, capped at the
/// backoff cap. `jitter` is a caller-supplied factor in
/// `[-0.2, 0.2]` (Go spreads ±20%); out-of-range factors clamp.
pub fn backoff_secs(attempt: u32, retry_after_secs: Option<u64>, jitter: f64) -> i64 {
    let attempt = attempt.max(1);
    let shift = (attempt - 1).min(20);
    let mut d = DELIVERY_BACKOFF_BASE_SECS << shift;
    if d > DELIVERY_BACKOFF_CAP_SECS || d <= 0 {
        d = DELIVERY_BACKOFF_CAP_SECS;
    }
    if let Some(ra) = retry_after_secs {
        d = d.max(ra.min(i64::MAX as u64) as i64);
    }
    d = d.min(DELIVERY_BACKOFF_CAP_SECS);
    let jitter = jitter.clamp(-0.2, 0.2);
    let jittered = (d as f64 * (1.0 + jitter)).round() as i64;
    jittered.max(1)
}

/// Per-channel queue exclusions: SMTP never queues (a lost response
/// may already have delivered), and neither does emergency-priority
/// Pushover (priority >= 2; a duplicate emergency alert is worse
/// than a missed retry). Pushover below emergency does queue.
pub fn queue_eligible_provider(provider: &str, pushover_priority: Option<i64>) -> bool {
    match provider {
        "smtp" => false,
        "pushover" => pushover_priority.unwrap_or(0) < 2,
        _ => true,
    }
}

/// Queue kinds: how an entry is gated at redelivery.
pub const QUEUE_KIND_ALERT: &str = "alert";
pub const QUEUE_KIND_SYSTEM: &str = "system";

/// Gate re-check at redelivery (Go `redeliveryGateDrop`): global
/// switch for everything; camera/instant switches and timed mutes
/// for ordinary alerts; system alerts respect the global switch
/// only. Returns the ledger reason code when the entry must drop.
/// Cooldown and the hourly cap are deliberately not re-consumed —
/// the alert counted once at original dispatch.
#[derive(Debug, Clone, Copy, Default)]
pub struct RedeliveryGates {
    pub global_enabled: bool,
    pub camera_enabled: bool,
    pub instant_enabled: bool,
    pub muted_global: bool,
    pub muted_camera: bool,
}

pub fn redelivery_gate_drop(kind: &str, gates: &RedeliveryGates) -> Option<&'static str> {
    if !gates.global_enabled {
        return Some("global_switch_off");
    }
    if kind == QUEUE_KIND_SYSTEM {
        return None;
    }
    if !gates.camera_enabled {
        return Some("camera_switch_off");
    }
    if !gates.instant_enabled {
        return Some("instant_switch_off");
    }
    if gates.muted_global {
        return Some("muted_global");
    }
    if gates.muted_camera {
        return Some("muted_camera");
    }
    None
}

// ---------------------------------------------------------------------
// Standby reroute (`alerts.<provider>[].fallback`)
// ---------------------------------------------------------------------

/// One planned reroute action for a failed primary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FallbackAction {
    /// Send to the standby profile key (`provider#index`).
    Reroute { standby: String, from: String },
    /// Standby already attempted (and failed) in this dispatch, or
    /// an earlier primary already rerouted to it: one attempt per
    /// standby per alert, recorded as `fallback_duplicate`.
    Duplicate { standby: String, from: String },
    /// Standby profile does not exist: `fallback_missing`.
    Missing { standby: String, from: String },
    /// Standby exists but its channel switch is off:
    /// `channel_switch_off` (the switch is the user's explicit
    /// "not this channel" and wins over the reroute).
    SwitchOff { standby: String, from: String },
}

/// Plan standby reroutes for one dispatch. The caller guarantees
/// the Go guards that need dispatch state: reroute only when
/// NOTHING delivered (any-sent short-circuits before planning) and
/// only for dispatches that allow fallback (never test alerts or
/// GenAI caption updates). One hop by construction: actions name
/// standbys of primaries only, a rerouted delivery is never fed
/// back in, so mutual standbys (A->B, B->A) cannot loop.
///
/// `failed` is `(primary_key, Option<standby_key>)` per failed
/// primary in dispatch order; `attempted` is every profile key
/// that already attempted this dispatch; `standby_exists` /
/// `standby_switch_on` resolve a standby key against live config
/// (a disabled standby-only profile exists and may receive).
pub fn plan_fallback(
    failed: &[(String, Option<String>)],
    attempted: &[String],
    standby_exists: impl Fn(&str) -> bool,
    standby_switch_on: impl Fn(&str) -> bool,
) -> Vec<FallbackAction> {
    let mut actions = Vec::new();
    let mut rerouted: Vec<String> = Vec::new();
    for (from, standby) in failed {
        let Some(standby) = standby else { continue };
        if attempted.iter().any(|k| k == standby) || rerouted.iter().any(|k| k == standby) {
            actions.push(FallbackAction::Duplicate {
                standby: standby.clone(),
                from: from.clone(),
            });
            continue;
        }
        if !standby_exists(standby) {
            actions.push(FallbackAction::Missing {
                standby: standby.clone(),
                from: from.clone(),
            });
            continue;
        }
        if !standby_switch_on(standby) {
            actions.push(FallbackAction::SwitchOff {
                standby: standby.clone(),
                from: from.clone(),
            });
            continue;
        }
        rerouted.push(standby.clone());
        actions.push(FallbackAction::Reroute {
            standby: standby.clone(),
            from: from.clone(),
        });
    }
    actions
}

/// Keep the primary's error short enough for the ledger row; the
/// full error stays on the primary's own delivery (Go
/// `truncateReason`, 160 chars).
pub fn truncate_reason(err: &str) -> String {
    let err = err.trim();
    if err.chars().count() > 160 {
        let head: String = err.chars().take(160).collect();
        format!("{head}…")
    } else {
        err.to_string()
    }
}

// ---------------------------------------------------------------------
// MQTT backfill (`alerts.general.mqtt_backfill`, default off)
// ---------------------------------------------------------------------

/// Reviews older than this count as expired and are not replayed.
pub const BACKFILL_MAX_AGE_SECS: i64 = 45 * 60;
/// At most this many reviews replay one by one per pass; the rest
/// fold into a single overflow summary.
pub const BACKFILL_REPLAY_CAP: usize = 5;
/// Fetch page cap for one backfill pull.
pub const BACKFILL_FETCH_CAP: usize = 200;
/// The fetch window never reaches further back than this, however
/// old the watermark is.
pub const BACKFILL_FETCH_FLOOR_SECS: i64 = 6 * 3600;

/// One fetched review's planning-relevant fields.
#[derive(Debug, Clone, PartialEq)]
pub struct BackfillReview {
    pub id: String,
    pub camera: String,
    pub start_time: f64,
    pub labels: Vec<String>,
    pub zones: Vec<String>,
}

/// Classified outcome of one backfill fetch (oldest first).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BackfillPlan {
    pub replay: Vec<BackfillReview>,
    pub skipped: usize,
    pub expired: usize,
    pub overflow: usize,
    pub overflow_reviews: Vec<BackfillReview>,
    pub overflow_cameras: Vec<String>,
    /// Newest review start time seen (watermark candidate).
    pub watermark: f64,
}

/// Classify fetched reviews without side effects: too old to
/// replay (>= 45min), already known to the ledger, replay
/// (capped at 5), or overflow into the one summary. Input must be
/// sorted oldest-first.
pub fn plan_backfill(
    reviews: &[BackfillReview],
    now_unix: i64,
    known: impl Fn(&str) -> bool,
) -> BackfillPlan {
    let mut plan = BackfillPlan::default();
    for review in reviews {
        if review.start_time > plan.watermark {
            plan.watermark = review.start_time;
        }
        if now_unix - review.start_time as i64 >= BACKFILL_MAX_AGE_SECS {
            plan.expired += 1;
        } else if known(&review.id) {
            plan.skipped += 1;
        } else if plan.replay.len() < BACKFILL_REPLAY_CAP {
            plan.replay.push(review.clone());
        } else {
            plan.overflow += 1;
            if !review.camera.is_empty() && !plan.overflow_cameras.contains(&review.camera) {
                plan.overflow_cameras.push(review.camera.clone());
            }
            plan.overflow_reviews.push(review.clone());
        }
    }
    plan.overflow_cameras.sort();
    plan
}

/// Fetch window start for a backfill pass: the watermark, or
/// `now - 45min` on first run, never older than the 6h floor.
pub fn backfill_fetch_after(watermark: f64, now_unix: i64) -> f64 {
    let mut after = if watermark > 0.0 {
        watermark
    } else {
        (now_unix - BACKFILL_MAX_AGE_SECS) as f64
    };
    let floor = (now_unix - BACKFILL_FETCH_FLOOR_SECS) as f64;
    if after < floor {
        after = floor;
    }
    after
}

// ---------------------------------------------------------------------
// Unified summary silence gate (Go `summarySilenceGate`, r21)
// ---------------------------------------------------------------------

/// Why a summary-class notification (visit/incident summary,
/// silence recap, backfill overflow summary) must not ring now.
/// These are the second half of alerts that already rang, so they
/// bypass cooldown and per-profile filters — but a silence turned
/// on after the first ring holds them back: global switch,
/// all-camera timed mute, global quiet hours, and (for summaries
/// tied to specific cameras) a timed mute covering EVERY camera
/// named. One muted camera of an incident chain does not silence
/// the summary for the others.
#[derive(Debug, Clone, Copy, Default)]
pub struct SummarySilence {
    pub global_enabled: bool,
    pub muted_global: bool,
    pub quiet_global: bool,
    /// `(camera, muted)` for every camera the summary names;
    /// empty = all cameras (per-camera mutes do not apply).
    pub cameras_muted_all: Option<bool>,
}

pub fn summary_silence_drop(s: &SummarySilence) -> Option<&'static str> {
    if !s.global_enabled {
        return Some("global_switch_off");
    }
    if s.muted_global {
        return Some("muted_global");
    }
    if s.quiet_global {
        return Some("quiet_global");
    }
    if s.cameras_muted_all == Some(true) {
        return Some("muted_camera");
    }
    None
}

// ---------------------------------------------------------------------
// Disconnect alerts + silence sentinel
// (`alerts.general.disconnect_alerts`, default off)
// ---------------------------------------------------------------------

/// Disconnect-alert config snapshot. Defaults are the Go生效
/// values: alerts off, threshold 5min, reminder 0 (never), all
/// three sources on, empty targets = every enabled profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisconnectConfig {
    pub enabled: bool,
    pub threshold_minutes: i64,
    pub reminder_minutes: i64,
    pub frigate: bool,
    pub mqtt: bool,
    pub cameras: bool,
    /// `(provider, index)` targets; index -1 = every profile of
    /// the provider. Empty = all enabled profiles.
    pub targets: Vec<(String, i64)>,
}

impl Default for DisconnectConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_minutes: 5,
            reminder_minutes: 0,
            frigate: true,
            mqtt: true,
            cameras: true,
            targets: Vec::new(),
        }
    }
}

impl DisconnectConfig {
    pub fn clamped(mut self) -> Self {
        self.threshold_minutes = self.threshold_minutes.clamp(0, 1440);
        self.reminder_minutes = self.reminder_minutes.clamp(0, 1440);
        self
    }
}

/// Startup grace: the initial connect sequence must not count as
/// an outage (Go `disconnectStartupWait`).
pub const DISCONNECT_STARTUP_GRACE_SECS: i64 = 90;
/// Monitor cadence (Go `disconnectTick`).
pub const DISCONNECT_TICK_SECS: i64 = 30;

/// Per-source outage state machine. `down_since == 0` means up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisconnectState {
    pub down_since: i64,
    pub alerted: bool,
    pub last_remind: i64,
}

/// What one observation should fire.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DisconnectFiring {
    pub alert: bool,
    pub recovered: bool,
    pub remind: bool,
    /// Outage duration at firing time, seconds.
    pub down_for_secs: i64,
}

impl DisconnectState {
    /// Fold one health observation in. `grace_until` clamps the
    /// outage start so downtime during the startup grace window
    /// does not count toward the threshold; it also holds back
    /// firings for state restored from disk until the grace window
    /// passes, so a restart mid-outage neither re-alerts instantly
    /// nor loses the recovery. With `alerts_on` false the machine
    /// only tracks (the silence sentinel): it never marks an
    /// outage alerted, so enabling alerts mid-outage still sends
    /// the alert instead of finding it already consumed.
    pub fn observe(
        &mut self,
        ok: bool,
        now: i64,
        threshold_secs: i64,
        reminder_secs: i64,
        grace_until: i64,
        alerts_on: bool,
    ) -> DisconnectFiring {
        let mut firing = DisconnectFiring::default();
        if ok {
            if self.alerted && now < grace_until {
                return firing;
            }
            firing.recovered = self.alerted;
            if firing.recovered {
                firing.down_for_secs = (now - self.down_since).max(0);
            }
            self.down_since = 0;
            self.alerted = false;
            self.last_remind = 0;
            return firing;
        }
        if self.down_since == 0 {
            self.down_since = now.max(grace_until);
        }
        if !alerts_on || now < grace_until {
            return firing;
        }
        if !self.alerted && now >= self.down_since + threshold_secs {
            self.alerted = true;
            self.last_remind = now;
            firing.alert = true;
            firing.down_for_secs = (now - self.down_since).max(0);
            return firing;
        }
        if self.alerted
            && reminder_secs > 0
            && self.last_remind != 0
            && now >= self.last_remind + reminder_secs
        {
            self.last_remind = now;
            firing.remind = true;
            firing.down_for_secs = (now - self.down_since).max(0);
        }
        firing
    }
}

// ---------------------------------------------------------------------
// External heartbeat (`monitor.*`, default off)
// ---------------------------------------------------------------------

/// External check-in config. The URL is a secret (it carries the
/// check's UUID/token): it is never logged or exposed; status
/// carries only the classified outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorConfig {
    pub enabled: bool,
    pub url: String,
    pub interval_secs: i64,
    pub ignoressl: bool,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            url: String::new(),
            interval_secs: 60,
            ignoressl: false,
        }
    }
}

impl MonitorConfig {
    pub fn interval(&self) -> i64 {
        if self.interval_secs <= 0 {
            60
        } else {
            self.interval_secs
        }
    }
    fn fingerprint(&self) -> String {
        // In-memory only, never logged: detects a config change so
        // the new setting pings promptly.
        format!(
            "{}|{}|{}|{}",
            self.enabled, self.url, self.interval_secs, self.ignoressl
        )
    }
}

/// Heartbeat scheduler state (Go `monitorTick`): a config change
/// pings promptly so the user sees the new setting take effect;
/// otherwise one ping per interval while enabled with a URL.
#[derive(Debug, Clone, Default)]
pub struct MonitorScheduler {
    next_due: i64,
    last_fingerprint: String,
}

impl MonitorScheduler {
    /// Returns true when a ping is due at `now`.
    pub fn tick(&mut self, cfg: &MonitorConfig, now: i64) -> bool {
        let fp = cfg.fingerprint();
        if fp != self.last_fingerprint {
            self.last_fingerprint = fp;
            self.next_due = now;
        }
        let due = cfg.enabled && !cfg.url.is_empty() && now >= self.next_due;
        if due {
            self.next_due = now + cfg.interval();
        }
        due
    }

    /// A manual test ping resets the schedule, so the next regular
    /// check-in is one interval out rather than immediately after.
    pub fn note_manual_ping(&mut self, cfg: &MonitorConfig, now: i64) {
        self.last_fingerprint = cfg.fingerprint();
        self.next_due = now + cfg.interval();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_config_defaults_off_and_clamps() {
        let d = DeliveryRetryConfig::clamped(false, None, None);
        assert!(!d.enabled);
        assert_eq!(d.max_age_hours, 6);
        assert_eq!(d.max_entries, 100);
        let c = DeliveryRetryConfig::clamped(true, Some(100), Some(0));
        assert_eq!(c.max_age_hours, 72);
        assert_eq!(c.max_entries, 1);
        let c = DeliveryRetryConfig::clamped(true, Some(24), Some(1000));
        assert_eq!(c.max_age_hours, 24);
        assert_eq!(c.max_entries, 1000);
    }

    #[test]
    fn backoff_doubles_caps_and_honours_retry_after() {
        assert_eq!(backoff_secs(1, None, 0.0), 30);
        assert_eq!(backoff_secs(2, None, 0.0), 60);
        assert_eq!(backoff_secs(3, None, 0.0), 120);
        assert_eq!(backoff_secs(7, None, 0.0), 1800);
        assert_eq!(backoff_secs(40, None, 0.0), 1800);
        // Retry-After wins when longer, capped at 30m.
        assert_eq!(backoff_secs(1, Some(300), 0.0), 300);
        assert_eq!(backoff_secs(1, Some(99_999), 0.0), 1800);
        assert_eq!(backoff_secs(5, Some(10), 0.0), 480);
        // Jitter ±20%, clamped.
        assert_eq!(backoff_secs(1, None, 0.2), 36);
        assert_eq!(backoff_secs(1, None, -0.2), 24);
        assert_eq!(backoff_secs(1, None, 5.0), 36);
    }

    #[test]
    fn queue_exclusions_smtp_and_emergency_pushover() {
        assert!(!queue_eligible_provider("smtp", None));
        assert!(!queue_eligible_provider("pushover", Some(2)));
        assert!(queue_eligible_provider("pushover", Some(1)));
        assert!(queue_eligible_provider("pushover", None));
        assert!(queue_eligible_provider("telegram", None));
        assert!(queue_eligible_provider("webhook", None));
    }

    #[test]
    fn redelivery_gates_system_only_global() {
        let all_on = RedeliveryGates {
            global_enabled: true,
            camera_enabled: true,
            instant_enabled: true,
            muted_global: false,
            muted_camera: false,
        };
        assert_eq!(redelivery_gate_drop("alert", &all_on), None);
        let muted = RedeliveryGates {
            muted_camera: true,
            ..all_on
        };
        assert_eq!(redelivery_gate_drop("alert", &muted), Some("muted_camera"));
        // System alerts ignore camera/instant/mute, not global.
        assert_eq!(redelivery_gate_drop("system", &muted), None);
        let global_off = RedeliveryGates {
            global_enabled: false,
            ..all_on
        };
        assert_eq!(
            redelivery_gate_drop("system", &global_off),
            Some("global_switch_off")
        );
        assert_eq!(
            redelivery_gate_drop(
                "alert",
                &RedeliveryGates {
                    instant_enabled: false,
                    ..all_on
                }
            ),
            Some("instant_switch_off")
        );
    }

    #[test]
    fn fallback_plan_one_hop_no_duplicates() {
        // A->B, B->A mutual standbys, both failed as primaries:
        // each standby already attempted, so no reroute, no loop.
        let failed = vec![
            ("a#0".to_string(), Some("b#0".to_string())),
            ("b#0".to_string(), Some("a#0".to_string())),
        ];
        let attempted = vec!["a#0".to_string(), "b#0".to_string()];
        let actions = plan_fallback(&failed, &attempted, |_| true, |_| true);
        assert_eq!(
            actions,
            vec![
                FallbackAction::Duplicate {
                    standby: "b#0".into(),
                    from: "a#0".into()
                },
                FallbackAction::Duplicate {
                    standby: "a#0".into(),
                    from: "b#0".into()
                },
            ]
        );
        // Two primaries naming the same standby: one reroute.
        let failed = vec![
            ("a#0".to_string(), Some("c#0".to_string())),
            ("b#0".to_string(), Some("c#0".to_string())),
            ("d#0".to_string(), Some("gone#0".to_string())),
            ("e#0".to_string(), Some("off#0".to_string())),
            ("f#0".to_string(), None),
        ];
        let attempted = vec!["a#0".into(), "b#0".into(), "d#0".into(), "e#0".into()];
        let actions = plan_fallback(&failed, &attempted, |k| k != "gone#0", |k| k != "off#0");
        assert_eq!(
            actions,
            vec![
                FallbackAction::Reroute {
                    standby: "c#0".into(),
                    from: "a#0".into()
                },
                FallbackAction::Duplicate {
                    standby: "c#0".into(),
                    from: "b#0".into()
                },
                FallbackAction::Missing {
                    standby: "gone#0".into(),
                    from: "d#0".into()
                },
                FallbackAction::SwitchOff {
                    standby: "off#0".into(),
                    from: "e#0".into()
                },
            ]
        );
    }

    #[test]
    fn backfill_plan_caps_expires_skips_overflows() {
        let now = 1_000_000;
        let mk = |id: &str, age: i64, cam: &str| BackfillReview {
            id: id.into(),
            camera: cam.into(),
            start_time: (now - age) as f64,
            labels: vec!["person".into()],
            zones: vec![],
        };
        let mut reviews = vec![mk("old", 45 * 60, "front")]; // exactly 45m: expired
        reviews.push(mk("known", 60, "front"));
        for i in 0..8 {
            reviews.push(mk(
                &format!("r{i}"),
                50 - i,
                if i % 2 == 0 { "front" } else { "yard" },
            ));
        }
        let plan = plan_backfill(&reviews, now, |id| id == "known");
        assert_eq!(plan.expired, 1);
        assert_eq!(plan.skipped, 1);
        assert_eq!(plan.replay.len(), BACKFILL_REPLAY_CAP);
        assert_eq!(plan.overflow, 3);
        assert_eq!(plan.overflow_cameras, vec!["front", "yard"]);
        assert_eq!(plan.watermark, (now - 43) as f64);
        // Fetch window: first run 45m, watermark wins, 6h floor.
        assert_eq!(backfill_fetch_after(0.0, now), (now - 2700) as f64);
        assert_eq!(backfill_fetch_after(999_000.0, now), 999_000.0);
        assert_eq!(
            backfill_fetch_after(1.0, now),
            (now - BACKFILL_FETCH_FLOOR_SECS) as f64
        );
    }

    #[test]
    fn summary_silence_gate_layers() {
        let open = SummarySilence {
            global_enabled: true,
            ..Default::default()
        };
        assert_eq!(summary_silence_drop(&open), None);
        assert_eq!(
            summary_silence_drop(&SummarySilence {
                global_enabled: false,
                ..open
            }),
            Some("global_switch_off")
        );
        assert_eq!(
            summary_silence_drop(&SummarySilence {
                muted_global: true,
                ..open
            }),
            Some("muted_global")
        );
        assert_eq!(
            summary_silence_drop(&SummarySilence {
                quiet_global: true,
                ..open
            }),
            Some("quiet_global")
        );
        // All named cameras muted drops; one unmuted does not.
        assert_eq!(
            summary_silence_drop(&SummarySilence {
                cameras_muted_all: Some(true),
                ..open
            }),
            Some("muted_camera")
        );
        assert_eq!(
            summary_silence_drop(&SummarySilence {
                cameras_muted_all: Some(false),
                ..open
            }),
            None
        );
    }

    #[test]
    fn disconnect_sentinel_tracks_without_alerting() {
        // Alerts off: sentinel tracks down_since, never alerted,
        // so enabling mid-outage still alerts.
        let mut st = DisconnectState::default();
        let grace = 1_000;
        let f = st.observe(false, 2_000, 300, 0, grace, false);
        assert!(!f.alert);
        assert_eq!(st.down_since, 2_000);
        assert!(!st.alerted);
        let f = st.observe(false, 2_400, 300, 0, grace, false);
        assert!(!f.alert);
        // Enable mid-outage: threshold already passed -> alert now.
        let f = st.observe(false, 2_401, 300, 0, grace, true);
        assert!(f.alert);
        assert_eq!(f.down_for_secs, 401);
        // No repeat alert; recovery fires once with duration.
        assert!(!st.observe(false, 2_500, 300, 0, grace, true).alert);
        let f = st.observe(true, 2_600, 300, 0, grace, true);
        assert!(f.recovered);
        assert_eq!(f.down_for_secs, 600);
        assert_eq!(st, DisconnectState::default());
        // Blip shorter than threshold never alerts, next outage
        // must again persist the full threshold (no flap spam).
        st.observe(false, 3_000, 300, 0, grace, true);
        assert!(!st.observe(true, 3_100, 300, 0, grace, true).recovered);
        st.observe(false, 3_200, 300, 0, grace, true);
        assert!(!st.observe(false, 3_499, 300, 0, grace, true).alert);
        assert!(st.observe(false, 3_500, 300, 0, grace, true).alert);
    }

    #[test]
    fn disconnect_grace_and_reminder() {
        // Down during startup grace: start clamped to grace end.
        let mut st = DisconnectState::default();
        let grace = 10_090;
        st.observe(false, 10_010, 300, 600, grace, true);
        assert_eq!(st.down_since, grace);
        assert!(!st.observe(false, grace + 299, 300, 600, grace, true).alert);
        assert!(st.observe(false, grace + 300, 300, 600, grace, true).alert);
        // Reminder every 600s while still down.
        assert!(!st.observe(false, grace + 899, 300, 600, grace, true).remind);
        let f = st.observe(false, grace + 900, 300, 600, grace, true);
        assert!(f.remind);
        assert_eq!(f.down_for_secs, 900);
        // Restored alerted state inside grace: recovery held back
        // until grace passes (restart mid-outage), then fires.
        let mut restored = DisconnectState {
            down_since: 9_000,
            alerted: true,
            last_remind: 9_500,
        };
        assert!(
            !restored
                .observe(true, 10_050, 300, 0, grace, true)
                .recovered
        );
        assert!(restored.alerted);
        let f = restored.observe(true, grace + 1, 300, 0, grace, true);
        assert!(f.recovered);
        assert_eq!(f.down_for_secs, grace + 1 - 9_000);
    }

    #[test]
    fn monitor_scheduler_change_pings_promptly() {
        let mut sched = MonitorScheduler::default();
        let off = MonitorConfig::default();
        assert!(!sched.tick(&off, 1_000));
        let on = MonitorConfig {
            enabled: true,
            url: "https://example.invalid/ping".into(),
            interval_secs: 60,
            ignoressl: false,
        };
        // Config change -> due immediately, then per interval.
        assert!(sched.tick(&on, 1_001));
        assert!(!sched.tick(&on, 1_030));
        assert!(sched.tick(&on, 1_061));
        // Manual ping pushes the next regular one out.
        sched.note_manual_ping(&on, 1_070);
        assert!(!sched.tick(&on, 1_100));
        assert!(sched.tick(&on, 1_130));
        // Enabled without URL never pings; interval 0 -> 60.
        let no_url = MonitorConfig {
            enabled: true,
            url: String::new(),
            interval_secs: 0,
            ignoressl: false,
        };
        assert_eq!(no_url.interval(), 60);
        assert!(!sched.tick(&no_url, 2_000));
    }
}
