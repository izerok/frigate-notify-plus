//! Internal shadow-comparison harness (SPEC §5.2): judgement
//! only, never sends. Each case carries the Go conclusion and the
//! expected Rust conclusion; every difference must carry an
//! explicit classification or the test fails. M2 runs the full
//! funnel (`judge_full`) plus signal judges, so the M1-scope
//! differences are gone: remaining diffs are approved semantic
//! changes only. Not exposed via API/UI. Evidence strength is
//! limited: cases are hand-written from AUDIT-GO, not captured
//! from a live Go instance.

use fnp_core::advanced::{self, JudgeState, ProfileCfg, QuietWindow, RoutingRule};
use fnp_core::judge::{self, Detection, GenAiMeta, JudgeConfig, ReviewEvent};
use serde_json::Value as JsonValue;

#[derive(Debug, Clone, PartialEq)]
pub struct ShadowDiff {
    pub id: String,
    pub go: String,
    pub rust: String,
    pub classification: String,
}

fn strings(v: &JsonValue) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn event_of(case_id: &str, e: &JsonValue, default_now: i64) -> ReviewEvent {
    let labels = strings(&e["labels"]);
    let labels = if labels.is_empty() {
        vec!["person".to_string()]
    } else {
        labels
    };
    ReviewEvent {
        review_id: e["review_id"].as_str().unwrap_or(case_id).to_string(),
        camera: e["camera"].as_str().unwrap_or("front").to_string(),
        severity: e["severity"].as_str().unwrap_or("alert").to_string(),
        message_type: "new".into(),
        start_time: e["ts"].as_i64().unwrap_or(default_now) as f64,
        end_time: None,
        zones: strings(&e["zones"]),
        detections: labels
            .iter()
            .map(|label| Detection {
                id: "det".into(),
                label: label.clone(),
                score: Some(e["score"].as_f64().unwrap_or(0.9)),
                sub_label: e["sub_label"].as_str().unwrap_or_default().to_string(),
                zones: strings(&e["zones"]),
                has_snapshot: e["has_snapshot"].as_bool().unwrap_or(true),
                has_clip: e["has_clip"].as_bool().unwrap_or(true),
                media_known: true,
                license_plate: e["license_plate"].as_str().unwrap_or_default().to_string(),
                ..Default::default()
            })
            .collect(),
        audio: strings(&e["audio"]),
        thumb_path: String::new(),
        genai: e["threat_level"].as_str().map(|t| GenAiMeta {
            threat_level: t.to_string(),
            title: "t".into(),
            summary: "s".into(),
            ..Default::default()
        }),
    }
}

fn profiles_of(c: &JsonValue) -> Vec<ProfileCfg> {
    match c["profiles"].as_array() {
        Some(rows) => rows
            .iter()
            .map(|row| ProfileCfg {
                provider: row["provider"].as_str().unwrap_or("webhook").to_string(),
                index: row["index"].as_u64().unwrap_or(0) as usize,
                enabled: row["enabled"].as_bool().unwrap_or(true),
                channel_enabled: row["channel_enabled"].as_bool().unwrap_or(true),
                filter_cameras: strings(&row["filter_cameras"]),
                filter_zones: strings(&row["filter_zones"]),
                filter_labels: strings(&row["filter_labels"]),
                filter_sublabels: strings(&row["filter_sublabels"]),
                filter_min_score: Default::default(),
                filter_quiet: QuietWindow::new(row["quiet"][0].as_i64(), row["quiet"][1].as_i64()),
                send_after_genai: row["send_after_genai"].as_bool().unwrap_or(false),
                fallback: None,
            })
            .collect(),
        None => vec![ProfileCfg {
            provider: "webhook".into(),
            index: 0,
            enabled: true,
            channel_enabled: true,
            ..Default::default()
        }],
    }
}

fn config_of(case: &JsonValue, event: &ReviewEvent) -> JudgeConfig {
    let c = &case["config"];
    let now = c["now"].as_i64().unwrap_or(1_700_000_000);
    JudgeConfig {
        cameras_exclude: if c["camera_excluded"].as_bool().unwrap_or(false) {
            vec![event.camera.clone()]
        } else {
            strings(&c["cameras_exclude"])
        },
        labels_allow: strings(&c["labels_allow"]),
        labels_block: strings(&c["labels_block"]),
        labels_min_score: c["labels_min_score"].as_f64().unwrap_or(0.0),
        nosnap_drop: c["nosnap_drop"].as_bool().unwrap_or(false),
        audio_only_drop: c["audio_only_drop"].as_bool().unwrap_or(false),
        notify_detections: c["notify_detections"].as_bool().unwrap_or(false),
        global_enabled: c["global_enabled"].as_bool().unwrap_or(true),
        instant_enabled: c["instant_enabled"].as_bool().unwrap_or(true),
        camera_switch_enabled: Some(c["camera_enabled"].as_bool().unwrap_or(true)),
        now_unix: now,
        minute_of_day: c["minute"].as_i64().unwrap_or(720),
        quiet_global: QuietWindow::new(
            c["quiet_global"][0].as_i64(),
            c["quiet_global"][1].as_i64(),
        ),
        zones_allow: strings(&c["zones_allow"]),
        zones_block: strings(&c["zones_block"]),
        zones_unzoned_drop: c["zones_unzoned_drop"].as_bool().unwrap_or(false),
        sublabels_allow: strings(&c["sublabels_allow"]),
        sublabels_block: strings(&c["sublabels_block"]),
        plate_enabled: c["plate_enabled"].as_bool().unwrap_or(false),
        plate_allow: strings(&c["plate_allow"]),
        plate_block: strings(&c["plate_block"]),
        notify_once: c["notify_once"].as_bool().unwrap_or(false),
        profiles: profiles_of(c),
        routing_rules: c["routing_rules"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| serde_json::from_value::<RoutingRule>(row.clone()).ok())
                    .collect()
            })
            .unwrap_or_default(),
        routing_no_match: c["routing_no_match"].as_str().unwrap_or("all").to_string(),
        trigger_name: c["trigger_name"].as_str().unwrap_or_default().to_string(),
        trigger_score: c["trigger_score"].as_f64().unwrap_or(0.0),
        mute_global_until: c["mute_global_until"].as_i64().unwrap_or(0),
        mute_camera_until: c["mute_camera_until"].as_i64().unwrap_or(0),
        cooldown_secs: c["cooldown_secs"].as_i64().unwrap_or(0),
        visit_merge: c["visit_merge"].as_str().unwrap_or("off").to_string(),
        incident_enabled: c["incident_enabled"].as_bool().unwrap_or(false),
        incident_window_seconds: c["incident_window_seconds"].as_i64().unwrap_or(180),
        incident_labels: strings(&c["incident_labels"]),
        hourly_cap: c["hourly_cap"].as_i64().unwrap_or(0),
        genai_enabled: c["genai_enabled"].as_bool().unwrap_or(true),
        genai_wait_timeout_seconds: c["genai_wait_timeout_seconds"].as_i64().unwrap_or(120),
        silence_recap_enabled: c["silence_recap_enabled"].as_bool().unwrap_or(false),
        ..JudgeConfig::default()
    }
}

pub fn run_cases(cases: &[JsonValue]) -> Result<Vec<ShadowDiff>, String> {
    let mut diffs = Vec::new();
    for case in cases {
        let id = case["id"].as_str().unwrap_or("?").to_string();
        let go = case["go"].as_str().unwrap_or("").to_string();
        let expected = case["rust"]
            .as_str()
            .or_else(|| case["m1"].as_str())
            .unwrap_or("")
            .to_string();
        let classification = case["classification"].as_str().unwrap_or("").to_string();
        let now = case["config"]["now"].as_i64().unwrap_or(1_700_000_000);
        let actual = if let Some(signal) = case.get("signal") {
            run_signal_case(signal, now)
        } else {
            let event = event_of(&id, &case["event"], now);
            let cfg = config_of(case, &event);
            let mut state = JudgeState::default();
            // Prior events share the funnel state (cooldown / visit /
            // incident / cap sequences).
            if let Some(priors) = case["prior"].as_array() {
                for prior in priors {
                    let prior_event = event_of(&id, prior, now);
                    let mut prior_cfg = config_of(case, &prior_event);
                    if let Some(ts) = prior["ts"].as_i64() {
                        prior_cfg.now_unix = ts;
                    }
                    let _ = advanced::judge_full(&prior_event, &prior_cfg, &mut state);
                }
            }
            let decision = advanced::judge_full(&event, &cfg, &mut state);
            if decision.send {
                "send".to_string()
            } else if decision.held {
                "held".to_string()
            } else {
                format!(
                    "suppress:{}",
                    decision.reason_code.clone().unwrap_or_default()
                )
            }
        };
        // Prose conclusions (semantic changes) still run the judge;
        // the actual must be a send.
        let prose = expected != "send" && expected != "held" && !expected.starts_with("suppress:");
        if prose {
            if actual != "send" {
                return Err(format!("case {id}: expected Rust send, got {actual}"));
            }
        } else if actual != expected {
            return Err(format!("case {id}: expected Rust {expected}, got {actual}"));
        }
        if let Some(code) = go.strip_prefix("suppress:") {
            if !judge::is_known_reason(code) {
                return Err(format!("case {id}: unknown Go reason code {code}"));
            }
        }
        if go != expected {
            if classification.is_empty() || classification == "match" {
                return Err(format!("case {id}: unclassified shadow diff"));
            }
            if classification.starts_with("approved_m1_scope") {
                return Err(format!(
                    "case {id}: approved_m1_scope must be cleared in M2"
                ));
            }
            diffs.push(ShadowDiff {
                id,
                go,
                rust: expected,
                classification,
            });
        } else if classification != "match" {
            return Err(format!("case {id}: matching case must classify as match"));
        }
    }
    Ok(diffs)
}

fn run_signal_case(signal: &JsonValue, now: i64) -> String {
    let profiles = vec![ProfileCfg {
        provider: "webhook".into(),
        index: 0,
        enabled: true,
        channel_enabled: true,
        ..Default::default()
    }];
    let mut state = JudgeState::default();
    let kind = signal["kind"].as_str().unwrap_or_default();
    let decision = match kind {
        "classification" => {
            let rules: Vec<advanced::ClassificationRule> =
                serde_json::from_value(signal["rules"].clone()).unwrap_or_default();
            // Prime the previous state so the change edge is real.
            if let Some(prev) = signal["prev"].as_str() {
                let _ = advanced::judge_classification(
                    signal["camera"].as_str().unwrap_or("front"),
                    signal["model"].as_str().unwrap_or("model"),
                    prev,
                    &rules,
                    &profiles,
                    &mut state,
                    now - 1000,
                );
            }
            advanced::judge_classification(
                signal["camera"].as_str().unwrap_or("front"),
                signal["model"].as_str().unwrap_or("model"),
                signal["state"].as_str().unwrap_or_default(),
                &rules,
                &profiles,
                &mut state,
                now,
            )
        }
        _ => {
            let rules: Vec<advanced::AudioRule> =
                serde_json::from_value(signal["rules"].clone()).unwrap_or_default();
            advanced::judge_audio(
                signal["camera"].as_str().unwrap_or("front"),
                signal["type"].as_str().unwrap_or("speech"),
                signal["on"].as_bool().unwrap_or(true),
                &rules,
                &profiles,
                &mut state,
                now,
            )
        }
    };
    if decision.fire {
        "send".to_string()
    } else {
        format!(
            "suppress:{}",
            decision.reason_code.clone().unwrap_or_default()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shadow_corpus_all_diffs_classified() {
        let raw = include_str!("../../../fixtures/shadow/cases.json");
        let cases: Vec<JsonValue> = serde_json::from_str(raw).unwrap();
        let diffs = run_cases(&cases).unwrap();
        assert_eq!(cases.len(), 34);
        assert_eq!(diffs.len(), 2, "diffs: {diffs:?}");
        for diff in &diffs {
            assert!(
                diff.classification.starts_with("approved_semantic_change"),
                "diff {} classification: {}",
                diff.id,
                diff.classification
            );
        }
    }
}
