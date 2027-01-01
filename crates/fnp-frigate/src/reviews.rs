//! Frigate MQTT payload parsing (reviews + signal topics).
//!
//! The reviews payload shape is `{type, before, after}` where
//! `after` carries id/camera/severity/start_time/end_time/
//! thumb_path and `data{detections, objects, zones, audio,
//! sub_labels, metadata}`. Parsing is tolerant: label/score/media
//! details are filled from whichever fields are present, and the
//! runtime enriches detections from the Frigate API when ids are
//! known. Malformed payloads are a `config`-class error (pitfall 5),
//! never a panic and never a silent drop.

use fnp_core::failure::Failure;
use fnp_core::judge::{Detection, GenAiMeta, ReviewEvent};
use serde_json::Value as Json;

#[derive(Debug, Clone, PartialEq)]
pub enum MqttMessage {
    Review(Box<ReviewEvent>),
    /// tracked_object_update / triggers / profile/state /
    /// classification / audio: parsed for status, M2 consumes rules.
    Signal {
        topic: String,
        payload: String,
    },
    Other {
        topic: String,
    },
}

/// Classify by topic under the Frigate prefix (AUDIT-GO §3.3).
pub fn classify_topic(prefix: &str, topic: &str, payload: &[u8]) -> Result<MqttMessage, Failure> {
    let suffix = topic
        .strip_prefix(prefix)
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(topic);
    match suffix {
        "reviews" => Ok(MqttMessage::Review(Box::new(parse_review(payload)?))),
        "tracked_object_update" | "triggers" | "profile/state" => Ok(MqttMessage::Signal {
            topic: topic.to_string(),
            payload: String::from_utf8_lossy(payload).to_string(),
        }),
        _ if suffix.contains("/classification/") || suffix.contains("/audio/") => {
            Ok(MqttMessage::Signal {
                topic: topic.to_string(),
                payload: String::from_utf8_lossy(payload).to_string(),
            })
        }
        _ => Ok(MqttMessage::Other {
            topic: topic.to_string(),
        }),
    }
}

fn s(v: Option<&Json>) -> String {
    v.and_then(|x| x.as_str()).unwrap_or_default().to_string()
}
fn f(v: Option<&Json>) -> f64 {
    v.and_then(|x| x.as_f64()).unwrap_or(0.0)
}
fn str_list(v: Option<&Json>) -> Vec<String> {
    v.and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

pub fn parse_review(payload: &[u8]) -> Result<ReviewEvent, Failure> {
    let root: Json = serde_json::from_slice(payload)
        .map_err(|e| Failure::config(format!("malformed reviews JSON: {e}")))?;
    let message_type = {
        let t = s(root.get("type"));
        if t.is_empty() { "new".to_string() } else { t }
    };
    // `after` is the current review; fall back to `before`, then root.
    let review = root
        .get("after")
        .filter(|v| v.is_object())
        .or_else(|| root.get("before").filter(|v| v.is_object()))
        .unwrap_or(&root);
    let data = review.get("data").cloned().unwrap_or(Json::Null);

    let objects = str_list(data.get("objects"));
    let zones = {
        let z = str_list(data.get("zones"));
        if z.is_empty() {
            str_list(review.get("zones"))
        } else {
            z
        }
    };
    let audio = str_list(data.get("audio"));
    let sub_labels = str_list(data.get("sub_labels"));
    let detection_ids = str_list(data.get("detections"));

    // Detections: prefer explicit detection objects when present,
    // else zip ids with object labels.
    let mut detections: Vec<Detection> = Vec::new();
    if let Some(items) = data.get("detection_details").and_then(|v| v.as_array()) {
        for item in items {
            detections.push(Detection {
                id: s(item.get("id")),
                label: s(item.get("label")),
                sub_label: s(item.get("sub_label")),
                score: item.get("top_score").and_then(|v| v.as_f64()),
                zones: str_list(item.get("zones")),
                has_snapshot: item
                    .get("has_snapshot")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true),
                has_clip: item
                    .get("has_clip")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
            });
        }
    }
    if detections.is_empty() {
        let count = detection_ids.len().max(objects.len());
        for i in 0..count {
            detections.push(Detection {
                id: detection_ids.get(i).cloned().unwrap_or_default(),
                label: objects.get(i).cloned().unwrap_or_default(),
                sub_label: sub_labels.get(i).cloned().unwrap_or_default(),
                score: None,
                zones: zones.clone(),
                // Reviews carry a thumb; snapshot presence is
                // confirmed by the late-ready fetch at send time.
                has_snapshot: !s(review.get("thumb_path")).is_empty(),
                has_clip: true,
            });
        }
    }
    if detections.is_empty() && !audio.is_empty() {
        detections.push(Detection {
            has_snapshot: !s(review.get("thumb_path")).is_empty(),
            ..Default::default()
        });
    }

    let genai = data
        .get("metadata")
        .filter(|m| m.is_object())
        .map(|m| GenAiMeta {
            title: s(m.get("title")),
            summary: s(m.get("summary")),
            threat_level: {
                let t = m.get("threat_level");
                match t {
                    Some(Json::String(v)) => v.clone(),
                    Some(Json::Number(n)) => match n.as_i64() {
                        Some(0) => "Normal".into(),
                        Some(1) => "Suspicious".into(),
                        Some(2) => "Critical".into(),
                        _ => n.to_string(),
                    },
                    _ => String::new(),
                }
            },
            confidence: match m.get("confidence") {
                Some(Json::String(v)) => v.clone(),
                Some(Json::Number(n)) => {
                    format!("{}%", (n.as_f64().unwrap_or(0.0) * 100.0).round())
                }
                _ => String::new(),
            },
            concerns: match m.get("concerns") {
                Some(Json::String(v)) => v.clone(),
                Some(Json::Array(a)) => a
                    .iter()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                _ => String::new(),
            },
            observations: str_list(m.get("observations")),
        });

    Ok(ReviewEvent {
        review_id: s(review.get("id")),
        camera: s(review.get("camera")),
        severity: {
            let sev = s(review.get("severity"));
            if sev.is_empty() { "alert".into() } else { sev }
        },
        message_type,
        detections,
        zones,
        audio,
        start_time: f(review.get("start_time")),
        end_time: review.get("end_time").and_then(|v| v.as_f64()),
        thumb_path: s(review.get("thumb_path")),
        genai,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frigate_review_shape() {
        let payload = br#"{
            "type": "new",
            "before": null,
            "after": {
                "id": "1735689600.123-abc",
                "camera": "front_door",
                "severity": "alert",
                "start_time": 1735689600.0,
                "end_time": null,
                "thumb_path": "/media/frigate/clips/review-thumb-front_door-1.webp",
                "data": {
                    "detections": ["1735689600.1-xyz"],
                    "objects": ["person"],
                    "zones": ["porch"],
                    "audio": [],
                    "sub_labels": ["Alice"]
                }
            }
        }"#;
        let event = parse_review(payload).unwrap();
        assert_eq!(event.review_id, "1735689600.123-abc");
        assert_eq!(event.camera, "front_door");
        assert_eq!(event.labels(), vec!["person"]);
        assert_eq!(event.detections[0].id, "1735689600.1-xyz");
        assert_eq!(event.detections[0].sub_label, "Alice");
        assert!(event.has_snapshot());
    }

    #[test]
    fn genai_update_and_malformed() {
        let payload = br#"{"type":"genai","after":{"id":"r1","camera":"front","severity":"alert","start_time":1.0,"data":{"detections":[],"objects":["person"],"metadata":{"title":"Someone","summary":"At door","threat_level":1,"confidence":0.9,"observations":["rings bell"]}}}}"#;
        let event = parse_review(payload).unwrap();
        assert_eq!(event.message_type, "genai");
        let genai = event.genai.unwrap();
        assert_eq!(genai.title, "Someone");
        assert_eq!(genai.threat_level, "Suspicious");
        assert_eq!(genai.confidence, "90%");

        let err = parse_review(b"{not json").unwrap_err();
        assert_eq!(err.class, fnp_core::failure::FailureClass::Config);
        assert!(!err.retryable);
    }

    #[test]
    fn topic_classification() {
        assert!(matches!(
            classify_topic("frigate", "frigate/front/classification/model", b"on").unwrap(),
            MqttMessage::Signal { .. }
        ));
        assert!(matches!(
            classify_topic("frigate", "frigate/available", b"online").unwrap(),
            MqttMessage::Other { .. }
        ));
    }
}
