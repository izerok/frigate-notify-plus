//! Internal shadow-comparison harness (SPEC R2 exit 1): judgement
//! only, never sends. Each case carries the Go conclusion and the
//! expected M1 conclusion; every difference must carry an explicit
//! classification or the test fails. Not exposed via API/UI.
//! Evidence strength is limited: cases are hand-written, config
//! is a 5-field subset, and prose cases only assert M1 sends.
//! This proves classified differences, not Go parity (R2 P2).

use fnp_core::judge::{self, Detection, JudgeConfig, ReviewEvent};
use serde_json::Value as JsonValue;

#[derive(Debug, Clone, PartialEq)]
pub struct ShadowDiff {
    pub id: String,
    pub go: String,
    pub m1: String,
    pub classification: String,
}

pub fn run_cases(cases: &[JsonValue]) -> Result<Vec<ShadowDiff>, String> {
    let mut diffs = Vec::new();
    for case in cases {
        let id = case["id"].as_str().unwrap_or("?").to_string();
        let go = case["go"].as_str().unwrap_or("").to_string();
        let expected_m1 = case["m1"].as_str().unwrap_or("").to_string();
        let classification = case["classification"].as_str().unwrap_or("").to_string();
        let event = ReviewEvent {
            review_id: id.clone(),
            camera: case["event"]["camera"].as_str().unwrap_or("front").into(),
            severity: case["event"]["severity"].as_str().unwrap_or("alert").into(),
            message_type: "new".into(),
            start_time: 0.0,
            end_time: None,
            zones: vec![],
            detections: case["event"]["labels"]
                .as_array()
                .map(|labels| {
                    labels
                        .iter()
                        .map(|l| Detection {
                            id: "det".into(),
                            label: l.as_str().unwrap_or("person").into(),
                            score: Some(0.9),
                            sub_label: String::new(),
                            zones: vec![],
                            has_snapshot: case["event"]["has_snapshot"].as_bool().unwrap_or(true),
                            has_clip: true,
                            media_known: true,
                            ..Default::default()
                        })
                        .collect()
                })
                .unwrap_or_default(),
            audio: vec![],
            thumb_path: String::new(),
            genai: None,
        };
        let c = &case["config"];
        let cfg = JudgeConfig {
            cameras_exclude: if c["camera_excluded"].as_bool().unwrap_or(false) {
                vec![event.camera.clone()]
            } else {
                vec![]
            },
            labels_allow: vec![],
            labels_block: c["labels_block"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default(),
            labels_min_score: 0.0,
            nosnap_drop: false,
            audio_only_drop: false,
            notify_detections: false,
            global_enabled: c["global_enabled"].as_bool().unwrap_or(true),
            global_off_detail: String::new(),
            instant_enabled: c["instant_enabled"].as_bool().unwrap_or(true),
            camera_switch_enabled: Some(c["camera_enabled"].as_bool().unwrap_or(true)),
        };
        let decision = judge::judge_instant(&event, &cfg);
        let actual = if decision.send {
            "send".to_string()
        } else {
            format!(
                "suppress:{}",
                decision.reason_code.clone().unwrap_or_default()
            )
        };
        // Cases whose Go/M1 conclusions are prose (semantic changes)
        // still run the judge; the actual must be a send.
        let prose = expected_m1 != "send" && !expected_m1.starts_with("suppress:");
        if prose {
            if actual != "send" {
                return Err(format!("case {id}: expected M1 send, got {actual}"));
            }
        } else if actual != expected_m1 {
            return Err(format!(
                "case {id}: expected M1 {expected_m1}, got {actual}"
            ));
        }
        // Go conclusions that name a reason code must use a real
        // code from the 41-code table (no invented codes).
        if let Some(code) = go.strip_prefix("suppress:") {
            if !judge::is_known_reason(code) {
                return Err(format!("case {id}: unknown Go reason code {code}"));
            }
        }
        if go != expected_m1 {
            if classification.is_empty() || classification == "match" {
                return Err(format!("case {id}: unclassified shadow diff"));
            }
            diffs.push(ShadowDiff {
                id,
                go,
                m1: expected_m1,
                classification,
            });
        } else if classification != "match" {
            return Err(format!("case {id}: matching case must classify as match"));
        }
    }
    Ok(diffs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shadow_corpus_all_diffs_classified() {
        let raw = include_str!("../../../fixtures/shadow/cases.json");
        let cases: Vec<JsonValue> = serde_json::from_str(raw).unwrap();
        let diffs = run_cases(&cases).unwrap();
        assert_eq!(cases.len(), 16);
        assert_eq!(diffs.len(), 9, "diffs: {diffs:?}");
        for diff in &diffs {
            assert!(
                diff.classification.starts_with("approved_"),
                "diff {} classification: {}",
                diff.id,
                diff.classification
            );
        }
    }
}
