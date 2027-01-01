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
    /// Reconcile request beyond the safety caps (count/id length/rows).
    TooManyCameras(String),
    /// File changed on disk since load; refusing to overwrite.
    ExternalChange,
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
            Self::TooManyCameras(m) => write!(f, "camera reconcile refused: {m}"),
            Self::ExternalChange => write!(
                f,
                "switches.json changed on disk since it was loaded; reload before writing"
            ),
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
    /// Hash of the file contents as loaded/last written.
    loaded_hash: Option<String>,
}

/// Reconcile safety caps: the camera list is client-supplied until
/// R2 wires the server-side Frigate list, so it must not be able to
/// burn aid space or grow switches.json without bound.
pub const MAX_RECONCILE_IDS: usize = 256;
pub const MAX_CAMERA_ID_LEN: usize = 57; // camera_<id> slug <= 64
pub const MAX_SWITCH_ROWS: usize = 1024;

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
            loaded_hash: None,
        }
    }

    pub fn load_str(text: &str) -> Result<Self, SwitchError> {
        let root: Json =
            serde_json::from_str(text).map_err(|e| SwitchError::Parse(e.to_string()))?;
        crate::reject_duplicate_keys(text).map_err(SwitchError::Parse)?;
        let obj = root
            .as_object()
            .ok_or_else(|| SwitchError::Parse("root is not an object".into()))?;
        // Shape validation at load: a malformed section must refuse
        // startup with a named error, not panic on first use (and
        // poison the API mutex for every later request).
        for section in ["switches", "scenes", "sensors"] {
            if let Some(node) = obj.get(section) {
                let rows = node.as_object().ok_or_else(|| {
                    SwitchError::Parse(format!(
                        "{section} must be an object, got {}; fix switches.json or move it aside",
                        json_type(node)
                    ))
                })?;
                for (slug, row) in rows {
                    if !row.is_object() {
                        return Err(SwitchError::Parse(format!(
                            "{section}.{slug} row must be an object"
                        )));
                    }
                }
            }
        }
        for counter in ["next_camera_aid", "next_custom_aid", "version"] {
            if let Some(node) = obj.get(counter) {
                if node.as_u64().is_none() {
                    return Err(SwitchError::Parse(format!(
                        "{counter} must be a non-negative integer"
                    )));
                }
            }
        }
        Ok(Self {
            loaded_hash: Some(crate::content_hash(text)),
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

    pub fn save(&mut self) -> Result<(), SwitchError> {
        if let Some(path) = self.path.clone() {
            match std::fs::read_to_string(&path) {
                Ok(on_disk) => {
                    if self.loaded_hash.as_deref() != Some(crate::content_hash(&on_disk).as_str()) {
                        return Err(SwitchError::ExternalChange);
                    }
                    crate::write_backup(&path, &on_disk);
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if self.loaded_hash.is_some() {
                        return Err(SwitchError::ExternalChange);
                    }
                }
                Err(e) => return Err(SwitchError::Io(e)),
            }
            let text = serde_json::to_string_pretty(&self.root)
                .map_err(|e| SwitchError::Parse(e.to_string()))?;
            let text = format!("{text}\n");
            crate::atomic_write_0600(&path, text.as_bytes()).map_err(SwitchError::Io)?;
            self.loaded_hash = Some(crate::content_hash(&text));
            self.existed_on_disk = true;
        }
        Ok(())
    }

    fn switches(&self) -> Option<&Map<String, Json>> {
        self.root.get("switches").and_then(|s| s.as_object())
    }
    fn switches_mut(&mut self) -> Result<&mut Map<String, Json>, SwitchError> {
        let root = self
            .root
            .as_object_mut()
            .ok_or_else(|| SwitchError::Parse("root is not an object".into()))?;
        root.entry("switches")
            .or_insert_with(|| Json::Object(Map::new()))
            .as_object_mut()
            .ok_or_else(|| SwitchError::Parse("switches is not an object".into()))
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
                        target_id: row
                            .get("target")
                            .and_then(|t| t.get("id"))
                            .and_then(|k| k.as_str())
                            .unwrap_or_default()
                            .to_string(),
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
            .switches_mut()?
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
        let aid = self.alloc_custom_aid()?;
        self.switches_mut()?.insert(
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
        // Validate the whole request before mutating anything: a
        // part-valid list must not leave earlier rows in memory to be
        // persisted by the next unrelated save.
        if camera_ids.len() > MAX_RECONCILE_IDS {
            return Err(SwitchError::TooManyCameras(format!(
                "{} ids exceeds the {MAX_RECONCILE_IDS} cap",
                camera_ids.len()
            )));
        }
        let mut seen = std::collections::HashSet::new();
        for id in camera_ids {
            if id.is_empty()
                || id.len() > MAX_CAMERA_ID_LEN
                || !id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                return Err(SwitchError::InvalidCameraId(id.clone()));
            }
            seen.insert(id.as_str());
        }
        let existing_rows = self.switches().map(|m| m.len()).unwrap_or(0);
        let new_count = seen
            .iter()
            .filter(|id| {
                !self
                    .switches()
                    .map(|m| m.contains_key(&format!("camera_{id}")))
                    .unwrap_or(false)
            })
            .count();
        if existing_rows + new_count > MAX_SWITCH_ROWS {
            return Err(SwitchError::TooManyCameras(format!(
                "would exceed {MAX_SWITCH_ROWS} switch rows"
            )));
        }
        // Apply on a clone; swap in only on full success.
        let mut work = self.clone();
        let mut created = Vec::new();
        for id in camera_ids {
            let slug = format!("camera_{id}");
            if work
                .switches()
                .map(|m| m.contains_key(&slug))
                .unwrap_or(false)
            {
                continue;
            }
            let aid = work.alloc_camera_aid()?;
            work.switches_mut()?.insert(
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
        *self = work;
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
                if let Some(aid) = row.get("aid").and_then(aid_value) {
                    if in_pool(aid) {
                        max_used = max_used.max(aid);
                    }
                }
            }
        }
        for section in ["scenes", "sensors"] {
            if let Some(m) = self.root.get(section).and_then(|s| s.as_object()) {
                for row in m.values() {
                    if let Some(aid) = row.get("aid").and_then(aid_value) {
                        if in_pool(aid) {
                            max_used = max_used.max(aid);
                        }
                    }
                }
            }
        }
        stored.max(floor).max(max_used.saturating_add(1))
    }

    fn alloc_custom_aid(&mut self) -> Result<u64, SwitchError> {
        let aid = self.counter("next_custom_aid", 100);
        let next = aid
            .checked_add(1)
            .ok_or_else(|| SwitchError::Parse("custom aid space exhausted".into()))?;
        if let Some(root) = self.root.as_object_mut() {
            root.insert("next_custom_aid".into(), Json::from(next));
        }
        Ok(aid)
    }

    fn alloc_camera_aid(&mut self) -> Result<u64, SwitchError> {
        let next = self.counter("next_camera_aid", 10);
        if next <= 99 {
            if let Some(root) = self.root.as_object_mut() {
                root.insert("next_camera_aid".into(), Json::from(next + 1));
            }
            Ok(next)
        } else {
            // Camera pool exhausted: overflow into the custom pool (Go).
            self.alloc_custom_aid()
        }
    }
}

fn json_type(v: &Json) -> &'static str {
    match v {
        Json::Null => "null",
        Json::Bool(_) => "bool",
        Json::Number(_) => "number",
        Json::String(_) => "string",
        Json::Array(_) => "array",
        Json::Object(_) => "object",
    }
}

/// Aid as stored: integer, or a numeric string in a hand-edited file
/// (counted for the high-water mark so it is never reused).
fn aid_value(v: &Json) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
}

// ---- M2 switch system: CRUD, scenes, sensors, schedules, MQTT ----

/// Custom slug rule (AUDIT-GO §3.3): `^[a-z0-9_]{1,64}$`, never
/// `global`, never the `camera_` prefix (camera slugs are derived).
pub fn valid_custom_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 64
        && slug != "global"
        && !slug.starts_with("camera_")
        && slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

#[derive(Debug, Clone, Serialize)]
pub struct ScheduleEntry {
    /// 1=Monday .. 7=Sunday; empty = every day.
    pub days: Vec<i64>,
    /// "HH:MM" local.
    pub time: String,
    /// Action: true = switch on, false = switch off.
    pub enabled: bool,
    /// Plan entry active (paused entries never fire).
    pub active: bool,
}

impl SwitchesDoc {
    fn section_mut(&mut self, section: &str) -> Result<&mut Map<String, Json>, SwitchError> {
        let root = self
            .root
            .as_object_mut()
            .ok_or_else(|| SwitchError::Parse("root is not an object".into()))?;
        root.entry(section.to_string())
            .or_insert_with(|| Json::Object(Map::new()))
            .as_object_mut()
            .ok_or_else(|| SwitchError::Parse(format!("{section} is not an object")))
    }

    pub fn switch_row(&self, slug: &str) -> Option<Json> {
        self.switches().and_then(|m| m.get(slug)).cloned()
    }

    /// Create a custom switch (instant/scheduled/channel/camera/all
    /// target kinds). Aid from the custom high-water pool.
    #[allow(clippy::too_many_arguments)]
    pub fn create_custom(
        &mut self,
        slug: &str,
        name: &str,
        target_kind: &str,
        target_id: &str,
        enabled: bool,
        homekit_hidden: bool,
        now: &str,
    ) -> Result<Json, SwitchError> {
        if !valid_custom_slug(slug) {
            return Err(SwitchError::Parse(format!(
                "invalid slug {slug:?}: must match ^[a-z0-9_]{{1,64}}$, not global/camera_*"
            )));
        }
        if self.switches().is_some_and(|m| m.contains_key(slug)) {
            return Err(SwitchError::Parse(format!(
                "switch {slug:?} already exists"
            )));
        }
        let kind = fnp_core::TargetKind::parse(target_kind).ok_or_else(|| {
            SwitchError::Parse(format!(
                "invalid target kind {target_kind:?}: all|camera|channel|instant|scheduled"
            ))
        })?;
        match kind {
            fnp_core::TargetKind::Camera if target_id.is_empty() => {
                return Err(SwitchError::Parse(
                    "camera target requires target id (camera id)".into(),
                ));
            }
            fnp_core::TargetKind::Channel => {
                let (provider, index) = target_id.rsplit_once('#').ok_or_else(|| {
                    SwitchError::Parse("channel target id must be provider#index".into())
                })?;
                if !fnp_core::is_provider(provider) || index.parse::<usize>().is_err() {
                    return Err(SwitchError::Parse(format!(
                        "invalid channel target {target_id:?}"
                    )));
                }
            }
            _ => {}
        }
        if self.switches().map(|m| m.len()).unwrap_or(0) >= MAX_SWITCH_ROWS {
            return Err(SwitchError::TooManyCameras("switch row cap reached".into()));
        }
        let aid = self.alloc_custom_aid()?;
        let row = json!({
            "name": if name.is_empty() { slug } else { name },
            "type": "custom",
            "target": {"kind": target_kind, "id": target_id},
            "enabled": enabled,
            "homekit_hidden": homekit_hidden,
            "updated_at": now,
            "aid": aid
        });
        self.switches_mut()?.insert(slug.to_string(), row.clone());
        Ok(row)
    }

    /// Rename / hide / retarget a custom switch. Slug and aid never
    /// change (MQTT topic + HomeKit identity anchors).
    pub fn update_custom(
        &mut self,
        slug: &str,
        name: Option<&str>,
        homekit_hidden: Option<bool>,
        now: &str,
    ) -> Result<Json, SwitchError> {
        let row = self
            .switches_mut()?
            .get_mut(slug)
            .ok_or_else(|| SwitchError::UnknownSlug(slug.to_string()))?;
        let obj = row
            .as_object_mut()
            .ok_or_else(|| SwitchError::Parse(format!("switch {slug} row is not an object")))?;
        if let Some(name) = name {
            if name.trim().is_empty() {
                return Err(SwitchError::Parse("name must not be empty".into()));
            }
            obj.insert("name".into(), Json::String(name.to_string()));
        }
        if let Some(hidden) = homekit_hidden {
            obj.insert("homekit_hidden".into(), Json::Bool(hidden));
        }
        obj.insert("updated_at".into(), Json::String(now.to_string()));
        Ok(row.clone())
    }

    /// Delete a custom switch. `global` and `camera_*` rows are
    /// system-owned and cannot be deleted here (camera rows prune
    /// via reconciliation when the camera disappears).
    pub fn delete_custom(&mut self, slug: &str) -> Result<Json, SwitchError> {
        if slug == "global" || slug.starts_with("camera_") {
            return Err(SwitchError::Parse(format!(
                "switch {slug:?} is system-owned and cannot be deleted"
            )));
        }
        self.switches_mut()?
            .remove(slug)
            .ok_or_else(|| SwitchError::UnknownSlug(slug.to_string()))
    }

    // -- scenes -------------------------------------------------------
    pub fn scene_row(&self, slug: &str) -> Option<Json> {
        self.root.get("scenes").and_then(|s| s.get(slug)).cloned()
    }

    /// Reflected scene state: ON only when every member switch is in
    /// its target state (AUDIT-GO §1.4). Empty scene = OFF.
    pub fn scene_state(&self, slug: &str) -> Option<bool> {
        let scene = self.scene_row(slug)?;
        let actions = scene.get("actions").and_then(|a| a.as_array())?;
        if actions.is_empty() {
            return Some(false);
        }
        Some(actions.iter().all(|action| {
            let member = action.get("slug").and_then(|v| v.as_str()).unwrap_or("");
            let want = action
                .get("enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            self.row_enabled(member) == Some(want)
        }))
    }

    pub fn upsert_scene(
        &mut self,
        slug: &str,
        name: &str,
        actions: &[(String, bool)],
        frigate_profile: Option<&str>,
        homekit_hidden: Option<bool>,
        now: &str,
    ) -> Result<Json, SwitchError> {
        if !valid_custom_slug(slug) {
            return Err(SwitchError::Parse(format!("invalid scene slug {slug:?}")));
        }
        if actions.len() > 32 {
            return Err(SwitchError::Parse("scene actions capped at 32".into()));
        }
        for (member, _) in actions {
            if self.switch_row(member).is_none() {
                return Err(SwitchError::UnknownSlug(member.clone()));
            }
        }
        let existing_aid = self.scene_row(slug).and_then(|r| r.get("aid").cloned());
        let aid = match existing_aid {
            Some(aid) => aid,
            None => Json::from(self.alloc_custom_aid()?),
        };
        let mut row = json!({
            "name": if name.is_empty() { slug } else { name },
            "actions": actions.iter().map(|(member, enabled)| json!({"slug": member, "enabled": enabled})).collect::<Vec<_>>(),
            "updated_at": now,
            "aid": aid
        });
        if let Some(profile) = frigate_profile {
            row["frigate_profile"] = json!(profile);
        }
        if let Some(hidden) = homekit_hidden {
            row["homekit_hidden"] = json!(hidden);
        }
        // Preserve unknown fields of an existing scene row.
        if let Some(old) = self.scene_row(slug) {
            if let (Some(new_obj), Some(old_obj)) = (row.as_object_mut(), old.as_object()) {
                for (key, value) in old_obj {
                    new_obj.entry(key.clone()).or_insert_with(|| value.clone());
                }
            }
        }
        self.section_mut("scenes")?
            .insert(slug.to_string(), row.clone());
        Ok(row)
    }

    pub fn delete_scene(&mut self, slug: &str) -> Result<Json, SwitchError> {
        self.section_mut("scenes")?
            .remove(slug)
            .ok_or_else(|| SwitchError::UnknownSlug(slug.to_string()))
    }

    /// Activate a scene: apply every member target state. Turning a
    /// scene OFF is a no-op that only re-pushes reflected state.
    /// Returns (changed slugs, frigate_profile to publish if bound).
    pub fn activate_scene(
        &mut self,
        slug: &str,
        on: bool,
        now: &str,
    ) -> Result<(Vec<String>, Option<String>), SwitchError> {
        let scene = self
            .scene_row(slug)
            .ok_or_else(|| SwitchError::UnknownSlug(slug.to_string()))?;
        if !on {
            return Ok((Vec::new(), None));
        }
        let actions: Vec<(String, bool)> = scene
            .get("actions")
            .and_then(|a| a.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|a| {
                        Some((
                            a.get("slug")?.as_str()?.to_string(),
                            a.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut changed = Vec::new();
        for (member, enabled) in actions {
            if self.row_enabled(&member) != Some(enabled) {
                self.set_enabled(&member, enabled, now)?;
                changed.push(member);
            }
        }
        let profile = scene
            .get("frigate_profile")
            .and_then(|v| v.as_str())
            .filter(|p| !p.is_empty())
            .map(str::to_string);
        Ok((changed, profile))
    }

    // -- sensors ------------------------------------------------------
    pub fn upsert_sensor(
        &mut self,
        camera: &str,
        enabled: bool,
        homekit_hidden: Option<bool>,
        now: &str,
    ) -> Result<Json, SwitchError> {
        if camera.is_empty() || camera.len() > MAX_CAMERA_ID_LEN {
            return Err(SwitchError::InvalidCameraId(camera.to_string()));
        }
        let existing = self
            .root
            .get("sensors")
            .and_then(|s| s.get(camera))
            .cloned();
        let aid = match existing.as_ref().and_then(|r| r.get("aid").cloned()) {
            Some(aid) => aid,
            None => Json::from(self.alloc_custom_aid()?),
        };
        let mut row = existing.unwrap_or_else(|| json!({}));
        if let Some(obj) = row.as_object_mut() {
            obj.insert("enabled".into(), Json::Bool(enabled));
            obj.insert("aid".into(), aid);
            obj.insert("updated_at".into(), Json::String(now.to_string()));
            if let Some(hidden) = homekit_hidden {
                obj.insert("homekit_hidden".into(), Json::Bool(hidden));
            }
        }
        self.section_mut("sensors")?
            .insert(camera.to_string(), row.clone());
        Ok(row)
    }

    pub fn delete_sensor(&mut self, camera: &str) -> Result<Json, SwitchError> {
        self.section_mut("sensors")?
            .remove(camera)
            .ok_or_else(|| SwitchError::UnknownSlug(camera.to_string()))
    }

    pub fn set_motion_reset_seconds(&mut self, seconds: i64) -> Result<(), SwitchError> {
        if !(1..=3600).contains(&seconds) {
            return Err(SwitchError::Parse(
                "motion_reset_seconds must be 1..=3600".into(),
            ));
        }
        if let Some(root) = self.root.as_object_mut() {
            root.insert("motion_reset_seconds".into(), Json::from(seconds));
        }
        Ok(())
    }

    pub fn motion_reset_seconds(&self) -> i64 {
        self.root
            .get("motion_reset_seconds")
            .and_then(|v| v.as_i64())
            .unwrap_or(60)
            .clamp(1, 3600)
    }

    // -- per-switch schedules -----------------------------------------
    pub fn switch_schedule(&self, slug: &str) -> Vec<ScheduleEntry> {
        self.switch_row(slug)
            .and_then(|r| r.get("schedule").cloned())
            .and_then(|s| s.as_array().cloned())
            .map(|arr| {
                arr.iter()
                    .map(|e| ScheduleEntry {
                        days: e
                            .get("days")
                            .and_then(|v| v.as_array())
                            .map(|a| a.iter().filter_map(|d| d.as_i64()).collect())
                            .unwrap_or_default(),
                        time: e
                            .get("time")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string(),
                        enabled: e.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true),
                        active: e.get("active").and_then(|v| v.as_bool()).unwrap_or(true),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn set_switch_schedule(
        &mut self,
        slug: &str,
        entries: &[ScheduleEntry],
        now: &str,
    ) -> Result<(), SwitchError> {
        if entries.len() > 64 {
            return Err(SwitchError::Parse("schedule entries capped at 64".into()));
        }
        for entry in entries {
            if fnp_core::judge::parse_hhmm(&entry.time).is_none() {
                return Err(SwitchError::Parse(format!(
                    "invalid schedule time {:?} (HH:MM)",
                    entry.time
                )));
            }
            if entry.days.iter().any(|d| !(1..=7).contains(d)) {
                return Err(SwitchError::Parse(
                    "schedule days must be 1..=7 (Mon..Sun)".into(),
                ));
            }
        }
        let row = self
            .switches_mut()?
            .get_mut(slug)
            .ok_or_else(|| SwitchError::UnknownSlug(slug.to_string()))?;
        let obj = row
            .as_object_mut()
            .ok_or_else(|| SwitchError::Parse(format!("switch {slug} row is not an object")))?;
        obj.insert(
            "schedule".into(),
            json!(
                entries
                    .iter()
                    .map(|e| json!({
                        "days": e.days, "time": e.time,
                        "enabled": e.enabled, "active": e.active
                    }))
                    .collect::<Vec<_>>()
            ),
        );
        obj.insert("updated_at".into(), Json::String(now.to_string()));
        Ok(())
    }

    /// Schedule flips due at local (weekday, minute): the latest
    /// active entry at or before now today whose slot was not yet
    /// applied. Catch-up after downtime fires once; a slot already
    /// applied never re-fires, and applying records the slot so a
    /// later manual flip is not overwritten by the same slot.
    /// Returns (slug, enabled, slot_key).
    pub fn due_schedule_flips(
        &self,
        weekday: i64,
        minute_of_day: i64,
        date_days: i64,
    ) -> Vec<(String, bool, String)> {
        let applied = self
            .root
            .get("schedule_last_applied")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        let mut out = Vec::new();
        let Some(switches) = self.switches() else {
            return out;
        };
        for slug in switches.keys() {
            let entries = self.switch_schedule(slug);
            let mut latest: Option<(i64, bool, String)> = None;
            for entry in &entries {
                if !entry.active {
                    continue;
                }
                if !entry.days.is_empty() && !entry.days.contains(&weekday) {
                    continue;
                }
                let Some(minute) = fnp_core::judge::parse_hhmm(&entry.time) else {
                    continue;
                };
                if minute > minute_of_day {
                    continue;
                }
                let slot = format!("{date_days}@{}", entry.time);
                if latest.as_ref().is_none_or(|(m, _, _)| minute >= *m) {
                    latest = Some((minute, entry.enabled, slot));
                }
            }
            if let Some((_, enabled, slot)) = latest {
                let last = applied.get(slug).and_then(|v| v.as_str()).unwrap_or("");
                if last != slot && self.row_enabled(slug) != Some(enabled) {
                    out.push((slug.clone(), enabled, slot));
                } else if last != slot {
                    // Already in target state: still record the slot
                    // via a no-op flip marker (enabled = current).
                    out.push((slug.clone(), enabled, slot));
                }
            }
        }
        out
    }

    pub fn mark_schedule_applied(&mut self, slug: &str, slot: &str) {
        if let Some(root) = self.root.as_object_mut() {
            let applied = root
                .entry("schedule_last_applied".to_string())
                .or_insert_with(|| Json::Object(Map::new()));
            if let Some(obj) = applied.as_object_mut() {
                obj.insert(slug.to_string(), Json::String(slot.to_string()));
            }
        }
    }
}

/// Controls MQTT topics (AUDIT-GO §3.3, verbatim). Payloads are
/// `ON`/`OFF`; available is `online`/`offline` (LWT same topic).
pub fn switch_state_topic(prefix: &str, slug: &str) -> String {
    format!("{}/switch/{slug}/state", prefix.trim_end_matches('/'))
}
pub fn switch_set_topic(prefix: &str, slug: &str) -> String {
    format!("{}/switch/{slug}/set", prefix.trim_end_matches('/'))
}
pub fn scene_state_topic(prefix: &str, slug: &str) -> String {
    format!("{}/scene/{slug}/state", prefix.trim_end_matches('/'))
}
pub fn scene_set_topic(prefix: &str, slug: &str) -> String {
    format!("{}/scene/{slug}/set", prefix.trim_end_matches('/'))
}
pub fn sensor_motion_topic(prefix: &str, camera: &str) -> String {
    format!("{}/sensor/{camera}/motion", prefix.trim_end_matches('/'))
}
pub fn available_topic(prefix: &str) -> String {
    format!("{}/available", prefix.trim_end_matches('/'))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlsCommand {
    Switch { slug: String, enabled: bool },
    Scene { slug: String, on: bool },
}

/// Parse an inbound controls command. Payloads accept ON/OFF,
/// true/false, 1/0 (case-insensitive); anything else is ignored.
pub fn parse_controls_command(
    prefix: &str,
    topic: &str,
    payload: &[u8],
) -> Option<ControlsCommand> {
    let enabled = match String::from_utf8_lossy(payload)
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "on" | "true" | "1" => true,
        "off" | "false" | "0" => false,
        _ => return None,
    };
    let rest = topic
        .strip_prefix(prefix.trim_end_matches('/'))?
        .strip_prefix('/')?;
    if let Some(slug) = rest
        .strip_prefix("switch/")
        .and_then(|r| r.strip_suffix("/set"))
    {
        if !slug.is_empty() && !slug.contains('/') {
            return Some(ControlsCommand::Switch {
                slug: slug.to_string(),
                enabled,
            });
        }
    }
    if let Some(slug) = rest
        .strip_prefix("scene/")
        .and_then(|r| r.strip_suffix("/set"))
    {
        if !slug.is_empty() && !slug.contains('/') {
            return Some(ControlsCommand::Scene {
                slug: slug.to_string(),
                on: enabled,
            });
        }
    }
    None
}

fn ha_device() -> Json {
    json!({
        "identifiers": ["frigate-notify-plus"],
        "name": "Frigate Notify Plus",
        "manufacturer": "Frigate Notify Plus",
        "model": "FNP-Bridge",
    })
}

/// Home Assistant MQTT discovery payloads (retained). AUDIT-GO §3.3
/// fixes the state/command topics; discovery follows the standard
/// HA schema with stable unique_ids derived from slug/camera so HA
/// entities never rebuild across upgrades (SPEC §6.3). Deleting an
/// entity publishes an empty retained payload on its config topic.
pub fn ha_discovery_messages(doc: &SwitchesDoc, prefix: &str) -> Vec<(String, Vec<u8>)> {
    let mut out: Vec<(String, Vec<u8>)> = Vec::new();
    let available = available_topic(prefix);
    if let Some(switches) = doc.switches() {
        for (slug, row) in switches {
            let name = row
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(slug.as_str());
            let payload = json!({
                "name": name,
                "unique_id": format!("frigate_notify_plus_switch_{slug}"),
                "state_topic": switch_state_topic(prefix, slug),
                "command_topic": switch_set_topic(prefix, slug),
                "payload_on": "ON",
                "payload_off": "OFF",
                "availability_topic": available,
                "payload_available": "online",
                "payload_not_available": "offline",
                "device": ha_device(),
            });
            out.push((
                format!("homeassistant/switch/frigate_notify_plus_{slug}/config"),
                serde_json::to_vec(&payload).unwrap_or_default(),
            ));
        }
    }
    if let Some(scenes) = doc.root.get("scenes").and_then(|s| s.as_object()) {
        for (slug, row) in scenes {
            let name = row
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(slug.as_str());
            let payload = json!({
                "name": name,
                "unique_id": format!("frigate_notify_plus_scene_{slug}"),
                "state_topic": scene_state_topic(prefix, slug),
                "command_topic": scene_set_topic(prefix, slug),
                "payload_on": "ON",
                "payload_off": "OFF",
                "availability_topic": available,
                "payload_available": "online",
                "payload_not_available": "offline",
                "device": ha_device(),
            });
            out.push((
                format!("homeassistant/switch/frigate_notify_plus_scene_{slug}/config"),
                serde_json::to_vec(&payload).unwrap_or_default(),
            ));
        }
    }
    if let Some(sensors) = doc.root.get("sensors").and_then(|s| s.as_object()) {
        for (camera, row) in sensors {
            if row.get("enabled").and_then(|v| v.as_bool()) == Some(false) {
                continue;
            }
            let payload = json!({
                "name": format!("{camera} motion"),
                "unique_id": format!("frigate_notify_plus_sensor_{camera}"),
                "state_topic": sensor_motion_topic(prefix, camera),
                "payload_on": "ON",
                "payload_off": "OFF",
                "device_class": "motion",
                "availability_topic": available,
                "payload_available": "online",
                "payload_not_available": "offline",
                "device": ha_device(),
            });
            out.push((
                format!("homeassistant/binary_sensor/frigate_notify_plus_{camera}/config"),
                serde_json::to_vec(&payload).unwrap_or_default(),
            ));
        }
    }
    out
}

/// Retained state messages for every switch/scene/sensor plus
/// availability (published on ConnAck and after every change).
/// `motion` maps camera -> currently-detected.
pub fn retained_messages(
    doc: &SwitchesDoc,
    prefix: &str,
    motion: &std::collections::BTreeMap<String, bool>,
) -> Vec<(String, Vec<u8>)> {
    let mut out = vec![(available_topic(prefix), b"online".to_vec())];
    for gate in doc.gates() {
        out.push((
            switch_state_topic(prefix, &gate.slug),
            if gate.enabled {
                b"ON".to_vec()
            } else {
                b"OFF".to_vec()
            },
        ));
    }
    if let Some(scenes) = doc.root.get("scenes").and_then(|s| s.as_object()) {
        for slug in scenes.keys() {
            let on = doc.scene_state(slug).unwrap_or(false);
            out.push((
                scene_state_topic(prefix, slug),
                if on { b"ON".to_vec() } else { b"OFF".to_vec() },
            ));
        }
    }
    if let Some(sensors) = doc.root.get("sensors").and_then(|s| s.as_object()) {
        for (camera, row) in sensors {
            if row.get("enabled").and_then(|v| v.as_bool()) == Some(false) {
                continue;
            }
            let on = motion.get(camera).copied().unwrap_or(false);
            out.push((
                sensor_motion_topic(prefix, camera),
                if on { b"ON".to_vec() } else { b"OFF".to_vec() },
            ));
        }
    }
    out
}

/// Empty retained payloads clearing a deleted entity everywhere.
pub fn clear_messages(prefix: &str, kind: &str, slug: &str) -> Vec<(String, Vec<u8>)> {
    match kind {
        "scene" => vec![
            (scene_state_topic(prefix, slug), Vec::new()),
            (
                format!("homeassistant/switch/frigate_notify_plus_scene_{slug}/config"),
                Vec::new(),
            ),
        ],
        "sensor" => vec![
            (sensor_motion_topic(prefix, slug), Vec::new()),
            (
                format!("homeassistant/binary_sensor/frigate_notify_plus_{slug}/config"),
                Vec::new(),
            ),
        ],
        _ => vec![
            (switch_state_topic(prefix, slug), Vec::new()),
            (
                format!("homeassistant/switch/frigate_notify_plus_{slug}/config"),
                Vec::new(),
            ),
        ],
    }
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod m2_tests {
    use super::*;

    #[test]
    fn custom_scene_sensor_schedule_crud() {
        let mut doc = SwitchesDoc::fresh();
        let now = "2027-01-01T00:00:00Z";
        doc.create_custom("night_instant", "夜间", "instant", "", false, false, now)
            .unwrap();
        assert!(
            doc.create_custom("global", "x", "all", "", true, false, now)
                .is_err()
        );
        assert!(
            doc.create_custom("camera_front", "x", "all", "", true, false, now)
                .is_err()
        );
        assert!(
            doc.create_custom("Bad-Slug", "x", "all", "", true, false, now)
                .is_err()
        );
        doc.create_custom("chan", "渠道", "channel", "telegram#0", true, false, now)
            .unwrap();
        assert!(
            doc.create_custom("chan2", "x", "channel", "nope#0", true, false, now)
                .is_err()
        );
        // Scene reflected state + activation + off no-op.
        doc.upsert_scene(
            "away",
            "离家",
            &[("night_instant".into(), true), ("chan".into(), true)],
            Some("away_profile"),
            None,
            now,
        )
        .unwrap();
        assert_eq!(doc.scene_state("away"), Some(false));
        let (changed, profile) = doc.activate_scene("away", true, now).unwrap();
        assert_eq!(changed, vec!["night_instant".to_string()]);
        assert_eq!(profile.as_deref(), Some("away_profile"));
        assert_eq!(doc.scene_state("away"), Some(true));
        let (changed, _) = doc.activate_scene("away", false, now).unwrap();
        assert!(changed.is_empty());
        assert_eq!(doc.scene_state("away"), Some(true));
        // Sensor + schedule.
        doc.upsert_sensor("front", true, None, now).unwrap();
        doc.set_switch_schedule(
            "night_instant",
            &[ScheduleEntry {
                days: vec![1, 2, 3, 4, 5],
                time: "23:00".into(),
                enabled: false,
                active: true,
            }],
            now,
        )
        .unwrap();
        let due = doc.due_schedule_flips(1, 23 * 60 + 5, 20000);
        assert_eq!(due.len(), 1);
        assert!(!due[0].1);
        doc.mark_schedule_applied("night_instant", &due[0].2);
        // Slot recorded: no re-fire even though state already matches
        // after applying the flip.
        doc.set_enabled("night_instant", false, now).unwrap();
        assert!(doc.due_schedule_flips(1, 23 * 60 + 10, 20000).is_empty());
        assert!(doc.delete_custom("global").is_err());
        doc.delete_custom("chan").unwrap();
    }

    #[test]
    fn topics_and_ha_discovery_verbatim() {
        let mut doc = SwitchesDoc::fresh();
        doc.create_custom(
            "night",
            "Night",
            "instant",
            "",
            true,
            false,
            "2027-01-01T00:00:00Z",
        )
        .unwrap();
        doc.upsert_sensor("front", true, None, "2027-01-01T00:00:00Z")
            .unwrap();
        let retained = retained_messages(&doc, "frigate-notify-plus", &Default::default());
        assert!(retained.contains(&(
            "frigate-notify-plus/available".to_string(),
            b"online".to_vec()
        )));
        assert!(retained.contains(&(
            "frigate-notify-plus/switch/night/state".to_string(),
            b"ON".to_vec()
        )));
        assert!(retained.contains(&(
            "frigate-notify-plus/sensor/front/motion".to_string(),
            b"OFF".to_vec()
        )));
        let discovery = ha_discovery_messages(&doc, "frigate-notify-plus");
        let (topic, payload) = discovery
            .iter()
            .find(|(t, _)| t.contains("switch/frigate_notify_plus_night"))
            .unwrap();
        assert_eq!(
            topic,
            "homeassistant/switch/frigate_notify_plus_night/config"
        );
        let payload: Json = serde_json::from_slice(payload).unwrap();
        assert_eq!(payload["unique_id"], "frigate_notify_plus_switch_night");
        assert_eq!(
            payload["command_topic"],
            "frigate-notify-plus/switch/night/set"
        );
        assert_eq!(
            parse_controls_command(
                "frigate-notify-plus",
                "frigate-notify-plus/scene/away/set",
                b"ON"
            ),
            Some(ControlsCommand::Scene {
                slug: "away".into(),
                on: true
            })
        );
        assert_eq!(
            parse_controls_command(
                "frigate-notify-plus",
                "frigate-notify-plus/switch/x/set",
                b"junk"
            ),
            None
        );
    }
}

/// Canonical scheduled-gate entity slug (mirror of instant_notify;
/// legacy Go slug `scheduled_notify`).
pub const SCHEDULED_NOTIFY_SLUG: &str = "scheduled_notify";

impl SwitchesDoc {
    /// Scheduled big switch: off creates the canonical entity on
    /// first use, on only flips it (same contract as instant).
    pub fn set_scheduled_notify(&mut self, enabled: bool, now: &str) -> Result<bool, SwitchError> {
        let existing = self.switch_row(SCHEDULED_NOTIFY_SLUG);
        if let Some(row) = existing {
            let kind = row
                .get("target")
                .and_then(|t| t.get("kind"))
                .and_then(|k| k.as_str())
                .unwrap_or("");
            if kind != "scheduled" {
                return Err(SwitchError::Parse(format!(
                    "scheduled_notify exists with target kind {kind:?}, not \"scheduled\"; delete and recreate it in advanced mode"
                )));
            }
            if row.get("enabled").and_then(|v| v.as_bool()) == Some(enabled) {
                return Ok(false);
            }
            self.set_enabled(SCHEDULED_NOTIFY_SLUG, enabled, now)?;
            return Ok(true);
        }
        if enabled {
            return Ok(false);
        }
        let aid = self.alloc_custom_aid()?;
        self.switches_mut()?.insert(
            SCHEDULED_NOTIFY_SLUG.to_string(),
            json!({
                "name": "定时推送",
                "type": "custom",
                "target": {"kind": "scheduled", "id": ""},
                "enabled": false,
                "updated_at": now,
                "aid": aid
            }),
        );
        Ok(true)
    }

    /// Channel switch for `provider#index`: flip the existing bound
    /// switch, or create `channel_<provider>_<index>` on first off.
    /// Returns (slug, changed).
    pub fn set_channel_switch(
        &mut self,
        provider: &str,
        index: usize,
        enabled: bool,
        now: &str,
    ) -> Result<(String, bool), SwitchError> {
        if !fnp_core::is_provider(provider) {
            return Err(SwitchError::Parse(format!(
                "unknown channel provider {provider:?}"
            )));
        }
        let target = format!("{provider}#{index}");
        let existing = self
            .gates()
            .into_iter()
            .find(|g| g.kind == Some(fnp_core::TargetKind::Channel) && g.target_id == target);
        if let Some(gate) = existing {
            if gate.enabled == enabled {
                return Ok((gate.slug, false));
            }
            self.set_enabled(&gate.slug, enabled, now)?;
            return Ok((gate.slug, true));
        }
        if enabled {
            return Ok((format!("channel_{provider}_{index}"), false));
        }
        let slug = format!("channel_{provider}_{index}");
        self.create_custom(
            &slug,
            &format!("{provider} #{index}"),
            "channel",
            &target,
            false,
            false,
            now,
        )?;
        Ok((slug, true))
    }
}
