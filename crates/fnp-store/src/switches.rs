//! `switches.json` surgical read/write (see crate docs for the M1
//! write boundary). Rows are kept as raw JSON objects; only the fields
//! named in SPEC §4.4 ever change.

use serde::Serialize;
use serde_json::{Map, Value as Json, json};
use std::path::PathBuf;

#[derive(Debug)]
pub enum SwitchError {
    UnknownSlug(String),
    /// `instant_notify` exists but is bound to a non-instant kind
    /// (legacy). Never silently rebind (SPEC §1.3).
    InstantKindConflict {
        kind: String,
    },
    InvalidCameraId(String),
    Io(std::io::Error),
    Parse(String),
}

impl std::fmt::Display for SwitchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownSlug(s) => write!(f, "unknown switch {s:?}"),
            Self::InstantKindConflict { kind } => write!(
                f,
                "instant_notify exists with target kind {kind:?}, not \"instant\"; delete and recreate it in advanced mode (slug and MQTT topic stay, aid changes)"
            ),
            Self::InvalidCameraId(id) => write!(f, "invalid camera id {id:?}"),
            Self::Io(e) => write!(f, "switches io error: {e}"),
            Self::Parse(m) => write!(f, "switches parse error: {m}"),
        }
    }
}
impl std::error::Error for SwitchError {}

#[derive(Debug, Clone, Serialize)]
pub struct InstantState {
    /// AND over all instant-kind switches; no switch = on.
    pub enabled: bool,
    pub canonical_present: bool,
    pub canonical_enabled: Option<bool>,
    /// Legacy `instant_notify` bound to a non-instant kind.
    pub legacy_kind_conflict: bool,
    /// Other instant switches currently off (simple switch stays off
    /// with a read-only note; never bulk-flipped).
    pub other_instant_off: Vec<String>,
    pub global_enabled: bool,
    pub scheduled_enabled: bool,
}

#[derive(Debug, Clone)]
pub struct SwitchesDoc {
    pub root: Json,
    pub path: Option<PathBuf>,
    pub existed_on_disk: bool,
}

impl Default for SwitchesDoc {
    fn default() -> Self {
        Self::fresh()
    }
}

impl SwitchesDoc {
    pub fn fresh() -> Self {
        Self {
            root: json!({
                "version": 1,
                "next_camera_aid": 10,
                "next_custom_aid": 100,
                "switches": {
                    "global": {
                        "name": "全局通知",
                        "type": "global",
                        "target": {"kind": "all", "id": ""},
                        "enabled": true,
                        "updated_at": crate::now_rfc3339(),
                        "aid": 2
                    }
                },
                "scenes": {},
                "sensors": {},
                "motion_reset_seconds": 60
            }),
            path: None,
            existed_on_disk: false,
        }
    }

    pub fn load_str(text: &str) -> Result<Self, SwitchError> {
        let root: Json =
            serde_json::from_str(text).map_err(|e| SwitchError::Parse(e.to_string()))?;
        if !root.is_object() {
            return Err(SwitchError::Parse("root is not an object".into()));
        }
        Ok(Self {
            root,
            path: None,
            existed_on_disk: true,
        })
    }

    pub fn load_file(path: &std::path::Path) -> Result<Self, SwitchError> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let mut doc = Self::load_str(&text)?;
                doc.path = Some(path.to_path_buf());
                Ok(doc)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut doc = Self::fresh();
                doc.path = Some(path.to_path_buf());
                Ok(doc)
            }
            Err(e) => Err(SwitchError::Io(e)),
        }
    }

    pub fn save(&self) -> Result<(), SwitchError> {
        if let Some(path) = &self.path {
            let text = serde_json::to_string_pretty(&self.root)
                .map_err(|e| SwitchError::Parse(e.to_string()))?;
            crate::atomic_write_0600(path, format!("{text}\n").as_bytes())
                .map_err(SwitchError::Io)?;
        }
        Ok(())
    }

    fn switches(&self) -> Option<&Map<String, Json>> {
        self.root.get("switches").and_then(|s| s.as_object())
    }
    fn switches_mut(&mut self) -> &mut Map<String, Json> {
        let root = self.root.as_object_mut().expect("root object");
        root.entry("switches")
            .or_insert_with(|| Json::Object(Map::new()))
            .as_object_mut()
            .expect("switches object")
    }

    pub fn gates(&self) -> Vec<fnp_core::SwitchGate> {
        self.switches()
            .map(|m| {
                m.iter()
                    .map(|(slug, row)| fnp_core::SwitchGate {
                        slug: slug.clone(),
                        kind: row
                            .get("target")
                            .and_then(|t| t.get("kind"))
                            .and_then(|k| k.as_str())
                            .and_then(fnp_core::TargetKind::parse),
                        enabled: row
                            .get("enabled")
                            .and_then(|e| e.as_bool())
                            .unwrap_or(false),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn row_enabled(&self, slug: &str) -> Option<bool> {
        self.switches()?
            .get(slug)?
            .get("enabled")
            .and_then(|e| e.as_bool())
    }

    pub fn instant_state(&self) -> InstantState {
        let gates = self.gates();
        let canonical = self
            .switches()
            .and_then(|m| m.get(fnp_core::INSTANT_NOTIFY_SLUG));
        let canonical_kind = canonical
            .and_then(|r| r.get("target"))
            .and_then(|t| t.get("kind"))
            .and_then(|k| k.as_str())
            .unwrap_or("");
        InstantState {
            enabled: fnp_core::instant_enabled(&gates),
            canonical_present: canonical.is_some(),
            canonical_enabled: canonical
                .and_then(|r| r.get("enabled"))
                .and_then(|e| e.as_bool()),
            legacy_kind_conflict: canonical.is_some() && canonical_kind != "instant",
            other_instant_off: gates
                .iter()
                .filter(|g| {
                    g.kind == Some(fnp_core::TargetKind::Instant)
                        && !g.enabled
                        && g.slug != fnp_core::INSTANT_NOTIFY_SLUG
                })
                .map(|g| g.slug.clone())
                .collect(),
            global_enabled: self.row_enabled("global").unwrap_or(true),
            scheduled_enabled: fnp_core::scheduled_enabled(&gates),
        }
    }

    /// M1 boundary: only `enabled` + `updated_at` change on the row.
    pub fn set_enabled(&mut self, slug: &str, enabled: bool, now: &str) -> Result<(), SwitchError> {
        let row = self
            .switches_mut()
            .get_mut(slug)
            .ok_or_else(|| SwitchError::UnknownSlug(slug.to_string()))?;
        let obj = row
            .as_object_mut()
            .ok_or_else(|| SwitchError::Parse(format!("switch {slug} row is not an object")))?;
        obj.insert("enabled".into(), Json::Bool(enabled));
        obj.insert("updated_at".into(), Json::String(now.to_string()));
        Ok(())
    }

    /// Simple-mode big switch (SPEC §1.3). Off creates the canonical
    /// entity on first use; on only flips the canonical entity.
    /// Returns true when the document changed.
    pub fn set_instant_notify(&mut self, enabled: bool, now: &str) -> Result<bool, SwitchError> {
        let state = self.instant_state();
        if state.legacy_kind_conflict {
            let kind = self
                .switches()
                .and_then(|m| m.get(fnp_core::INSTANT_NOTIFY_SLUG))
                .and_then(|r| r.get("target"))
                .and_then(|t| t.get("kind"))
                .and_then(|k| k.as_str())
                .unwrap_or("")
                .to_string();
            return Err(SwitchError::InstantKindConflict { kind });
        }
        if state.canonical_present {
            if state.canonical_enabled == Some(enabled) {
                return Ok(false);
            }
            self.set_enabled(fnp_core::INSTANT_NOTIFY_SLUG, enabled, now)?;
            return Ok(true);
        }
        if enabled {
            // No entity = gate on. Fresh installs never pre-create.
            return Ok(false);
        }
        let aid = self.alloc_custom_aid();
        self.switches_mut().insert(
            fnp_core::INSTANT_NOTIFY_SLUG.to_string(),
            json!({
                "name": "变动通知",
                "type": "custom",
                "target": {"kind": "instant", "id": ""},
                "enabled": false,
                "updated_at": now,
                "aid": aid
            }),
        );
        Ok(true)
    }

    /// Camera reconciliation creation only (M1 boundary): existing rows
    /// untouched, disappeared cameras are NOT pruned in R1.
    pub fn reconcile_cameras(
        &mut self,
        camera_ids: &[String],
        now: &str,
    ) -> Result<Vec<String>, SwitchError> {
        let mut created = Vec::new();
        for id in camera_ids {
            if id.is_empty()
                || !id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                return Err(SwitchError::InvalidCameraId(id.clone()));
            }
            let slug = format!("camera_{id}");
            if self
                .switches()
                .map(|m| m.contains_key(&slug))
                .unwrap_or(false)
            {
                continue;
            }
            let aid = self.alloc_camera_aid();
            self.switches_mut().insert(
                slug.clone(),
                json!({
                    "name": id,
                    "type": "camera",
                    "target": {"kind": "camera", "id": id},
                    "enabled": true,
                    "updated_at": now,
                    "aid": aid
                }),
            );
            created.push(slug);
        }
        Ok(created)
    }

    fn counter(&self, key: &str, floor: u64) -> u64 {
        let stored = self.root.get(key).and_then(|v| v.as_u64()).unwrap_or(floor);
        // High-water mark must also clear every aid already in use in
        // its own pool (camera 10-99, custom/scene/sensor 100+), in case
        // a hand-edited file lowered the counter. Aids never reuse.
        let in_pool = |aid: u64| {
            if floor == 10 {
                (10..=99).contains(&aid)
            } else {
                aid >= 100
            }
        };
        let mut max_used = 0u64;
        if let Some(m) = self.switches() {
            for row in m.values() {
                if let Some(aid) = row.get("aid").and_then(|a| a.as_u64()) {
                    if in_pool(aid) {
                        max_used = max_used.max(aid);
                    }
                }
            }
        }
        for section in ["scenes", "sensors"] {
            if let Some(m) = self.root.get(section).and_then(|s| s.as_object()) {
                for row in m.values() {
                    if let Some(aid) = row.get("aid").and_then(|a| a.as_u64()) {
                        if in_pool(aid) {
                            max_used = max_used.max(aid);
                        }
                    }
                }
            }
        }
        stored.max(floor).max(max_used + 1)
    }

    fn alloc_custom_aid(&mut self) -> u64 {
        let aid = self.counter("next_custom_aid", 100);
        self.root
            .as_object_mut()
            .expect("root object")
            .insert("next_custom_aid".into(), Json::from(aid + 1));
        aid
    }

    fn alloc_camera_aid(&mut self) -> u64 {
        let next = self.counter("next_camera_aid", 10);
        if next <= 99 {
            self.root
                .as_object_mut()
                .expect("root object")
                .insert("next_camera_aid".into(), Json::from(next + 1));
            next
        } else {
            // Camera pool exhausted: overflow into the custom pool (Go).
            self.alloc_custom_aid()
        }
    }
}
