//! Timed silence (`mute.json`, AUDIT-GO §1.4/§4): global + per-camera
//! layers, persisted atomically 0600. Go format
//! `{cameras, global_until, reasons, global_reason}` is read
//! tolerantly (unix seconds or RFC3339; legacy flat camera map too)
//! and written back in the same shape so a Go rollback still reads it.
//! Mute is separate from control switches: snooze/silence actions
//! land here and never flip a switch.

use serde_json::{Map, Value as Json, json};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Default)]
pub struct MuteStore {
    pub global_until: i64,
    pub global_reason: String,
    /// camera -> until unix seconds
    pub cameras: BTreeMap<String, i64>,
    /// camera -> reason
    pub reasons: BTreeMap<String, String>,
    path: Option<PathBuf>,
    /// Unknown top-level fields preserved verbatim on rewrite.
    extra: Map<String, Json>,
}

fn parse_until(v: Option<&Json>) -> i64 {
    match v {
        Some(Json::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Json::String(s)) => crate::ledger::parse_rfc3339(s).unwrap_or(0),
        _ => 0,
    }
}

impl MuteStore {
    pub fn in_memory() -> Self {
        Self::default()
    }

    pub fn load_file(path: PathBuf) -> Result<Self, std::io::Error> {
        let mut store = Self {
            path: Some(path.clone()),
            ..Self::default()
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let root: Json = serde_json::from_str(&text).unwrap_or(Json::Null);
                if let Some(obj) = root.as_object() {
                    store.global_until = parse_until(obj.get("global_until"));
                    store.global_reason = obj
                        .get("global_reason")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    if let Some(cams) = obj.get("cameras").and_then(|v| v.as_object()) {
                        for (camera, until) in cams {
                            store
                                .cameras
                                .insert(camera.clone(), parse_until(Some(until)));
                        }
                    } else {
                        // Legacy flat map: {camera: until, ...}
                        for (key, value) in obj {
                            if !matches!(
                                key.as_str(),
                                "global_until" | "global_reason" | "reasons" | "cameras"
                            ) {
                                let until = parse_until(Some(value));
                                if until > 0 {
                                    store.cameras.insert(key.clone(), until);
                                }
                            }
                        }
                    }
                    if let Some(reasons) = obj.get("reasons").and_then(|v| v.as_object()) {
                        for (camera, reason) in reasons {
                            if let Some(reason) = reason.as_str() {
                                store.reasons.insert(camera.clone(), reason.to_string());
                            }
                        }
                    }
                    for (key, value) in obj {
                        if !matches!(
                            key.as_str(),
                            "global_until" | "global_reason" | "reasons" | "cameras"
                        ) && parse_until(Some(value)) == 0
                        {
                            store.extra.insert(key.clone(), value.clone());
                        }
                    }
                }
                Ok(store)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(store),
            Err(e) => Err(e),
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let mut root = self.extra.clone();
        root.insert(
            "cameras".into(),
            Json::Object(
                self.cameras
                    .iter()
                    .map(|(k, v)| (k.clone(), json!(v)))
                    .collect(),
            ),
        );
        root.insert("global_until".into(), json!(self.global_until));
        root.insert(
            "reasons".into(),
            Json::Object(
                self.reasons
                    .iter()
                    .map(|(k, v)| (k.clone(), json!(v)))
                    .collect(),
            ),
        );
        root.insert("global_reason".into(), json!(self.global_reason));
        let text = serde_json::to_string_pretty(&Json::Object(root)).unwrap_or_default();
        crate::atomic_write_0600(path, format!("{text}\n").as_bytes())
    }

    pub fn global_active(&self, now: i64) -> bool {
        self.global_until > now
    }
    pub fn camera_until(&self, camera: &str) -> i64 {
        self.cameras.get(camera).copied().unwrap_or(0)
    }
    pub fn camera_reason(&self, camera: &str) -> String {
        self.reasons.get(camera).cloned().unwrap_or_default()
    }
    pub fn camera_active(&self, camera: &str, now: i64) -> bool {
        self.camera_until(camera) > now
    }
    /// Any silence layer active (recap flush gate).
    pub fn any_active(&self, now: i64) -> bool {
        self.global_active(now) || self.cameras.values().any(|until| *until > now)
    }

    pub fn set_global(&mut self, until: i64, reason: &str) {
        self.global_until = until;
        self.global_reason = reason.to_string();
    }
    pub fn set_camera(&mut self, camera: &str, until: i64, reason: &str) {
        self.cameras.insert(camera.to_string(), until);
        self.reasons.insert(camera.to_string(), reason.to_string());
    }
    pub fn clear_global(&mut self) {
        self.global_until = 0;
        self.global_reason.clear();
    }
    pub fn clear_camera(&mut self, camera: &str) {
        self.cameras.remove(camera);
        self.reasons.remove(camera);
    }
    pub fn clear_all(&mut self) {
        self.clear_global();
        self.cameras.clear();
        self.reasons.clear();
    }

    pub fn view(&self, now: i64) -> Json {
        json!({
            "global": {
                "active": self.global_active(now),
                "until": self.global_until,
                "until_rfc3339": if self.global_until > 0 { json!(crate::rfc3339_of_unix(self.global_until)) } else { Json::Null },
                "reason": self.global_reason,
            },
            "cameras": self.cameras.iter().map(|(camera, until)| json!({
                "camera": camera,
                "active": *until > now,
                "until": until,
                "until_rfc3339": crate::rfc3339_of_unix(*until),
                "reason": self.camera_reason(camera),
            })).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mute_roundtrip_and_legacy_flat() {
        let dir = std::env::temp_dir().join(format!("fnp-mute-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mute.json");
        std::fs::write(
            &path,
            r#"{"front": 2000000000, "back": "2027-01-01T00:00:00Z"}"#,
        )
        .unwrap();
        let mut store = MuteStore::load_file(path.clone()).unwrap();
        assert_eq!(store.camera_until("front"), 2_000_000_000);
        assert_eq!(store.camera_until("back"), 1_798_761_600);
        store.set_global(2_000_000_100, "夜间静默");
        store.set_camera("front", 2_000_000_200, "snooze");
        store.save().unwrap();
        let loaded = MuteStore::load_file(path).unwrap();
        assert!(loaded.global_active(1_900_000_000));
        assert_eq!(loaded.global_reason, "夜间静默");
        assert_eq!(loaded.camera_reason("front"), "snooze");
    }
}
