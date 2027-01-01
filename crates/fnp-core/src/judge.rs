//! Minimal M1 judgement: pure functions, zero IO (SPEC §4.1/§5.4 R2).
//!
//! Scope is the simple-mode funnel only: detection-level, audio-only,
//! camera exclusion, media presence, `nosnap`, label allow/block,
//! global `min_score`, and the global/camera/instant switch gates
//! (SPEC §1.3). Advanced gates (quiet/mute/cooldown/visit/incident/
//! routing/hourly-cap/genai-hold) land in M2; until then an event
//! those gates would have suppressed is sent, and the internal shadow
//! harness records that as a classified M1-scope difference — never a
//! silent one (SPEC §7).
//!
//! Reason codes are the 41 existing Go codes (AUDIT-GO §1.5) plus the
//! SPEC-registered addition `template_render_failed`. Gate outcomes
//! are recorded for every gate evaluated, in evaluation order, so the
//! ledger can answer "为什么没推" with the intercepting source.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The 41 existing suppression reason codes (AUDIT-GO §1.5), verbatim.
pub const REASON_CODES: [&str; 41] = [
    "detection_only",
    "audio_only",
    "camera_excluded",
    "no_media",
    "notify_once",
    "already_notified_zone",
    "nosnap",
    "quiet_global",
    "zone_blocked",
    "zone_unzoned",
    "label_blocked",
    "label_not_allowed",
    "sublabel_blocked",
    "min_score",
    "license_plate",
    "no_eligible_provider",
    "provider_filter",
    "routing_no_target",
    "channel_switch_off",
    "global_switch_off",
    "camera_switch_off",
    "instant_switch_off",
    "scheduled_switch_off",
    "muted_global",
    "muted_camera",
    "cooldown",
    "visit_merged",
    "incident_merged",
    "hourly_cap",
    "threat_below",
    "threat_above",
    "trigger_no_rule",
    "trigger_duplicate",
    "trigger_event_missing",
    "provider_failed",
    "manual_cancelled",
    "acked_suppressed",
    "signal_cooldown",
    "fallback_duplicate",
    "fallback_missing",
    "backfill_overflow",
];

/// Registered addition (SPEC §3.1): template render failure is
/// ledger-visible; the message still goes out with fallback text.
pub const REASON_TEMPLATE_RENDER_FAILED: &str = "template_render_failed";

pub fn is_known_reason(code: &str) -> bool {
    REASON_CODES.contains(&code) || code == REASON_TEMPLATE_RENDER_FAILED
}

/// Ledger entry kinds (AUDIT-GO §1.5): 13 kinds, verbatim.
pub const LEDGER_KINDS: [&str; 13] = [
    "alert",
    "genai_update",
    "escalation",
    "held",
    "trigger",
    "system",
    "summary",
    "test",
    "action",
    "signal",
    "reremind",
    "silence_recap",
    "redelivery",
];

/// Ledger decisions (AUDIT-GO §1.5): five states, verbatim.
pub const LEDGER_DECISIONS: [&str; 5] = ["sent", "partial", "failed", "suppressed", "held"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GateOutcomeKind {
    Pass,
    Drop,
    Skip,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateOutcome {
    pub gate: String,
    pub outcome: GateOutcomeKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl GateOutcome {
    pub fn pass(gate: &str) -> Self {
        Self {
            gate: gate.into(),
            outcome: GateOutcomeKind::Pass,
            detail: String::new(),
        }
    }
    pub fn drop(gate: &str, detail: impl Into<String>) -> Self {
        Self {
            gate: gate.into(),
            outcome: GateOutcomeKind::Drop,
            detail: detail.into(),
        }
    }
    pub fn skip(gate: &str, detail: impl Into<String>) -> Self {
        Self {
            gate: gate.into(),
            outcome: GateOutcomeKind::Skip,
            detail: detail.into(),
        }
    }
}

/// One detected object inside a review.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Detection {
    /// Frigate event id (snapshot/clip address), may be empty when the
    /// review payload only carries labels.
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub sub_label: String,
    #[serde(default)]
    pub score: Option<f64>,
    #[serde(default)]
    pub zones: Vec<String>,
    #[serde(default)]
    pub has_snapshot: bool,
    #[serde(default)]
    pub has_clip: bool,
    /// False when score/media came only from the reviews payload
    /// (real Frigate reviews carry ids+objects, no score/media);
    /// runtime enrichment via /api/events/{id} sets this true.
    /// Unknown must never be treated as known-good (R2 P0-2).
    #[serde(default)]
    pub media_known: bool,
    #[serde(default)]
    pub license_plate: String,
    #[serde(default)]
    pub license_plate_score: Option<f64>,
    #[serde(default)]
    pub area: Option<f64>,
}

/// A review as the judgement funnel sees it (parsed in fnp-frigate).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReviewEvent {
    pub review_id: String,
    pub camera: String,
    /// `alert` or `detection` (Frigate review severity).
    pub severity: String,
    /// MQTT message type: `new` / `update` / `end` / `genai`.
    pub message_type: String,
    pub detections: Vec<Detection>,
    #[serde(default)]
    pub zones: Vec<String>,
    #[serde(default)]
    pub audio: Vec<String>,
    /// Unix seconds.
    pub start_time: f64,
    #[serde(default)]
    pub end_time: Option<f64>,
    #[serde(default)]
    pub thumb_path: String,
    /// GenAI metadata when present (title/summary/threat/...).
    #[serde(default)]
    pub genai: Option<GenAiMeta>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GenAiMeta {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub threat_level: String,
    #[serde(default)]
    pub confidence: String,
    #[serde(default)]
    pub concerns: String,
    #[serde(default)]
    pub observations: Vec<String>,
}

impl ReviewEvent {
    pub fn labels(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for d in &self.detections {
            if !d.label.is_empty() && !out.contains(&d.label) {
                out.push(d.label.clone());
            }
        }
        out
    }
    pub fn has_snapshot(&self) -> bool {
        self.detections.iter().any(|d| d.has_snapshot) || !self.thumb_path.is_empty()
    }
    pub fn has_clip(&self) -> bool {
        self.detections.iter().any(|d| d.has_clip)
    }
    /// Representative detection for snapshot fetch / template context:
    /// first with a snapshot, else first with an id, else first.
    pub fn representative(&self) -> Option<&Detection> {
        self.detections
            .iter()
            .find(|d| d.has_snapshot && !d.id.is_empty())
            .or_else(|| self.detections.iter().find(|d| !d.id.is_empty()))
            .or_else(|| self.detections.first())
    }
    pub fn is_audio_only(&self) -> bool {
        !self.audio.is_empty() && self.detections.iter().all(|d| d.label.is_empty())
    }
}

/// Config snapshot the minimal funnel reads. Built by the runtime
/// from the effective config + switches; the funnel itself is pure.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct JudgeConfig {
    pub cameras_exclude: Vec<String>,
    pub labels_allow: Vec<String>,
    pub labels_block: Vec<String>,
    pub labels_min_score: f64,
    /// `alerts.general.nosnap == "drop"`.
    pub nosnap_drop: bool,
    /// `alerts.general.audio_only == "drop"`.
    pub audio_only_drop: bool,
    /// `alerts.general.notify_detections`.
    pub notify_detections: bool,
    pub global_enabled: bool,
    /// Which all-kind switch is off (slug), when known: a custom
    /// all switch must not be reported as the master switch.
    pub global_off_detail: String,
    /// AND over instant-kind switches (SPEC §1.3).
    pub instant_enabled: bool,
    /// `camera_<id>` switch state; `None` = no switch row = on.
    pub camera_switch_enabled: Option<bool>,
    // ---- M2 advanced snapshot (advanced.rs judge_full) ----
    pub now_unix: i64,
    pub minute_of_day: i64,
    pub quiet_global: crate::advanced::QuietWindow,
    pub zones_allow: Vec<String>,
    pub zones_block: Vec<String>,
    pub zones_unzoned_drop: bool,
    pub sublabels_allow: Vec<String>,
    pub sublabels_block: Vec<String>,
    pub sublabels_min_score: f64,
    pub plate_enabled: bool,
    pub plate_allow: Vec<String>,
    pub plate_block: Vec<String>,
    pub notify_once: bool,
    pub profiles: Vec<crate::advanced::ProfileCfg>,
    pub routing_rules: Vec<crate::advanced::RoutingRule>,
    pub routing_no_match: String,
    pub trigger_name: String,
    pub trigger_score: f64,
    pub mute_global_until: i64,
    pub mute_global_reason: String,
    pub mute_camera_until: i64,
    pub mute_camera_reason: String,
    /// Standing config mute (`alerts.mute.enabled`, Rust new key):
    /// no expiry, distinct from the timed `mute.json` layers above.
    pub mute_config_global: bool,
    /// This camera is in `alerts.mute.cameras` (standing mute).
    pub mute_config_camera: bool,
    pub cooldown_secs: i64,
    pub camera_cooldown: std::collections::BTreeMap<String, i64>,
    pub visit_merge: String,
    pub incident_enabled: bool,
    pub incident_window_seconds: i64,
    pub incident_labels: Vec<String>,
    pub hourly_cap: i64,
    pub genai_enabled: bool,
    pub genai_wait_timeout_seconds: i64,
    pub silence_recap_enabled: bool,
    /// Test alert: bypass switches/mute/routing/cooldown/cap/merge.
    pub bypass_advanced: bool,
    /// System alert: only the global switch applies.
    pub is_system: bool,
    /// GenAI update: no cooldown/visit occupation.
    pub is_genai_update: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    pub send: bool,
    /// Some/all targets held for GenAI (`send_after_genai`).
    #[serde(default)]
    pub held: bool,
    /// Existing reason code when suppressed; `None` when sending.
    pub reason_code: Option<String>,
    pub gates: Vec<GateOutcome>,
    /// Human detail for the ledger / simple records (no secrets).
    pub detail: String,
    /// Profile keys `provider#index` to dispatch to now. Empty with
    /// `send=true` and no profile snapshot means "all eligible"
    /// (legacy minimal-funnel callers).
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default)]
    pub held_targets: Vec<String>,
    #[serde(default)]
    pub matched_rules: Vec<String>,
    #[serde(default)]
    pub threat: Option<i64>,
    #[serde(default)]
    pub threat_known: bool,
    /// Merged-visit/incident summaries to send alongside.
    #[serde(default)]
    pub flushes: Vec<crate::advanced::SummaryFlush>,
}

fn suppressed(reason: &str, gates: Vec<GateOutcome>, detail: String) -> Decision {
    Decision {
        send: false,
        reason_code: Some(reason.to_string()),
        gates,
        detail,
        ..Decision::default()
    }
}

/// The minimal instant funnel. Gate order follows the Go event-layer
/// filter order for the gates M1 implements (AUDIT-GO §1.3), with the
/// switch gate last like the Go send funnel.
///
/// Label/score semantics follow Go reviews handling: if *any*
/// detection in the review is filtered, the whole review is dropped
/// (`reviewFiltered` break, AUDIT-GO §1.2). This is deliberate parity,
/// recorded in the shadow corpus.
pub fn judge_instant(event: &ReviewEvent, cfg: &JudgeConfig) -> Decision {
    let mut gates: Vec<GateOutcome> = Vec::new();

    // Detection-level reviews are not alerts unless opted in.
    if event.severity == "detection" && !cfg.notify_detections {
        gates.push(GateOutcome::drop(
            "detection_level",
            "severity=detection, notify_detections=false",
        ));
        return suppressed("detection_only", gates, "detection-level review".into());
    }
    gates.push(GateOutcome::pass("detection_level"));

    if event.is_audio_only() && cfg.audio_only_drop {
        gates.push(GateOutcome::drop("audio_only", "audio_only=drop"));
        return suppressed("audio_only", gates, "audio-only review".into());
    }
    gates.push(GateOutcome::pass("audio_only"));

    if cfg.cameras_exclude.iter().any(|c| c == &event.camera) {
        gates.push(GateOutcome::drop(
            "camera_excluded",
            format!("camera {} in frigate.cameras.exclude", event.camera),
        ));
        return suppressed(
            "camera_excluded",
            gates,
            format!("camera {} excluded in advanced settings", event.camera),
        );
    }
    gates.push(GateOutcome::pass("camera_excluded"));

    // Media gate only on known media. Real reviews payloads do not
    // carry has_clip/has_snapshot; enrichment fills them. Unknown
    // media is an explicit skip gate, never a silent pass, and
    // never a fabricated has_clip=true (R2 P0-2).
    let media_known =
        event.detections.iter().any(|d| d.media_known) || !event.thumb_path.is_empty();
    if media_known && !event.has_clip() && !event.has_snapshot() {
        gates.push(GateOutcome::drop("media", "no clip and no snapshot"));
        return suppressed("no_media", gates, "no clip and no snapshot".into());
    }
    if media_known {
        gates.push(GateOutcome::pass("media"));
    } else {
        gates.push(GateOutcome::skip(
            "media",
            "media unknown: reviews payload carries no clip/snapshot flags and enrichment did not confirm",
        ));
    }

    if cfg.nosnap_drop && !event.has_snapshot() {
        // nosnap=drop is an explicit user rule: unknown snapshot
        // cannot prove a snapshot exists, so it drops with the
        // unknown stated, instead of silently sending.
        let detail = if media_known {
            "nosnap=drop, no snapshot"
        } else {
            "nosnap=drop, snapshot unknown (enrichment unavailable)"
        };
        gates.push(GateOutcome::drop("nosnap", detail));
        return suppressed("nosnap", gates, detail.into());
    }
    gates.push(GateOutcome::pass("nosnap"));

    // Label allow/block, any-detection-filtered drops the review.
    for d in &event.detections {
        if d.label.is_empty() {
            continue;
        }
        if cfg.labels_block.iter().any(|l| l == &d.label) {
            gates.push(GateOutcome::drop(
                "label_filter",
                format!("label {} in block list", d.label),
            ));
            return suppressed("label_blocked", gates, format!("label {} blocked", d.label));
        }
        if !cfg.labels_allow.is_empty() && !cfg.labels_allow.iter().any(|l| l == &d.label) {
            gates.push(GateOutcome::drop(
                "label_filter",
                format!("label {} not in allow list", d.label),
            ));
            return suppressed(
                "label_not_allowed",
                gates,
                format!("label {} not in the notify-objects list", d.label),
            );
        }
    }
    gates.push(GateOutcome::pass("label_filter"));

    if cfg.labels_min_score > 0.0 {
        for d in &event.detections {
            if d.label.is_empty() {
                continue;
            }
            // Unknown score must not silently pass a configured
            // min_score (real reviews payloads have no score until
            // enrichment). Fail closed with the reason stated.
            if d.score.is_none() {
                gates.push(GateOutcome::drop(
                    "min_score",
                    format!(
                        "label {} score unknown (enrichment unavailable), min_score {:.2} cannot be verified",
                        d.label, cfg.labels_min_score
                    ),
                ));
                return suppressed(
                    "min_score",
                    gates,
                    "score unknown; min_score cannot be verified (Frigate event lookup failed)"
                        .into(),
                );
            }
            if let Some(score) = d.score {
                if score < cfg.labels_min_score {
                    gates.push(GateOutcome::drop(
                        "min_score",
                        format!(
                            "label {} score {score:.2} < min_score {:.2}",
                            d.label, cfg.labels_min_score
                        ),
                    ));
                    return suppressed(
                        "min_score",
                        gates,
                        format!("score {score:.2} below minimum"),
                    );
                }
            }
        }
    }
    gates.push(GateOutcome::pass("min_score"));

    // Switch gates (SPEC §1.3): global, then camera, then instant AND.
    if !cfg.global_enabled {
        gates.push(GateOutcome::drop("switches", "global switch off"));
        let detail = if cfg.global_off_detail.is_empty() {
            "global switch is off".to_string()
        } else {
            cfg.global_off_detail.clone()
        };
        return suppressed("global_switch_off", gates, detail);
    }
    if cfg.camera_switch_enabled == Some(false) {
        gates.push(GateOutcome::drop(
            "switches",
            format!("camera_{} switch off", event.camera),
        ));
        return suppressed(
            "camera_switch_off",
            gates,
            format!("camera {} switch is off", event.camera),
        );
    }
    if !cfg.instant_enabled {
        gates.push(GateOutcome::drop("switches", "instant gate off"));
        return suppressed(
            "instant_switch_off",
            gates,
            "change notifications are switched off".into(),
        );
    }
    gates.push(GateOutcome::pass("switches"));

    Decision {
        send: true,
        reason_code: None,
        gates,
        detail: String::new(),
        ..Decision::default()
    }
}

/// Scheduled-summary gate: global + scheduled AND (SPEC §1.3).
/// Returns `Some(reason_code)` when suppressed.
pub fn judge_scheduled(global_enabled: bool, scheduled_enabled: bool) -> Option<&'static str> {
    if !global_enabled {
        Some("global_switch_off")
    } else if !scheduled_enabled {
        Some("scheduled_switch_off")
    } else {
        None
    }
}

/// One raw event for summary counting. Counting口径 (SPEC §3.2,
/// approved semantic change vs Go stats digest): raw events before
/// judgement, *including* ones advanced rules suppressed, since the
/// last summary push (first time: past 24h), grouped camera × object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountEvent {
    pub camera: String,
    pub labels: Vec<String>,
    /// Unix seconds (receipt time).
    pub ts: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SummaryCounts {
    /// Number of raw events in the window.
    pub total_events: usize,
    /// (camera, label) -> event count. An event with two labels
    /// counts once in `total_events` and once per label cell.
    pub by_camera_label: BTreeMap<(String, String), usize>,
    pub window_start: i64,
    pub window_end: i64,
}

pub fn summarize(events: &[CountEvent], window_start: i64, window_end: i64) -> SummaryCounts {
    let mut counts = SummaryCounts {
        total_events: 0,
        by_camera_label: BTreeMap::new(),
        window_start,
        window_end,
    };
    for e in events {
        if e.ts <= window_start || e.ts > window_end {
            continue;
        }
        counts.total_events += 1;
        if e.labels.is_empty() {
            *counts
                .by_camera_label
                .entry((e.camera.clone(), String::new()))
                .or_default() += 1;
        }
        for label in &e.labels {
            *counts
                .by_camera_label
                .entry((e.camera.clone(), label.clone()))
                .or_default() += 1;
        }
    }
    counts
}

/// Local wall-clock snapshot for schedule decisions (runtime fills
/// from the system timezone; core stays pure).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalNow {
    /// Days since unix epoch in local time (date identity).
    pub date_days: i64,
    /// 1 = Monday .. 7 = Sunday (MAPPING §2.6).
    pub weekday: i64,
    pub minute_of_day: i64,
    pub unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SummaryTask {
    pub id: String,
    pub enabled: bool,
    /// "HH:MM" list.
    pub times: Vec<String>,
    /// daily | weekday | weekend | custom
    pub repeat_type: String,
    pub weekdays: Vec<i64>,
    pub content_counts: bool,
    pub content_snapshots: bool,
    pub content_heartbeat: bool,
    /// (provider, index); empty = all enabled profiles.
    pub targets: Vec<(String, i64)>,
    pub simple_managed: bool,
}

pub fn parse_hhmm(s: &str) -> Option<i64> {
    let (h, m) = s.split_once(':')?;
    let h: i64 = h.parse().ok()?;
    let m: i64 = m.parse().ok()?;
    if (0..24).contains(&h) && (0..60).contains(&m) {
        Some(h * 60 + m)
    } else {
        None
    }
}

pub fn repeat_matches(task: &SummaryTask, weekday: i64) -> bool {
    match task.repeat_type.as_str() {
        "weekday" => (1..=5).contains(&weekday),
        "weekend" => weekday == 6 || weekday == 7,
        "custom" => task.weekdays.contains(&weekday),
        _ => true, // daily and unknown values behave as daily
    }
}

/// Slot identity for one scheduled firing: `<date_days>@<HH:MM>`.
/// Persisted last-fired slots make restarts not re-fire (improvement
/// over Go in-memory last-fired, SPEC §3.2).
pub fn slot_key(date_days: i64, time: &str) -> String {
    format!("{date_days}@{time}")
}

/// Tasks due at `now`: enabled, repeat matches today, a configured
/// time is at or before now, and that slot has not fired. Catch-up
/// within the same local day fires once (process was down at 08:00,
/// starts 09:00 -> fires); yesterday's missed slots never fire.
pub fn due_slots(task: &SummaryTask, now: &LocalNow, fired_slots: &[String]) -> Vec<String> {
    if !task.enabled || !repeat_matches(task, now.weekday) {
        return Vec::new();
    }
    let mut due = Vec::new();
    let mut seen_times: Vec<&str> = Vec::new();
    for time in &task.times {
        if seen_times.contains(&time.as_str()) {
            continue; // duplicate configured times fire once
        }
        seen_times.push(time.as_str());
        let Some(minute) = parse_hhmm(time) else {
            continue;
        };
        if minute <= now.minute_of_day {
            let key = slot_key(now.date_days, time);
            if !fired_slots.contains(&key) {
                due.push(key);
            }
        }
    }
    due
}

/// Whether a scheduled summary actually sends: heartbeat tasks send
/// even with zero events (legacy digest behaviour, MAPPING §2.6);
/// otherwise zero events means no push.
pub fn summary_should_send(total_events: usize, heartbeat: bool) -> bool {
    total_events > 0 || heartbeat
}

/// Intercepting-source classification for simple records
/// (SPEC §1.1: global quiet / per-profile quiet / mute are three
/// distinct sources and must not collapse into "filtered").
pub fn reason_source(reason_code: &str, detail: &str) -> &'static str {
    match reason_code {
        "quiet_global" => "global_quiet",
        "muted_global" | "muted_camera" => "mute",
        "provider_filter" if detail.contains("quiet") => "per_profile_quiet",
        "global_switch_off"
        | "camera_switch_off"
        | "instant_switch_off"
        | "scheduled_switch_off"
        | "channel_switch_off" => "switch",
        "camera_excluded" => "advanced_exclude",
        "label_blocked" | "label_not_allowed" | "sublabel_blocked" | "zone_blocked"
        | "zone_unzoned" | "min_score" | "license_plate" | "provider_filter"
        | "routing_no_target" | "threat_below" | "threat_above" => "advanced_rule",
        "cooldown" | "visit_merged" | "incident_merged" | "hourly_cap" => "advanced_merge",
        "provider_failed" | "no_eligible_provider" | "fallback_missing" | "fallback_duplicate" => {
            "channel"
        }
        "template_render_failed" => "template",
        "malformed_review" => "filter",
        _ => "filter",
    }
}

/// Plain-language reason text (zh, en) for simple records.
///
/// SPEC §1.1 vs §1.4 ruling (R3 fix): §1.4 is the controlling
/// vocabulary rule — its sole exceptions are the fixed banner
/// sentence and the read-only phrasing family. §1.1's example
/// sentence is illustrative, not a third exception, so these
/// strings name the intercepting source in plain words (global
/// quiet time / per-channel quiet time / temporary off switch)
/// without using any advanced-concept word. The web vocabulary
/// audit scans this table too; a banned word here fails CI.
pub fn reason_text(reason_code: &str) -> (&'static str, &'static str) {
    reason_text_for(reason_code, "")
}

/// Source-aware variant: `provider_filter` covers both a channel's
/// own quiet time and its other advanced settings, and simple
/// records must say which one intercepted (SPEC §1.1 three sources).
pub fn reason_text_for(reason_code: &str, detail: &str) -> (&'static str, &'static str) {
    if reason_code == "provider_filter" && detail.contains("quiet") {
        return (
            "这个渠道在高级模式设了安静时段，这段时间不发",
            "This channel has a quiet time set in Advanced mode, so nothing was sent",
        );
    }
    match reason_code {
        "detection_only" => (
            "只是检测到动静，没有达到提醒级别",
            "Detection only, below alert level",
        ),
        "audio_only" => ("只有声音，没有画面变动", "Audio only, no visual change"),
        "camera_excluded" => (
            "这台摄像头在高级模式被排除，所以不提醒",
            "This camera is excluded in Advanced mode, so no alert was sent",
        ),
        "no_media" => ("没有截图也没有片段", "No snapshot or clip available"),
        "notify_once" => (
            "同一件事只提醒一次，之前已经提醒过",
            "Already notified for this event",
        ),
        "already_notified_zone" => ("这个区域已经提醒过", "Already notified for this zone"),
        "nosnap" => (
            "没有截图，高级模式里设了没截图就不推",
            "No snapshot, and Advanced mode is set to not push without one",
        ),
        "quiet_global" => (
            "安静时段到了，高级模式里设了这段时间不提醒",
            "It is the quiet time set in Advanced mode, so no alert was sent",
        ),
        "zone_blocked" => (
            "变动不在高级模式里选定的区域内",
            "The movement was outside the areas picked in Advanced mode",
        ),
        "zone_unzoned" => (
            "变动不在任何已划定的区域内",
            "The movement was not inside any marked area",
        ),
        "label_blocked" => (
            "这个对象在高级模式被屏蔽",
            "This object type is blocked in Advanced mode",
        ),
        "label_not_allowed" => (
            "不在你选择的通知对象里",
            "Not in your selected notify objects",
        ),
        "sublabel_blocked" => (
            "这个具体对象在高级模式被屏蔽",
            "This specific object is blocked in Advanced mode",
        ),
        "min_score" => ("识别把握太低", "Recognition confidence too low"),
        "license_plate" => (
            "车牌在高级模式里被单独设置，这次没有提醒",
            "The licence plate has its own setting in Advanced mode, so no alert was sent",
        ),
        "no_eligible_provider" => ("没有可用的通知渠道", "No notification channel available"),
        "provider_filter" => (
            "这个渠道在高级模式有单独设置，这次没有发",
            "This channel has its own settings in Advanced mode, so nothing was sent",
        ),
        "routing_no_target" => (
            "高级模式没有给它安排要发到哪个渠道",
            "Advanced mode gave it no channel to send to",
        ),
        "channel_switch_off" => (
            "这个渠道的开关在高级模式关着",
            "This channel switch is off in Advanced mode",
        ),
        "global_switch_off" => (
            "总开关在高级模式关着，所以没有发",
            "The master switch is off in Advanced mode, so nothing was sent",
        ),
        "camera_switch_off" => ("这台摄像头的开关关着", "This camera switch is off"),
        "instant_switch_off" => ("变动通知开关关着", "Movement alerts are switched off"),
        "scheduled_switch_off" => (
            "定时总开关在高级模式关着",
            "The scheduled master switch is off in Advanced mode",
        ),
        "muted_global" => (
            "提醒被临时关掉了，高级模式里关了全部提醒",
            "Alerts are temporarily turned off for everything in Advanced mode",
        ),
        "muted_camera" => (
            "这台摄像头的提醒被临时关掉了",
            "Alerts for this camera are temporarily turned off",
        ),
        "cooldown" => (
            "刚推过不久，高级模式里设了两次提醒要隔一会儿",
            "An alert was sent recently, and Advanced mode spaces alerts out",
        ),
        "visit_merged" => ("和上一条变动一起汇总了", "Grouped with the previous change"),
        "incident_merged" => (
            "和其它摄像头的同一变动一起汇总了",
            "Grouped with the same change on another camera",
        ),
        "hourly_cap" => (
            "这一小时推得太多了，到了高级模式里设的上限",
            "Too many alerts this hour; the limit set in Advanced mode was reached",
        ),
        "threat_below" => (
            "重要程度没达到高级模式里设的门槛",
            "It did not reach the importance level set in Advanced mode",
        ),
        "threat_above" => (
            "重要程度超过高级模式里设的门槛，改用别的处理方式了",
            "It passed the importance level set in Advanced mode and was handled another way",
        ),
        "trigger_no_rule" => (
            "高级模式没有给这类变动安排提醒",
            "Advanced mode has no alert set up for this kind of change",
        ),
        "trigger_duplicate" => (
            "这类变动刚刚已经提醒过",
            "This kind of change was just alerted",
        ),
        "trigger_event_missing" => (
            "找不到这次变动的记录",
            "The record for this change could not be found",
        ),
        "provider_failed" => ("渠道发送失败", "Channel delivery failed"),
        "manual_cancelled" => ("被手动取消", "Cancelled manually"),
        "acked_suppressed" => ("已经确认过，不再提醒", "Already acknowledged"),
        "signal_cooldown" => (
            "这类提醒刚刚发过，先隔一会儿",
            "This kind of alert was just sent, so it is spaced out",
        ),
        "fallback_duplicate" => ("备用渠道已经发过", "The backup channel already sent it"),
        "fallback_missing" => ("备用渠道不存在", "The backup channel does not exist"),
        "backfill_overflow" => (
            "断开期间变动太多，只汇总了一条",
            "Too many changes while disconnected; summarised into one",
        ),
        "template_render_failed" => (
            "消息样子没套上，已用默认文案发送",
            "The message layout did not apply; sent with the default wording",
        ),
        _ => ("没有推送", "Not pushed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(camera: &str, labels: &[&str]) -> ReviewEvent {
        ReviewEvent {
            review_id: "r1".into(),
            camera: camera.into(),
            severity: "alert".into(),
            message_type: "new".into(),
            detections: labels
                .iter()
                .enumerate()
                .map(|(i, l)| Detection {
                    id: format!("e{i}"),
                    label: l.to_string(),
                    score: Some(0.9),
                    has_snapshot: true,
                    has_clip: true,
                    media_known: true,
                    ..Default::default()
                })
                .collect(),
            start_time: 1_735_689_600.0,
            ..Default::default()
        }
    }

    fn cfg() -> JudgeConfig {
        JudgeConfig {
            labels_allow: vec!["person".into(), "car".into()],
            global_enabled: true,
            instant_enabled: true,
            ..Default::default()
        }
    }

    #[test]
    fn reason_table_is_41_plus_template() {
        assert_eq!(REASON_CODES.len(), 41);
        assert!(is_known_reason("template_render_failed"));
        assert!(!is_known_reason("made_up_code"));
        // Simple-surface vocabulary (SPEC §1.4): no advanced-concept
        // words in either language, banner exception not used here.
        const BANNED_ZH: &[&str] = &[
            "静默", "合并", "路由", "拓扑", "预演", "改道", "补推", "心跳", "威胁", "账本", "MQTT",
        ];
        const BANNED_EN: &[&str] = &[
            "mute",
            "quiet hours",
            "routing",
            "topology",
            "replay",
            "fallback",
            "heartbeat",
            "threat",
            "ledger",
            "mqtt",
            "merged",
        ];
        for code in REASON_CODES.iter().chain(["template_render_failed"].iter()) {
            let (zh, en) = reason_text(code);
            assert!(!zh.is_empty() && !en.is_empty(), "{code}");
            for w in BANNED_ZH {
                assert!(!zh.contains(w), "{code} zh contains banned {w}: {zh}");
            }
            let en_l = en.to_lowercase();
            for w in BANNED_EN {
                assert!(!en_l.contains(w), "{code} en contains banned {w}: {en}");
            }
        }
        // The three quiet/mute sources stay distinguishable in words.
        let (global, _) = reason_text("quiet_global");
        let (per_channel, _) = reason_text_for("provider_filter", "quiet hours 23:00-07:00");
        let (muted, _) = reason_text("muted_global");
        assert_ne!(global, per_channel);
        assert_ne!(global, muted);
        assert_ne!(per_channel, muted);
    }

    #[test]
    fn sends_person_and_records_all_gates() {
        let d = judge_instant(&event("front", &["person"]), &cfg());
        assert!(d.send, "{d:?}");
        assert_eq!(d.gates.len(), 8);
        assert!(d.gates.iter().all(|g| g.outcome == GateOutcomeKind::Pass));
    }

    #[test]
    fn label_not_allowed_and_any_detection_drops_review() {
        // Go parity: one filtered detection drops the whole review.
        let d = judge_instant(&event("front", &["person", "dog"]), &cfg());
        assert!(!d.send);
        assert_eq!(d.reason_code.as_deref(), Some("label_not_allowed"));
        let mut c = cfg();
        c.labels_block = vec!["person".into()];
        let d = judge_instant(&event("front", &["person"]), &c);
        assert_eq!(d.reason_code.as_deref(), Some("label_blocked"));
        // Empty allow = all labels allowed (Go semantics).
        let mut c = cfg();
        c.labels_allow.clear();
        assert!(judge_instant(&event("front", &["dog"]), &c).send);
    }

    #[test]
    fn exclude_switches_and_detection_gates() {
        let mut c = cfg();
        c.cameras_exclude = vec!["front".into()];
        assert_eq!(
            judge_instant(&event("front", &["person"]), &c)
                .reason_code
                .as_deref(),
            Some("camera_excluded")
        );
        let mut c = cfg();
        c.instant_enabled = false;
        assert_eq!(
            judge_instant(&event("front", &["person"]), &c)
                .reason_code
                .as_deref(),
            Some("instant_switch_off")
        );
        let mut c = cfg();
        c.camera_switch_enabled = Some(false);
        assert_eq!(
            judge_instant(&event("front", &["person"]), &c)
                .reason_code
                .as_deref(),
            Some("camera_switch_off")
        );
        let mut c = cfg();
        c.global_enabled = false;
        c.instant_enabled = false;
        // Global is named first: simple UI must say 总开关, not 变动开关.
        assert_eq!(
            judge_instant(&event("front", &["person"]), &c)
                .reason_code
                .as_deref(),
            Some("global_switch_off")
        );
        let mut e = event("front", &["person"]);
        e.severity = "detection".into();
        assert_eq!(
            judge_instant(&e, &cfg()).reason_code.as_deref(),
            Some("detection_only")
        );
        let mut c = cfg();
        c.notify_detections = true;
        assert!(judge_instant(&e, &c).send);
    }

    #[test]
    fn media_nosnap_audio_min_score() {
        let mut e = event("front", &["person"]);
        e.detections[0].has_snapshot = false;
        e.detections[0].has_clip = false;
        assert_eq!(
            judge_instant(&e, &cfg()).reason_code.as_deref(),
            Some("no_media")
        );
        e.detections[0].has_clip = true;
        let mut c = cfg();
        c.nosnap_drop = true;
        assert_eq!(judge_instant(&e, &c).reason_code.as_deref(), Some("nosnap"));
        let mut e = event("front", &[]);
        e.audio = vec!["speech".into()];
        e.detections.push(Detection {
            has_snapshot: true,
            ..Default::default()
        });
        let mut c = cfg();
        c.audio_only_drop = true;
        assert_eq!(
            judge_instant(&e, &c).reason_code.as_deref(),
            Some("audio_only")
        );
        let mut c = cfg();
        c.labels_min_score = 0.95;
        assert_eq!(
            judge_instant(&event("front", &["person"]), &c)
                .reason_code
                .as_deref(),
            Some("min_score")
        );
    }

    #[test]
    fn summary_counts_include_blocked_and_group() {
        let events = vec![
            CountEvent {
                camera: "front".into(),
                labels: vec!["person".into()],
                ts: 100,
            },
            CountEvent {
                camera: "front".into(),
                labels: vec!["person".into(), "car".into()],
                ts: 200,
            },
            CountEvent {
                camera: "back".into(),
                labels: vec!["cat".into()],
                ts: 300,
            },
            CountEvent {
                camera: "back".into(),
                labels: vec!["cat".into()],
                ts: 50, // outside window
            },
        ];
        let counts = summarize(&events, 99, 300);
        assert_eq!(counts.total_events, 3);
        assert_eq!(
            counts.by_camera_label[&("front".into(), "person".into())],
            2
        );
        assert_eq!(counts.by_camera_label[&("front".into(), "car".into())], 1);
        assert!(summary_should_send(0, true));
        assert!(!summary_should_send(0, false));
    }

    #[test]
    fn due_slots_repeat_catchup_and_no_refire() {
        let task = SummaryTask {
            id: "simple-digest".into(),
            enabled: true,
            times: vec!["08:00".into(), "20:00".into()],
            repeat_type: "weekday".into(),
            weekdays: vec![],
            content_counts: true,
            content_snapshots: false,
            content_heartbeat: true,
            targets: vec![],
            simple_managed: true,
        };
        let monday_9 = LocalNow {
            date_days: 20000,
            weekday: 1,
            minute_of_day: 9 * 60,
            unix: 0,
        };
        assert_eq!(due_slots(&task, &monday_9, &[]), vec!["20000@08:00"]);
        assert!(due_slots(&task, &monday_9, &["20000@08:00".into()]).is_empty());
        let saturday = LocalNow {
            weekday: 6,
            ..monday_9
        };
        assert!(due_slots(&task, &saturday, &[]).is_empty());
        let mut off = task.clone();
        off.enabled = false;
        assert!(due_slots(&off, &monday_9, &[]).is_empty());
    }

    #[test]
    fn unknown_score_fails_closed_and_unknown_media_is_skip_gate() {
        // Real Frigate reviews shape: ids+objects, no score/media.
        let mut e = event("front", &["person"]);
        e.detections[0].score = None;
        e.detections[0].has_clip = false;
        e.detections[0].has_snapshot = false;
        e.detections[0].media_known = false;
        let mut c = cfg();
        c.labels_min_score = 0.9;
        let d = judge_instant(&e, &c);
        assert_eq!(d.reason_code.as_deref(), Some("min_score"));
        assert!(d.detail.contains("unknown"), "{}", d.detail);
        // Without min_score, unknown media sends but gate is skip,
        // not a fabricated pass.
        let d = judge_instant(&e, &cfg());
        assert!(d.send, "{d:?}");
        assert!(
            d.gates
                .iter()
                .any(|g| g.gate == "media" && g.outcome == GateOutcomeKind::Skip)
        );
        // Known no-media still drops.
        e.detections[0].media_known = true;
        assert_eq!(
            judge_instant(&e, &cfg()).reason_code.as_deref(),
            Some("no_media")
        );
        // nosnap=drop with unknown snapshot drops explicitly.
        e.detections[0].media_known = false;
        let mut c = cfg();
        c.nosnap_drop = true;
        let d = judge_instant(&e, &c);
        assert_eq!(d.reason_code.as_deref(), Some("nosnap"));
        assert!(d.detail.contains("unknown"));
    }

    #[test]
    fn due_slots_dedupes_duplicate_times() {
        let task = SummaryTask {
            id: "t".into(),
            enabled: true,
            times: vec!["08:00".into(), "08:00".into(), "09:00".into()],
            repeat_type: "daily".into(),
            weekdays: vec![],
            content_counts: true,
            content_snapshots: false,
            content_heartbeat: true,
            targets: vec![],
            simple_managed: true,
        };
        let now = LocalNow {
            date_days: 20000,
            weekday: 1,
            minute_of_day: 10 * 60,
            unix: 0,
        };
        assert_eq!(
            due_slots(&task, &now, &[]),
            vec!["20000@08:00", "20000@09:00"]
        );
    }

    #[test]
    fn quiet_mute_sources_are_distinct() {
        assert_eq!(reason_source("quiet_global", ""), "global_quiet");
        assert_eq!(reason_source("muted_camera", "夜间静默"), "mute");
        assert_eq!(
            reason_source("provider_filter", "quiet hours 23:00-07:00"),
            "per_profile_quiet"
        );
    }
}
