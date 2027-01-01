//! M2 advanced judgement (SPEC §2.2/§3.1/§5.2, AUDIT-GO §1.3-§1.5).
//!
//! Pure functions only: event + config snapshot + state snapshot ->
//! decision + gate chain. The same entry point serves live dispatch,
//!改参预演 replay (runtime rebuilds events from ledger rows) and the
//! internal shadow harness, so预演 can never drift from实发.
//!
//! Gate order is the Go order verbatim: event-layer filters first
//! (detection/audio/exclude/media/nosnap/quiet/zone/label/score/
//! sublabel/plate/dedupe), then the send funnel
//! provider_filter, routing, switches, mute, incident_group,
//! cooldown, visit_merge, hourly_cap, genai_hold, delivery, tail.
//! Reason codes are the 41 existing codes.

use crate::judge::{Decision, GateOutcome, JudgeConfig, ReviewEvent};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Quiet window in local minutes-of-day; `start == end` = disabled,
/// `start > end` wraps midnight (Go quiet hours semantics).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuietWindow {
    pub start: Option<i64>,
    pub end: Option<i64>,
}

impl QuietWindow {
    pub fn new(start: Option<i64>, end: Option<i64>) -> Self {
        Self { start, end }
    }
    pub fn is_set(&self) -> bool {
        matches!((self.start, self.end), (Some(s), Some(e)) if s != e)
    }
    pub fn in_quiet(&self, minute_of_day: i64) -> bool {
        let (Some(start), Some(end)) = (self.start, self.end) else {
            return false;
        };
        if start == end {
            return false;
        }
        if start < end {
            minute_of_day >= start && minute_of_day < end
        } else {
            minute_of_day >= start || minute_of_day < end
        }
    }
}

/// One channel profile as the funnel sees it (`provider#index`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileCfg {
    pub provider: String,
    pub index: usize,
    pub enabled: bool,
    /// Channel switch (`provider#index` target) AND result.
    pub channel_enabled: bool,
    pub filter_cameras: Vec<String>,
    pub filter_zones: Vec<String>,
    pub filter_labels: Vec<String>,
    pub filter_sublabels: Vec<String>,
    /// Per-label minimum score (`filters.min_score` map).
    pub filter_min_score: BTreeMap<String, f64>,
    pub filter_quiet: QuietWindow,
    pub send_after_genai: bool,
    /// Fallback standby `provider#index`, when configured.
    pub fallback: Option<(String, i64)>,
}

impl ProfileCfg {
    pub fn key(&self) -> String {
        format!("{}#{}", self.provider, self.index)
    }
    /// `Some((reason_code, detail))` when this profile is filtered
    /// out. Quiet detail keeps the `quiet` marker so the ledger can
    /// distinguish per-profile quiet from other provider filters
    /// (SPEC §1.1 three silence sources).
    pub fn exclusion(
        &self,
        event: &ReviewEvent,
        minute_of_day: i64,
    ) -> Option<(&'static str, String)> {
        if !self.channel_enabled {
            return Some((
                "channel_switch_off",
                format!("{} channel switch is off", self.key()),
            ));
        }
        if !self.filter_cameras.is_empty()
            && !self.filter_cameras.iter().any(|c| c == &event.camera)
        {
            return Some((
                "provider_filter",
                format!(
                    "{} filter: camera {} not in allow list",
                    self.key(),
                    event.camera
                ),
            ));
        }
        let labels = event.labels();
        if !self.filter_labels.is_empty() && !labels.iter().any(|l| self.filter_labels.contains(l))
        {
            return Some((
                "provider_filter",
                format!("{} filter: label not in allow list", self.key()),
            ));
        }
        let zones = event_zones(event);
        if !self.filter_zones.is_empty() && !zones.iter().any(|z| self.filter_zones.contains(z)) {
            return Some((
                "provider_filter",
                format!("{} filter: zone not in allow list", self.key()),
            ));
        }
        let sublabels: Vec<&str> = event
            .detections
            .iter()
            .map(|d| d.sub_label.as_str())
            .filter(|s| !s.is_empty())
            .collect();
        if !self.filter_sublabels.is_empty()
            && !sublabels
                .iter()
                .any(|s| self.filter_sublabels.iter().any(|a| a == s))
        {
            return Some((
                "provider_filter",
                format!("{} filter: sublabel not in allow list", self.key()),
            ));
        }
        for d in &event.detections {
            if let Some(min) = self.filter_min_score.get(&d.label) {
                match d.score {
                    Some(score) if score >= *min => {}
                    Some(score) => {
                        return Some((
                            "provider_filter",
                            format!(
                                "{} filter: label {} score {score:.2} < min_score {min:.2}",
                                self.key(),
                                d.label
                            ),
                        ));
                    }
                    None => {
                        return Some((
                            "provider_filter",
                            format!(
                                "{} filter: label {} score unknown, min_score {min:.2} cannot be verified",
                                self.key(),
                                d.label
                            ),
                        ));
                    }
                }
            }
        }
        if self.filter_quiet.in_quiet(minute_of_day) {
            return Some((
                "provider_filter",
                format!(
                    "{} filter: quiet hours {:02}:{:02}-{:02}:{:02}",
                    self.key(),
                    self.filter_quiet.start.unwrap_or(0) / 60,
                    self.filter_quiet.start.unwrap_or(0) % 60,
                    self.filter_quiet.end.unwrap_or(0) / 60,
                    self.filter_quiet.end.unwrap_or(0) % 60
                ),
            ));
        }
        None
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RoutingRule {
    pub name: String,
    pub enabled: bool,
    pub cameras: Vec<String>,
    pub labels: Vec<String>,
    pub zones: Vec<String>,
    pub sublabels: Vec<String>,
    /// `None`/negative = unbounded (Go `-1` sentinel).
    pub min_threat: Option<i64>,
    pub max_threat: Option<i64>,
    pub triggers: Vec<String>,
    pub min_trigger_score: f64,
    /// `(provider, index)`; index -1 = every profile of provider.
    pub targets: Vec<(String, i64)>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EscalationRule {
    pub min_threat: i64,
    pub targets: Vec<(String, i64)>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClassificationRule {
    pub camera: String,
    pub model: String,
    pub states: Vec<String>,
    pub cooldown_seconds: i64,
    pub targets: Vec<(String, i64)>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioRule {
    pub camera: String,
    pub types: Vec<String>,
    pub cooldown_seconds: i64,
    pub targets: Vec<(String, i64)>,
}

/// Threat level 0=Normal 1=Suspicious 2=Critical. `None` = unknown
/// (no GenAI metadata yet); routing treats unknown as 0 but records
/// `threat_known=false` (AUDIT-GO §1.3).
pub fn threat_of(event: &ReviewEvent) -> Option<i64> {
    let genai = event.genai.as_ref()?;
    parse_threat(&genai.threat_level)
}

pub fn parse_threat(raw: &str) -> Option<i64> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" => None,
        "normal" | "low" | "0" => Some(0),
        "suspicious" | "medium" | "1" => Some(1),
        "critical" | "high" | "2" => Some(2),
        other => other.parse::<i64>().ok().map(|n| n.clamp(0, 2)),
    }
}

pub fn threat_name(level: i64) -> &'static str {
    match level {
        1 => "Suspicious",
        2 => "Critical",
        _ => "Normal",
    }
}

pub fn event_zones(event: &ReviewEvent) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for z in event
        .zones
        .iter()
        .chain(event.detections.iter().flat_map(|d| d.zones.iter()))
    {
        if !z.is_empty() && !out.contains(z) {
            out.push(z.clone());
        }
    }
    out
}

/// Effective visit-merge window seconds. Unset config: fresh
/// installs get balanced (300s), legacy configs that already set a
/// cooldown keep merge off (upgrade contract, AUDIT-GO §1.4).
pub fn visit_window_seconds(mode: &str, cooldown_secs: i64) -> i64 {
    match mode {
        "quiet" => 600,
        "balanced" => 300,
        "sensitive" => 120,
        "off" => 0,
        "" if cooldown_secs > 0 => 0,
        "" => 300,
        _ => 300,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VisitBucket {
    pub camera: String,
    pub label: String,
    pub first_ts: i64,
    pub last_ts: i64,
    /// Events folded into this visit, including the first (sent) one.
    pub count: usize,
    pub review_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct IncidentBucket {
    pub label: String,
    pub first_ts: i64,
    pub last_ts: i64,
    /// Camera path in arrival order, no repeats (A->B, second A is
    /// not folded and belongs to visit merge instead).
    pub cameras: Vec<String>,
    pub count: usize,
    pub review_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotifiedRecord {
    pub ts: i64,
    pub zones: Vec<String>,
    pub labels: Vec<String>,
}

/// A held GenAI-waiting dispatch (`send_after_genai` profiles).
/// Persisted so a restart still releases on GenAI arrival/timeout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeldEntry {
    pub review_id: String,
    pub parent_ledger_id: String,
    pub event: ReviewEvent,
    /// Held profile keys `provider#index`.
    pub targets: Vec<String>,
    pub held_since: i64,
    pub deadline: i64,
}

/// Silence-recap accumulation (events blocked by mute/quiet).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecapBucket {
    pub count: usize,
    pub max_threat: Option<i64>,
    pub cameras: Vec<String>,
    pub labels: Vec<String>,
    pub first_ts: i64,
    pub last_ts: i64,
    pub reasons: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReremindChain {
    pub review_id: String,
    pub camera: String,
    pub label: String,
    pub title: String,
    pub targets: Vec<String>,
    pub started_ts: i64,
    pub last_ts: i64,
    pub sent: usize,
}

/// A merged-visit / incident / recap summary the runtime must send
/// (kind=summary / silence_recap ledger rows).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SummaryFlush {
    /// `visit` | `incident` | `silence_recap`
    pub kind: String,
    pub camera: String,
    pub cameras: Vec<String>,
    pub label: String,
    pub labels: Vec<String>,
    pub count: usize,
    pub first_ts: i64,
    pub last_ts: i64,
    pub review_ids: Vec<String>,
    pub max_threat: Option<i64>,
}

/// Persisted judgement state (fnp-store `judge_state.json`, 0600).
/// Go kept visit/incident/cooldown in memory (restart forgot);
/// persisting is the SPEC §3.1 improvement and keeps replay honest.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct JudgeState {
    /// Cooldown last-dispatch: key `""` global, camera id per-camera.
    pub cooldown_last: BTreeMap<String, i64>,
    pub visit: BTreeMap<String, VisitBucket>,
    pub incident: BTreeMap<String, IncidentBucket>,
    /// Rolling-hour dispatch timestamps (hourly cap).
    pub dispatched: Vec<i64>,
    /// review_id -> notified record (notify_once / zone dedupe, 1h).
    pub notified: BTreeMap<String, NotifiedRecord>,
    /// Signal rule key -> last fired ts.
    pub signal_last: BTreeMap<String, i64>,
    /// Classification model state last seen: `camera/model` -> state.
    pub classification_state: BTreeMap<String, String>,
    /// Audio type ON state: `camera/type` -> on.
    pub audio_on: BTreeMap<String, bool>,
    /// Current Frigate profile name (`none` when unset).
    pub frigate_profile: String,
    pub held: Vec<HeldEntry>,
    pub recap: RecapBucket,
    /// review_id -> ack ts (7d retention applied by runtime prune).
    pub acked: BTreeMap<String, i64>,
    /// `review_id#rule_index` escalation claims (once per pair).
    pub escalation_claimed: Vec<String>,
    pub reremind: Vec<ReremindChain>,
    /// Reremind global rolling-hour send timestamps (hard cap 6).
    pub reremind_sent: Vec<i64>,
    /// Recent audio transcriptions (digest prompt input, capped).
    pub transcriptions: Vec<String>,
}

impl JudgeState {
    /// Drop expired dedupe/cooldown bookkeeping. Visit/incident
    /// buckets are flushed by the runtime before pruning here.
    pub fn prune(&mut self, now: i64) {
        self.notified.retain(|_, r| now - r.ts < 3600);
        self.dispatched.retain(|ts| now - *ts < 3600);
        self.reremind_sent.retain(|ts| now - *ts < 3600);
        self.acked.retain(|_, ts| now - *ts < 7 * 86400);
        if self.escalation_claimed.len() > 512 {
            let excess = self.escalation_claimed.len() - 512;
            self.escalation_claimed.drain(..excess);
        }
    }

    /// Visit buckets whose quiet window expired with folded events
    /// waiting for their summary. Removes and returns them.
    pub fn due_visit_flushes(&mut self, now: i64, window_secs: i64) -> Vec<SummaryFlush> {
        if window_secs <= 0 {
            return Vec::new();
        }
        let keys: Vec<String> = self
            .visit
            .iter()
            .filter(|(_, b)| b.count > 1 && now - b.last_ts >= window_secs)
            .map(|(k, _)| k.clone())
            .collect();
        keys.into_iter()
            .filter_map(|k| self.visit.remove(&k))
            .map(|b| SummaryFlush {
                kind: "visit".into(),
                camera: b.camera.clone(),
                cameras: vec![b.camera],
                label: b.label.clone(),
                labels: vec![b.label],
                count: b.count,
                first_ts: b.first_ts,
                last_ts: b.last_ts,
                review_ids: b.review_ids,
                max_threat: None,
            })
            .collect()
    }

    /// Incident buckets past their window with folded repeats.
    pub fn due_incident_flushes(&mut self, now: i64, window_secs: i64) -> Vec<SummaryFlush> {
        if window_secs <= 0 {
            return Vec::new();
        }
        let keys: Vec<String> = self
            .incident
            .iter()
            .filter(|(_, b)| b.count > 1 && now - b.last_ts >= window_secs)
            .map(|(k, _)| k.clone())
            .collect();
        keys.into_iter()
            .filter_map(|k| self.incident.remove(&k))
            .map(|b| SummaryFlush {
                kind: "incident".into(),
                camera: b.cameras.first().cloned().unwrap_or_default(),
                cameras: b.cameras,
                label: b.label.clone(),
                labels: vec![b.label],
                count: b.count,
                first_ts: b.first_ts,
                last_ts: b.last_ts,
                review_ids: b.review_ids,
                max_threat: None,
            })
            .collect()
    }

    fn note_recap(&mut self, event: &ReviewEvent, reason: &str, now: i64) {
        let recap = &mut self.recap;
        if recap.count == 0 {
            recap.first_ts = now;
        }
        recap.count += 1;
        recap.last_ts = now;
        if let Some(t) = threat_of(event) {
            recap.max_threat = Some(recap.max_threat.map_or(t, |m: i64| m.max(t)));
        }
        if !recap.cameras.contains(&event.camera) {
            recap.cameras.push(event.camera.clone());
        }
        for label in event.labels() {
            if !recap.labels.contains(&label) {
                recap.labels.push(label);
            }
        }
        *recap.reasons.entry(reason.to_string()).or_default() += 1;
    }

    /// Take the recap bucket as a flush when silence has cleared.
    pub fn take_recap(&mut self) -> Option<SummaryFlush> {
        if self.recap.count == 0 {
            return None;
        }
        let recap = std::mem::take(&mut self.recap);
        Some(SummaryFlush {
            kind: "silence_recap".into(),
            camera: recap.cameras.first().cloned().unwrap_or_default(),
            cameras: recap.cameras,
            label: recap.labels.first().cloned().unwrap_or_default(),
            labels: recap.labels,
            count: recap.count,
            first_ts: recap.first_ts,
            last_ts: recap.last_ts,
            review_ids: Vec::new(),
            max_threat: recap.max_threat,
        })
    }
}

fn suppressed(reason: &str, gates: Vec<GateOutcome>, detail: String, base: &Decision) -> Decision {
    Decision {
        send: false,
        held: false,
        reason_code: Some(reason.to_string()),
        gates,
        detail,
        ..base.clone()
    }
}

/// Expand routing targets against eligible profiles. Empty target
/// list from a matched rule means nowhere (explicit), not all.
fn expand_targets(targets: &[(String, i64)], eligible: &[&ProfileCfg]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (provider, index) in targets {
        for profile in eligible {
            if &profile.provider == provider
                && (*index < 0 || profile.index as i64 == *index)
                && !out.contains(&profile.key())
            {
                out.push(profile.key());
            }
        }
    }
    out
}

struct RuleEval {
    matched: bool,
    /// Matched everything except threat bounds (for threat_* codes).
    threat_block: Option<&'static str>,
}

fn eval_rule(
    rule: &RoutingRule,
    event: &ReviewEvent,
    threat: Option<i64>,
    trigger_name: &str,
    trigger_score: f64,
) -> RuleEval {
    let mut threat_block = None;
    let mut ok = rule.enabled;
    if ok && !rule.cameras.is_empty() && !rule.cameras.contains(&event.camera) {
        ok = false;
    }
    let labels = event.labels();
    if ok && !rule.labels.is_empty() && !labels.iter().any(|l| rule.labels.contains(l)) {
        ok = false;
    }
    let zones = event_zones(event);
    if ok && !rule.zones.is_empty() && !zones.iter().any(|z| rule.zones.contains(z)) {
        ok = false;
    }
    let sublabels: Vec<&str> = event
        .detections
        .iter()
        .map(|d| d.sub_label.as_str())
        .filter(|s| !s.is_empty())
        .collect();
    if ok
        && !rule.sublabels.is_empty()
        && !sublabels
            .iter()
            .any(|s| rule.sublabels.iter().any(|a| a == s))
    {
        ok = false;
    }
    if ok {
        if trigger_name.is_empty() {
            // Trigger-scoped rules never match plain alerts.
            if !rule.triggers.is_empty() {
                ok = false;
            }
        } else if !rule.triggers.iter().any(|t| t == trigger_name)
            || trigger_score < rule.min_trigger_score
        {
            ok = false;
        }
    }
    if ok {
        // Unknown threat counts as 0 (Go), explain records unknown.
        let level = threat.unwrap_or(0);
        if let Some(min) = rule.min_threat.filter(|m| *m >= 0) {
            if level < min {
                threat_block = Some("threat_below");
                ok = false;
            }
        }
        if ok {
            if let Some(max) = rule.max_threat.filter(|m| *m >= 0) {
                if level > max {
                    threat_block = Some("threat_above");
                    ok = false;
                }
            }
        }
    }
    RuleEval {
        matched: ok,
        threat_block,
    }
}

/// The full M2 funnel. Mutates `state` only for committed effects:
/// merged counts, cooldown/cap/visit/incident activation on send or
/// held, recap accumulation on silence blocks. A downstream
/// suppression (cooldown/cap) never activates incident/visit, so
/// the next event is not swallowed by a first event nobody saw
/// (pending-activation semantics, AUDIT-GO §1.4).
pub fn judge_full(event: &ReviewEvent, cfg: &JudgeConfig, state: &mut JudgeState) -> Decision {
    let now = cfg.now_unix;
    let threat = threat_of(event);
    let mut base = Decision {
        threat,
        threat_known: threat.is_some(),
        ..Decision::default()
    };
    let mut gates: Vec<GateOutcome> = Vec::new();
    let bypass = cfg.bypass_advanced; // test alerts
    let system = cfg.is_system;
    // GenAI updates re-check switches/mute/routing only: the parent
    // alert already passed the event-layer filters, and the update
    // payload carries no score/media to re-verify them with.
    let genai_update = cfg.is_genai_update;

    // ---- event layer -------------------------------------------------
    if event.severity == "detection" && !cfg.notify_detections && !system && !genai_update {
        gates.push(GateOutcome::drop(
            "detection_level",
            "severity=detection, notify_detections=false",
        ));
        return suppressed(
            "detection_only",
            gates,
            "detection-level review".into(),
            &base,
        );
    }
    gates.push(GateOutcome::pass("detection_level"));

    if event.is_audio_only() && cfg.audio_only_drop && !system && !genai_update {
        gates.push(GateOutcome::drop("audio_only", "audio_only=drop"));
        return suppressed("audio_only", gates, "audio-only review".into(), &base);
    }
    gates.push(GateOutcome::pass("audio_only"));

    if cfg.cameras_exclude.iter().any(|c| c == &event.camera) && !system && !genai_update {
        gates.push(GateOutcome::drop(
            "camera_excluded",
            format!("camera {} in frigate.cameras.exclude", event.camera),
        ));
        return suppressed(
            "camera_excluded",
            gates,
            format!("camera {} excluded in advanced settings", event.camera),
            &base,
        );
    }
    gates.push(GateOutcome::pass("camera_excluded"));

    let media_known =
        event.detections.iter().any(|d| d.media_known) || !event.thumb_path.is_empty();
    if media_known && !event.has_clip() && !event.has_snapshot() && !system && !genai_update {
        gates.push(GateOutcome::drop("media", "no clip and no snapshot"));
        return suppressed("no_media", gates, "no clip and no snapshot".into(), &base);
    }
    if media_known {
        gates.push(GateOutcome::pass("media"));
    } else {
        gates.push(GateOutcome::skip(
            "media",
            "media unknown: reviews payload carries no clip/snapshot flags and enrichment did not confirm",
        ));
    }

    if cfg.nosnap_drop && !event.has_snapshot() && !system && !genai_update {
        let detail = if media_known {
            "nosnap=drop, no snapshot"
        } else {
            "nosnap=drop, snapshot unknown (enrichment unavailable)"
        };
        gates.push(GateOutcome::drop("nosnap", detail));
        return suppressed("nosnap", gates, detail.into(), &base);
    }
    gates.push(GateOutcome::pass("nosnap"));

    // Global quiet (event layer; per-profile quiet is provider_filter).
    if !bypass && !system && !genai_update && cfg.quiet_global.in_quiet(cfg.minute_of_day) {
        let detail = format!(
            "quiet hours {:02}:{:02}-{:02}:{:02}",
            cfg.quiet_global.start.unwrap_or(0) / 60,
            cfg.quiet_global.start.unwrap_or(0) % 60,
            cfg.quiet_global.end.unwrap_or(0) / 60,
            cfg.quiet_global.end.unwrap_or(0) % 60
        );
        gates.push(GateOutcome::drop("quiet_global", detail.clone()));
        if cfg.silence_recap_enabled {
            state.note_recap(event, "quiet_global", now);
        }
        return suppressed("quiet_global", gates, detail, &base);
    }
    gates.push(if cfg.quiet_global.is_set() {
        GateOutcome::pass("quiet_global")
    } else {
        GateOutcome::skip("quiet_global", "not configured")
    });

    // Zones: any-detection-filtered drops the review (Go parity).
    if !system && !genai_update {
        let zones = event_zones(event);
        if let Some(z) = zones.iter().find(|z| cfg.zones_block.contains(z)) {
            gates.push(GateOutcome::drop(
                "zone_filter",
                format!("zone {z} in block list"),
            ));
            return suppressed("zone_blocked", gates, format!("zone {z} blocked"), &base);
        }
        if zones.is_empty() && cfg.zones_unzoned_drop {
            gates.push(GateOutcome::drop(
                "zone_filter",
                "no zone, zones.unzoned=drop",
            ));
            return suppressed(
                "zone_unzoned",
                gates,
                "movement outside every marked zone".into(),
                &base,
            );
        }
        if !cfg.zones_allow.is_empty()
            && !zones.is_empty()
            && !zones.iter().any(|z| cfg.zones_allow.contains(z))
        {
            gates.push(GateOutcome::drop(
                "zone_filter",
                format!("zones {zones:?} not in allow list"),
            ));
            return suppressed(
                "zone_blocked",
                gates,
                "movement outside the selected zones".into(),
                &base,
            );
        }
    }
    gates.push(GateOutcome::pass("zone_filter"));

    if !system {
        for d in &event.detections {
            if d.label.is_empty() {
                continue;
            }
            if cfg.labels_block.iter().any(|l| l == &d.label) {
                gates.push(GateOutcome::drop(
                    "label_filter",
                    format!("label {} in block list", d.label),
                ));
                return suppressed(
                    "label_blocked",
                    gates,
                    format!("label {} blocked", d.label),
                    &base,
                );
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
                    &base,
                );
            }
        }
    }
    gates.push(GateOutcome::pass("label_filter"));

    if cfg.labels_min_score > 0.0 && !system && !genai_update {
        for d in &event.detections {
            if d.label.is_empty() {
                continue;
            }
            match d.score {
                None => {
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
                        &base,
                    );
                }
                Some(score) if score < cfg.labels_min_score => {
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
                        &base,
                    );
                }
                _ => {}
            }
        }
    }
    gates.push(GateOutcome::pass("min_score"));

    if !system && !genai_update {
        for d in &event.detections {
            if d.sub_label.is_empty() {
                continue;
            }
            if cfg.sublabels_block.iter().any(|s| s == &d.sub_label) {
                gates.push(GateOutcome::drop(
                    "sublabel_filter",
                    format!("sublabel {} in block list", d.sub_label),
                ));
                return suppressed(
                    "sublabel_blocked",
                    gates,
                    format!("sublabel {} blocked", d.sub_label),
                    &base,
                );
            }
            if !cfg.sublabels_allow.is_empty()
                && !cfg.sublabels_allow.iter().any(|s| s == &d.sub_label)
            {
                gates.push(GateOutcome::drop(
                    "sublabel_filter",
                    format!("sublabel {} not in allow list", d.sub_label),
                ));
                return suppressed(
                    "sublabel_blocked",
                    gates,
                    format!("sublabel {} not in the allow list", d.sub_label),
                    &base,
                );
            }
            if cfg.sublabels_min_score > 0.0 {
                if let Some(score) = d.score {
                    if score < cfg.sublabels_min_score {
                        gates.push(GateOutcome::drop(
                            "sublabel_filter",
                            format!(
                                "sublabel {} score {score:.2} < min_score {:.2}",
                                d.sub_label, cfg.sublabels_min_score
                            ),
                        ));
                        return suppressed(
                            "sublabel_blocked",
                            gates,
                            format!("sublabel score {score:.2} below minimum"),
                            &base,
                        );
                    }
                }
            }
        }
    }
    gates.push(GateOutcome::pass("sublabel_filter"));

    if cfg.plate_enabled && !system && !genai_update {
        for d in &event.detections {
            if d.label != "car" && d.license_plate.is_empty() {
                continue;
            }
            if !d.license_plate.is_empty() && cfg.plate_block.iter().any(|p| p == &d.license_plate)
            {
                gates.push(GateOutcome::drop(
                    "license_plate",
                    format!("plate {} in block list", d.license_plate),
                ));
                return suppressed(
                    "license_plate",
                    gates,
                    "licence plate blocked in advanced settings".into(),
                    &base,
                );
            }
            if !cfg.plate_allow.is_empty() && !cfg.plate_allow.iter().any(|p| p == &d.license_plate)
            {
                let detail = if d.license_plate.is_empty() {
                    "plate unknown, allow list cannot be verified".to_string()
                } else {
                    format!("plate {} not in allow list", d.license_plate)
                };
                gates.push(GateOutcome::drop("license_plate", detail.clone()));
                return suppressed("license_plate", gates, detail, &base);
            }
        }
    }
    gates.push(if cfg.plate_enabled {
        GateOutcome::pass("license_plate")
    } else {
        GateOutcome::skip("license_plate", "not enabled")
    });

    // Dedupe: notify_once + already-notified zones (1h state).
    if !system && !cfg.is_genai_update && !event.review_id.is_empty() {
        if let Some(prev) = state.notified.get(&event.review_id) {
            if now - prev.ts < 3600 {
                if cfg.notify_once {
                    gates.push(GateOutcome::drop(
                        "dedupe",
                        "review already notified, notify_once=true",
                    ));
                    return suppressed(
                        "notify_once",
                        gates,
                        "already notified for this event".into(),
                        &base,
                    );
                }
                let zones = event_zones(event);
                if !zones.is_empty() && zones.iter().all(|z| prev.zones.contains(z)) {
                    gates.push(GateOutcome::drop(
                        "dedupe",
                        format!("zones {zones:?} already notified for this review"),
                    ));
                    return suppressed(
                        "already_notified_zone",
                        gates,
                        "already notified for this zone".into(),
                        &base,
                    );
                }
            }
        }
    }
    gates.push(GateOutcome::pass("dedupe"));

    // ---- send funnel -------------------------------------------------
    // 1. provider_filter (+ channel switches)
    let enabled_profiles: Vec<&ProfileCfg> = cfg.profiles.iter().filter(|p| p.enabled).collect();
    let mut eligible: Vec<&ProfileCfg> = Vec::new();
    let mut skipped: Vec<(&'static str, String)> = Vec::new();
    for profile in &enabled_profiles {
        match profile.exclusion(event, cfg.minute_of_day) {
            Some((code, detail)) => skipped.push((code, detail)),
            None => eligible.push(profile),
        }
    }
    if !cfg.profiles.is_empty() && eligible.is_empty() {
        let (code, detail) =
            if !skipped.is_empty() && skipped.iter().all(|(c, _)| *c == "channel_switch_off") {
                (
                    "channel_switch_off",
                    skipped
                        .iter()
                        .map(|(_, d)| d.clone())
                        .collect::<Vec<_>>()
                        .join("; "),
                )
            } else if skipped.is_empty() {
                (
                    "no_eligible_provider",
                    "no enabled notification channel".to_string(),
                )
            } else {
                (
                    "provider_filter",
                    skipped
                        .iter()
                        .map(|(_, d)| d.clone())
                        .collect::<Vec<_>>()
                        .join("; "),
                )
            };
        gates.push(GateOutcome::drop("provider_filter", detail.clone()));
        return suppressed(code, gates, detail, &base);
    }
    gates.push(if cfg.profiles.is_empty() {
        GateOutcome::skip("provider_filter", "no profile snapshot supplied")
    } else {
        GateOutcome::pass("provider_filter")
    });

    // 2. routing (threat-tier routing lives here: min/max threat)
    let mut targets: Vec<String> = eligible.iter().map(|p| p.key()).collect();
    let mut matched_rules: Vec<String> = Vec::new();
    if bypass || system {
        gates.push(GateOutcome::skip(
            "routing",
            if system {
                "system alert bypasses routing"
            } else {
                "test alert bypasses routing"
            },
        ));
    } else if cfg.routing_rules.is_empty() {
        if !cfg.trigger_name.is_empty() {
            // Semantic triggers with no rule go nowhere (Go), unlike
            // plain alerts whose no_match default is all.
            gates.push(GateOutcome::drop(
                "routing",
                format!("trigger {} has no routing rule", cfg.trigger_name),
            ));
            return suppressed(
                "trigger_no_rule",
                gates,
                "no routing rule for this trigger".into(),
                &base,
            );
        }
        gates.push(GateOutcome::skip("routing", "no routing rules"));
    } else {
        let mut union: Vec<String> = Vec::new();
        let mut threat_block: Option<&'static str> = None;
        for rule in &cfg.routing_rules {
            let eval = eval_rule(rule, event, threat, &cfg.trigger_name, cfg.trigger_score);
            if eval.matched {
                matched_rules.push(if rule.name.is_empty() {
                    "(unnamed)".to_string()
                } else {
                    rule.name.clone()
                });
                for key in expand_targets(&rule.targets, &eligible) {
                    if !union.contains(&key) {
                        union.push(key);
                    }
                }
            } else if threat_block.is_none() {
                threat_block = eval.threat_block;
            }
        }
        if matched_rules.is_empty() {
            if !cfg.trigger_name.is_empty() {
                gates.push(GateOutcome::drop(
                    "routing",
                    format!("trigger {} matched no rule", cfg.trigger_name),
                ));
                return suppressed(
                    "trigger_no_rule",
                    gates,
                    "no routing rule matched this trigger".into(),
                    &base,
                );
            }
            if cfg.routing_no_match == "none" {
                let code = threat_block.unwrap_or("routing_no_target");
                let detail = format!(
                    "no routing rule matched, no_match=none, threat={} threat_known={}",
                    threat.map(threat_name).unwrap_or("unknown"),
                    threat.is_some()
                );
                gates.push(GateOutcome::drop("routing", detail.clone()));
                return suppressed(code, gates, detail, &base);
            }
            gates.push(GateOutcome::pass("routing"));
        } else {
            targets = union;
            if targets.is_empty() {
                let detail =
                    format!("rules {matched_rules:?} matched but no eligible target profile");
                gates.push(GateOutcome::drop("routing", detail.clone()));
                base.matched_rules = matched_rules;
                return suppressed("routing_no_target", gates, detail, &base);
            }
            gates.push(GateOutcome::pass("routing"));
        }
    }
    base.matched_rules = matched_rules;
    base.targets = targets.clone();

    // 3. switches: global -> camera -> instant (channel already done)
    if !cfg.global_enabled {
        gates.push(GateOutcome::drop("switches", "global switch off"));
        let detail = if cfg.global_off_detail.is_empty() {
            "global switch is off".to_string()
        } else {
            cfg.global_off_detail.clone()
        };
        return suppressed("global_switch_off", gates, detail, &base);
    }
    if system {
        gates.push(GateOutcome::pass("switches"));
    } else if !bypass && cfg.camera_switch_enabled == Some(false) {
        gates.push(GateOutcome::drop(
            "switches",
            format!("camera_{} switch off", event.camera),
        ));
        return suppressed(
            "camera_switch_off",
            gates,
            format!("camera {} switch is off", event.camera),
            &base,
        );
    } else if !bypass && !cfg.instant_enabled {
        gates.push(GateOutcome::drop("switches", "instant gate off"));
        return suppressed(
            "instant_switch_off",
            gates,
            "change notifications are switched off".into(),
            &base,
        );
    } else {
        gates.push(GateOutcome::pass("switches"));
    }

    // 4. mute: standing config layers first, then timed silence
    // (global layer, then camera layer within each).
    if !bypass && !system && cfg.mute_config_global {
        let detail = "muted globally by config (alerts.mute.enabled)".to_string();
        gates.push(GateOutcome::drop("mute", detail.clone()));
        if cfg.silence_recap_enabled {
            state.note_recap(event, "muted_global", now);
        }
        return suppressed("muted_global", gates, detail, &base);
    }
    if !bypass && !system && cfg.mute_config_camera {
        let detail = format!(
            "camera {} muted by config (alerts.mute.cameras)",
            event.camera
        );
        gates.push(GateOutcome::drop("mute", detail.clone()));
        if cfg.silence_recap_enabled {
            state.note_recap(event, "muted_camera", now);
        }
        return suppressed("muted_camera", gates, detail, &base);
    }
    if !bypass && !system {
        if cfg.mute_global_until > now {
            let detail = format!(
                "muted globally until {} ({})",
                cfg.mute_global_until,
                if cfg.mute_global_reason.is_empty() {
                    "no reason"
                } else {
                    &cfg.mute_global_reason
                }
            );
            gates.push(GateOutcome::drop("mute", detail.clone()));
            if cfg.silence_recap_enabled {
                state.note_recap(event, "muted_global", now);
            }
            return suppressed("muted_global", gates, detail, &base);
        }
        if cfg.mute_camera_until > now {
            let detail = format!(
                "camera {} muted until {} ({})",
                event.camera,
                cfg.mute_camera_until,
                if cfg.mute_camera_reason.is_empty() {
                    "no reason"
                } else {
                    &cfg.mute_camera_reason
                }
            );
            gates.push(GateOutcome::drop("mute", detail.clone()));
            if cfg.silence_recap_enabled {
                state.note_recap(event, "muted_camera", now);
            }
            return suppressed("muted_camera", gates, detail, &base);
        }
    }
    gates.push(GateOutcome::pass("mute"));

    let labels = event.labels();
    let primary_label = labels.first().cloned().unwrap_or_default();

    // 5. incident_group (cross-camera, tentative until downstream pass)
    let incident_window = if cfg.incident_window_seconds > 0 {
        cfg.incident_window_seconds
    } else {
        180
    };
    let incident_labels: Vec<String> = if cfg.incident_labels.is_empty() {
        vec!["person".to_string()]
    } else {
        cfg.incident_labels.clone()
    };
    let incident_active = cfg.incident_enabled
        && !bypass
        && !system
        && incident_labels.contains(&primary_label)
        && threat != Some(2); // Critical known threat is never folded
    let mut incident_flush: Option<SummaryFlush> = None;
    if incident_active {
        if let Some(bucket) = state.incident.get(&primary_label) {
            let within = now - bucket.last_ts < incident_window;
            if within && !bucket.cameras.contains(&event.camera) {
                let detail = format!(
                    "incident {} already reported from {:?}; folding {}",
                    primary_label, bucket.cameras, event.camera
                );
                gates.push(GateOutcome::drop("incident_group", detail.clone()));
                let bucket = state
                    .incident
                    .get_mut(&primary_label)
                    .expect("bucket checked above");
                bucket.count += 1;
                bucket.last_ts = now;
                bucket.cameras.push(event.camera.clone());
                if !event.review_id.is_empty() {
                    bucket.review_ids.push(event.review_id.clone());
                }
                return suppressed("incident_merged", gates, detail, &base);
            }
            if !within && bucket.count > 1 {
                incident_flush = Some(SummaryFlush {
                    kind: "incident".into(),
                    camera: bucket.cameras.first().cloned().unwrap_or_default(),
                    cameras: bucket.cameras.clone(),
                    label: bucket.label.clone(),
                    labels: vec![bucket.label.clone()],
                    count: bucket.count,
                    first_ts: bucket.first_ts,
                    last_ts: bucket.last_ts,
                    review_ids: bucket.review_ids.clone(),
                    max_threat: None,
                });
            }
        }
        gates.push(GateOutcome::pass("incident_group"));
    } else {
        gates.push(GateOutcome::skip(
            "incident_group",
            if cfg.incident_enabled {
                "label/threat not grouped"
            } else {
                "not enabled"
            },
        ));
    }

    // 6. cooldown (global + per-camera; reservation released when a
    // later gate folds/suppresses, by simply not committing)
    if !bypass && !system && !cfg.is_genai_update {
        let global_cd = cfg.cooldown_secs.max(0);
        if global_cd > 0 {
            if let Some(last) = state.cooldown_last.get("") {
                if now - *last < global_cd {
                    let detail = format!(
                        "global cooldown {global_cd}s, last dispatch {}s ago",
                        now - *last
                    );
                    gates.push(GateOutcome::drop("cooldown", detail.clone()));
                    return suppressed("cooldown", gates, detail, &base);
                }
            }
        }
        let camera_cd = cfg
            .camera_cooldown
            .get(&event.camera)
            .copied()
            .unwrap_or(0)
            .max(0);
        if camera_cd > 0 {
            if let Some(last) = state.cooldown_last.get(&event.camera) {
                if now - *last < camera_cd {
                    let detail = format!(
                        "camera {} cooldown {camera_cd}s, last dispatch {}s ago",
                        event.camera,
                        now - *last
                    );
                    gates.push(GateOutcome::drop("cooldown", detail.clone()));
                    return suppressed("cooldown", gates, detail, &base);
                }
            }
        }
    }
    gates.push(GateOutcome::pass("cooldown"));

    // 7. visit_merge (same camera+label; folded events release the
    // cooldown reservation because commit happens only on send)
    let visit_window = visit_window_seconds(&cfg.visit_merge, cfg.cooldown_secs);
    let visit_key = format!("{}|{}", event.camera, primary_label);
    let mut visit_flush: Option<SummaryFlush> = None;
    if visit_window > 0 && !bypass && !system && !cfg.is_genai_update && !primary_label.is_empty() {
        if let Some(bucket) = state.visit.get(&visit_key) {
            if now - bucket.last_ts < visit_window {
                let detail = format!(
                    "visit {} on {} already reported {}s ago; folding (count {})",
                    primary_label,
                    event.camera,
                    now - bucket.last_ts,
                    bucket.count + 1
                );
                gates.push(GateOutcome::drop("visit_merge", detail.clone()));
                let bucket = state.visit.get_mut(&visit_key).expect("checked above");
                bucket.count += 1;
                bucket.last_ts = now;
                if !event.review_id.is_empty() {
                    bucket.review_ids.push(event.review_id.clone());
                }
                return suppressed("visit_merged", gates, detail, &base);
            }
            if bucket.count > 1 {
                visit_flush = Some(SummaryFlush {
                    kind: "visit".into(),
                    camera: bucket.camera.clone(),
                    cameras: vec![bucket.camera.clone()],
                    label: bucket.label.clone(),
                    labels: vec![bucket.label.clone()],
                    count: bucket.count,
                    first_ts: bucket.first_ts,
                    last_ts: bucket.last_ts,
                    review_ids: bucket.review_ids.clone(),
                    max_threat: None,
                });
            }
        }
        gates.push(GateOutcome::pass("visit_merge"));
    } else {
        gates.push(GateOutcome::skip("visit_merge", "off"));
    }

    // 8. hourly_cap (rolling hour; system alerts bypass)
    if !bypass && !system && cfg.hourly_cap > 0 {
        let recent = state
            .dispatched
            .iter()
            .filter(|ts| now - **ts < 3600)
            .count();
        if recent >= cfg.hourly_cap as usize {
            let detail = format!(
                "hourly cap {} reached ({recent} dispatched in the last hour)",
                cfg.hourly_cap
            );
            gates.push(GateOutcome::drop("hourly_cap", detail.clone()));
            return suppressed("hourly_cap", gates, detail, &base);
        }
    }
    gates.push(GateOutcome::pass("hourly_cap"));

    // 9. genai_hold (send_after_genai profiles wait for GenAI)
    let genai_present = event
        .genai
        .as_ref()
        .is_some_and(|g| !g.title.trim().is_empty() || !g.summary.trim().is_empty());
    let mut held_targets: Vec<String> = Vec::new();
    let mut send_targets: Vec<String> = Vec::new();
    for key in &targets {
        let held = !bypass
            && !system
            && cfg.genai_enabled
            && !genai_present
            && eligible
                .iter()
                .find(|p| &p.key() == key)
                .is_some_and(|p| p.send_after_genai);
        if held {
            held_targets.push(key.clone());
        } else {
            send_targets.push(key.clone());
        }
    }
    if held_targets.is_empty() {
        gates.push(GateOutcome::pass("genai_hold"));
    } else {
        gates.push(GateOutcome::skip(
            "genai_hold",
            format!("holding {held_targets:?} for GenAI description"),
        ));
    }

    // Commit state effects (send or held both count as dispatched
    // for cooldown/cap/visit/incident activation).
    if !bypass && !system {
        if cfg.cooldown_secs > 0 {
            state.cooldown_last.insert(String::new(), now);
        }
        if cfg
            .camera_cooldown
            .get(&event.camera)
            .is_some_and(|cd| *cd > 0)
        {
            state.cooldown_last.insert(event.camera.clone(), now);
        }
        state.dispatched.push(now);
        if visit_window > 0 && !primary_label.is_empty() && !cfg.is_genai_update {
            state.visit.insert(
                visit_key,
                VisitBucket {
                    camera: event.camera.clone(),
                    label: primary_label.clone(),
                    first_ts: now,
                    last_ts: now,
                    count: 1,
                    review_ids: vec![event.review_id.clone()],
                },
            );
        }
        if incident_active {
            state.incident.insert(
                primary_label.clone(),
                IncidentBucket {
                    label: primary_label.clone(),
                    first_ts: now,
                    last_ts: now,
                    cameras: vec![event.camera.clone()],
                    count: 1,
                    review_ids: vec![event.review_id.clone()],
                },
            );
        }
        if !event.review_id.is_empty() {
            state.notified.insert(
                event.review_id.clone(),
                NotifiedRecord {
                    ts: now,
                    zones: event_zones(event),
                    labels: labels.clone(),
                },
            );
        }
        if !held_targets.is_empty() {
            // Replace any stale held entry for the same review.
            state.held.retain(|h| h.review_id != event.review_id);
            state.held.push(HeldEntry {
                review_id: event.review_id.clone(),
                parent_ledger_id: String::new(),
                event: event.clone(),
                targets: held_targets.clone(),
                held_since: now,
                deadline: now + cfg.genai_wait_timeout_seconds.max(1),
            });
        }
    }
    state.prune(now);

    gates.push(GateOutcome::pass("delivery"));
    gates.push(GateOutcome::pass("tail"));

    let mut flushes: Vec<SummaryFlush> = Vec::new();
    if let Some(f) = incident_flush {
        flushes.push(f);
    }
    if let Some(f) = visit_flush {
        flushes.push(f);
    }
    Decision {
        send: !send_targets.is_empty(),
        held: !held_targets.is_empty(),
        reason_code: None,
        gates,
        detail: String::new(),
        targets: send_targets,
        held_targets,
        flushes,
        ..base
    }
}

/// Signal evaluation result: targets to notify (empty = no fire).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SignalDecision {
    pub fire: bool,
    pub reason_code: Option<String>,
    pub detail: String,
    pub targets: Vec<String>,
    pub rule_key: String,
}

/// Classification state-change rules: fire only on a state change
/// into a listed state, per-rule cooldown (`signal_cooldown`).
pub fn judge_classification(
    camera: &str,
    model: &str,
    state_value: &str,
    rules: &[ClassificationRule],
    eligible: &[ProfileCfg],
    state: &mut JudgeState,
    now: i64,
) -> SignalDecision {
    let state_key = format!("{camera}/{model}");
    let prev = state.classification_state.get(&state_key).cloned();
    state
        .classification_state
        .insert(state_key, state_value.to_string());
    if prev.as_deref() == Some(state_value) {
        return SignalDecision {
            detail: "classification state unchanged".into(),
            ..Default::default()
        };
    }
    for (idx, rule) in rules.iter().enumerate() {
        if rule.camera != camera || rule.model != model {
            continue;
        }
        if !rule.states.is_empty() && !rule.states.iter().any(|s| s == state_value) {
            continue;
        }
        let rule_key = format!("classification#{idx}:{camera}/{model}");
        if rule.cooldown_seconds > 0 {
            if let Some(last) = state.signal_last.get(&rule_key) {
                if now - *last < rule.cooldown_seconds {
                    return SignalDecision {
                        fire: false,
                        reason_code: Some("signal_cooldown".into()),
                        detail: format!("classification rule cooldown {}s", rule.cooldown_seconds),
                        targets: Vec::new(),
                        rule_key,
                    };
                }
            }
        }
        state.signal_last.insert(rule_key.clone(), now);
        let eligible_refs: Vec<&ProfileCfg> = eligible.iter().filter(|p| p.enabled).collect();
        return SignalDecision {
            fire: true,
            reason_code: None,
            detail: format!("{camera}/{model} -> {state_value}"),
            targets: expand_targets(&rule.targets, &eligible_refs),
            rule_key,
        };
    }
    SignalDecision {
        detail: "no classification rule matched".into(),
        ..Default::default()
    }
}

/// Audio rules: fire on the ON edge of a listed type only.
pub fn judge_audio(
    camera: &str,
    audio_type: &str,
    on: bool,
    rules: &[AudioRule],
    eligible: &[ProfileCfg],
    state: &mut JudgeState,
    now: i64,
) -> SignalDecision {
    let key = format!("{camera}/{audio_type}");
    let was_on = state.audio_on.get(&key).copied().unwrap_or(false);
    state.audio_on.insert(key, on);
    if !on || was_on {
        return SignalDecision {
            detail: if on {
                "audio already on".into()
            } else {
                "audio off edge".into()
            },
            ..Default::default()
        };
    }
    for (idx, rule) in rules.iter().enumerate() {
        if rule.camera != camera {
            continue;
        }
        if !rule.types.is_empty() && !rule.types.iter().any(|t| t == audio_type) {
            continue;
        }
        let cooldown = if rule.cooldown_seconds > 0 {
            rule.cooldown_seconds
        } else {
            300
        };
        let rule_key = format!("audio#{idx}:{camera}/{audio_type}");
        if let Some(last) = state.signal_last.get(&rule_key) {
            if now - *last < cooldown {
                return SignalDecision {
                    fire: false,
                    reason_code: Some("signal_cooldown".into()),
                    detail: format!("audio rule cooldown {cooldown}s"),
                    targets: Vec::new(),
                    rule_key,
                };
            }
        }
        state.signal_last.insert(rule_key.clone(), now);
        let eligible_refs: Vec<&ProfileCfg> = eligible.iter().filter(|p| p.enabled).collect();
        return SignalDecision {
            fire: true,
            reason_code: None,
            detail: format!("{camera} audio {audio_type} on"),
            targets: expand_targets(&rule.targets, &eligible_refs),
            rule_key,
        };
    }
    SignalDecision {
        detail: "no audio rule matched".into(),
        ..Default::default()
    }
}

/// Escalation: GenAI threat reaching a rule threshold fires once
/// per (review, rule); the claim is taken even if downstream gates
/// suppress it (Go semantics).
pub fn judge_escalation(
    review_id: &str,
    threat: Option<i64>,
    rules: &[EscalationRule],
    eligible: &[ProfileCfg],
    state: &mut JudgeState,
) -> SignalDecision {
    let Some(level) = threat else {
        return SignalDecision {
            detail: "threat unknown".into(),
            ..Default::default()
        };
    };
    for (idx, rule) in rules.iter().enumerate() {
        if level < rule.min_threat {
            continue;
        }
        let claim = format!("{review_id}#{idx}");
        if state.escalation_claimed.contains(&claim) {
            return SignalDecision {
                detail: "escalation already claimed for this review/rule".into(),
                rule_key: claim,
                ..Default::default()
            };
        }
        state.escalation_claimed.push(claim.clone());
        let eligible_refs: Vec<&ProfileCfg> = eligible.iter().filter(|p| p.enabled).collect();
        return SignalDecision {
            fire: true,
            reason_code: None,
            detail: format!(
                "threat {} reached escalation threshold {}",
                threat_name(level),
                rule.min_threat
            ),
            targets: expand_targets(&rule.targets, &eligible_refs),
            rule_key: claim,
        };
    }
    SignalDecision {
        detail: "below escalation thresholds".into(),
        ..Default::default()
    }
}

/// Threat-tier channel priority (`alerts.general.threat_priority`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreatPriority {
    pub ntfy: [i64; 3],
    pub gotify: [i64; 3],
    pub pushover: [i64; 3],
    pub telegram_silent: [bool; 3],
}

impl Default for ThreatPriority {
    fn default() -> Self {
        Self {
            ntfy: [3, 4, 5],
            gotify: [5, 8, 10],
            pushover: [0, 1, 2],
            telegram_silent: [true, false, false],
        }
    }
}

impl ThreatPriority {
    pub fn priority_for(&self, provider: &str, threat: Option<i64>) -> Option<i64> {
        let level = threat?.clamp(0, 2) as usize;
        match provider {
            "ntfy" => Some(self.ntfy[level]),
            "gotify" => Some(self.gotify[level]),
            "pushover" => Some(self.pushover[level]),
            _ => None,
        }
    }
    pub fn telegram_silent(&self, threat: Option<i64>) -> bool {
        threat
            .map(|t| self.telegram_silent[t.clamp(0, 2) as usize])
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::judge::{Detection, GenAiMeta};

    fn event(camera: &str, label: &str) -> ReviewEvent {
        ReviewEvent {
            review_id: format!("r-{camera}-{label}"),
            camera: camera.into(),
            severity: "alert".into(),
            message_type: "new".into(),
            detections: vec![Detection {
                id: "e1".into(),
                label: label.into(),
                score: Some(0.9),
                has_snapshot: true,
                has_clip: true,
                media_known: true,
                ..Default::default()
            }],
            start_time: 1000.0,
            ..Default::default()
        }
    }

    fn cfg() -> JudgeConfig {
        JudgeConfig {
            global_enabled: true,
            instant_enabled: true,
            now_unix: 10_000,
            minute_of_day: 12 * 60,
            visit_merge: "off".into(),
            genai_enabled: true,
            genai_wait_timeout_seconds: 120,
            profiles: vec![ProfileCfg {
                provider: "webhook".into(),
                index: 0,
                enabled: true,
                channel_enabled: true,
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn quiet_mute_zone_sublabel_plate() {
        let mut state = JudgeState::default();
        let mut c = cfg();
        c.quiet_global = QuietWindow::new(Some(23 * 60), Some(7 * 60));
        c.minute_of_day = 23 * 60 + 30;
        let d = judge_full(&event("front", "person"), &c, &mut state);
        assert_eq!(d.reason_code.as_deref(), Some("quiet_global"));
        c.minute_of_day = 12 * 60;
        c.mute_global_until = 20_000;
        c.mute_global_reason = "夜间静默".into();
        let d = judge_full(&event("front", "person"), &c, &mut state);
        assert_eq!(d.reason_code.as_deref(), Some("muted_global"));
        c.mute_global_until = 0;
        c.mute_camera_until = 20_000;
        let d = judge_full(&event("front", "person"), &c, &mut state);
        assert_eq!(d.reason_code.as_deref(), Some("muted_camera"));
        c.mute_camera_until = 0;
        // Standing config mute (alerts.mute.*): same reason codes,
        // no expiry; test/system bypass still wins.
        c.mute_config_global = true;
        let d = judge_full(&event("front", "person"), &c, &mut state);
        assert_eq!(d.reason_code.as_deref(), Some("muted_global"));
        assert!(d.detail.contains("alerts.mute.enabled"));
        c.mute_config_global = false;
        c.mute_config_camera = true;
        let d = judge_full(&event("front", "person"), &c, &mut state);
        assert_eq!(d.reason_code.as_deref(), Some("muted_camera"));
        assert!(d.detail.contains("alerts.mute.cameras"));
        c.bypass_advanced = true;
        let d = judge_full(&event("front", "person"), &c, &mut state);
        assert_ne!(d.reason_code.as_deref(), Some("muted_camera"));
        c.bypass_advanced = false;
        c.mute_config_camera = false;
        c.zones_unzoned_drop = true;
        let d = judge_full(&event("front", "person"), &c, &mut state);
        assert_eq!(d.reason_code.as_deref(), Some("zone_unzoned"));
        c.zones_unzoned_drop = false;
        let mut e = event("front", "person");
        e.detections[0].sub_label = "alice".into();
        c.sublabels_block = vec!["alice".into()];
        let d = judge_full(&e, &c, &mut state);
        assert_eq!(d.reason_code.as_deref(), Some("sublabel_blocked"));
        c.sublabels_block.clear();
        let mut e = event("front", "car");
        e.detections[0].license_plate = "ABC123".into();
        c.plate_enabled = true;
        c.plate_block = vec!["ABC123".into()];
        let d = judge_full(&e, &c, &mut state);
        assert_eq!(d.reason_code.as_deref(), Some("license_plate"));
    }

    #[test]
    fn visit_incident_cooldown_cap() {
        let mut state = JudgeState::default();
        let mut c = cfg();
        c.visit_merge = "balanced".into();
        let d = judge_full(&event("front", "person"), &c, &mut state);
        assert!(d.send, "{d:?}");
        c.now_unix += 60;
        let mut e2 = event("front", "person");
        e2.review_id = "r2".into();
        let d = judge_full(&e2, &c, &mut state);
        assert_eq!(d.reason_code.as_deref(), Some("visit_merged"));
        // Flush after quiet window.
        let flushes = state.due_visit_flushes(c.now_unix + 300, 300);
        assert_eq!(flushes.len(), 1);
        assert_eq!(flushes[0].count, 2);

        // Incident: cross-camera fold, same camera not folded,
        // critical never folded.
        let mut state = JudgeState::default();
        let mut c = cfg();
        c.incident_enabled = true;
        assert!(judge_full(&event("front", "person"), &c, &mut state).send);
        c.now_unix += 30;
        let mut e = event("back", "person");
        e.review_id = "rb".into();
        let d = judge_full(&e, &c, &mut state);
        assert_eq!(d.reason_code.as_deref(), Some("incident_merged"));
        let mut e = event("front", "person");
        e.review_id = "rf2".into();
        e.genai = Some(GenAiMeta {
            threat_level: "Critical".into(),
            title: "t".into(),
            ..Default::default()
        });
        assert!(judge_full(&e, &c, &mut state).send);

        // Cooldown + hourly cap.
        let mut state = JudgeState::default();
        let mut c = cfg();
        c.cooldown_secs = 600;
        assert!(judge_full(&event("front", "person"), &c, &mut state).send);
        c.now_unix += 60;
        let mut e = event("back", "car");
        e.review_id = "rc".into();
        assert_eq!(
            judge_full(&e, &c, &mut state).reason_code.as_deref(),
            Some("cooldown")
        );
        let mut state = JudgeState::default();
        let mut c = cfg();
        c.hourly_cap = 1;
        assert!(judge_full(&event("front", "person"), &c, &mut state).send);
        let mut e = event("back", "car");
        e.review_id = "rc2".into();
        assert_eq!(
            judge_full(&e, &c, &mut state).reason_code.as_deref(),
            Some("hourly_cap")
        );
    }

    #[test]
    fn routing_threat_and_genai_hold() {
        let mut state = JudgeState::default();
        let mut c = cfg();
        c.profiles.push(ProfileCfg {
            provider: "telegram".into(),
            index: 0,
            enabled: true,
            channel_enabled: true,
            send_after_genai: true,
            ..Default::default()
        });
        c.routing_no_match = "none".into();
        c.routing_rules = vec![RoutingRule {
            name: "critical-only".into(),
            enabled: true,
            min_threat: Some(2),
            targets: vec![("webhook".into(), -1), ("telegram".into(), 0)],
            ..Default::default()
        }];
        // Unknown threat = 0 -> threat_below, explain records unknown.
        let d = judge_full(&event("front", "person"), &c, &mut state);
        assert_eq!(d.reason_code.as_deref(), Some("threat_below"));
        assert!(!d.threat_known);
        // Critical with GenAI present: both targets send, no hold.
        let mut e = event("front", "person");
        e.review_id = "rcrit".into();
        e.genai = Some(GenAiMeta {
            title: "t".into(),
            summary: "s".into(),
            threat_level: "Critical".into(),
            ..Default::default()
        });
        let d = judge_full(&e, &c, &mut state);
        assert!(d.send && !d.held, "{d:?}");
        assert_eq!(d.targets.len(), 2);
        assert_eq!(d.matched_rules, vec!["critical-only".to_string()]);
        // No routing rule + send_after_genai profile held, other sends.
        let mut state = JudgeState::default();
        let mut c = cfg();
        c.profiles.push(ProfileCfg {
            provider: "telegram".into(),
            index: 0,
            enabled: true,
            channel_enabled: true,
            send_after_genai: true,
            ..Default::default()
        });
        let d = judge_full(&event("front", "person"), &c, &mut state);
        assert!(d.send && d.held, "{d:?}");
        assert_eq!(d.held_targets, vec!["telegram#0".to_string()]);
        assert_eq!(state.held.len(), 1);
        // All held -> held decision, not send.
        let mut state = JudgeState::default();
        c.profiles.retain(|p| p.provider == "telegram");
        let d = judge_full(&event("front", "person"), &c, &mut state);
        assert!(!d.send && d.held && d.reason_code.is_none(), "{d:?}");
    }

    #[test]
    fn signals_and_escalation() {
        let mut state = JudgeState::default();
        let eligible = vec![ProfileCfg {
            provider: "webhook".into(),
            index: 0,
            enabled: true,
            channel_enabled: true,
            ..Default::default()
        }];
        let rules = vec![ClassificationRule {
            camera: "front".into(),
            model: "door".into(),
            states: vec!["open".into()],
            cooldown_seconds: 300,
            targets: vec![("webhook".into(), -1)],
        }];
        let d = judge_classification(
            "front", "door", "closed", &rules, &eligible, &mut state, 100,
        );
        assert!(!d.fire);
        let d = judge_classification("front", "door", "open", &rules, &eligible, &mut state, 110);
        assert!(d.fire && d.targets == vec!["webhook#0".to_string()]);
        let d = judge_classification(
            "front", "door", "closed", &rules, &eligible, &mut state, 120,
        );
        assert!(!d.fire);
        let d = judge_classification("front", "door", "open", &rules, &eligible, &mut state, 130);
        assert_eq!(d.reason_code.as_deref(), Some("signal_cooldown"));

        let audio = vec![AudioRule {
            camera: "front".into(),
            types: vec!["speech".into()],
            cooldown_seconds: 300,
            targets: vec![("webhook".into(), -1)],
        }];
        assert!(judge_audio("front", "speech", true, &audio, &eligible, &mut state, 200).fire);
        assert!(!judge_audio("front", "speech", true, &audio, &eligible, &mut state, 210).fire);

        let esc = vec![EscalationRule {
            min_threat: 2,
            targets: vec![("webhook".into(), -1)],
        }];
        assert!(judge_escalation("r1", Some(2), &esc, &eligible, &mut state).fire);
        assert!(!judge_escalation("r1", Some(2), &esc, &eligible, &mut state).fire);
    }

    #[test]
    fn visit_window_legacy_contract() {
        assert_eq!(visit_window_seconds("", 0), 300);
        assert_eq!(visit_window_seconds("", 600), 0);
        assert_eq!(visit_window_seconds("quiet", 0), 600);
        assert_eq!(visit_window_seconds("off", 0), 0);
    }
}
