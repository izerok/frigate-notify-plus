//! HomeKit neutral model (SPEC §4.1/§4.4): the accessory snapshot
//! built from `switches.json` + live motion state, and the status
//! shapes shared by the runtime bridge, the API and the console.
//! No HAP protocol code lives here — that is `fnp-homekit-hap`;
//! this crate only decides *which* accessories exist, in which
//! order, with which aid/name/model/serial/value.
//!
//! Secret boundary: [`HomeKitStatus`] is the public shape (it is
//! served by the unauthenticated capabilities endpoint) and never
//! carries the setup code or setup URI. Those live only in
//! [`HomeKitDetail`], which the API serves behind console auth.

use serde::Serialize;
use serde_json::Value as Json;
use std::collections::{BTreeMap, HashSet};

/// Bridge display name (Go parity, hardcoded — there is no config
/// key for it and M4 does not invent one).
pub const BRIDGE_NAME: &str = "Frigate Notify";
/// HAP TCP port (Go parity, hardcoded).
pub const HAP_PORT: u16 = 51826;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessoryKind {
    Bridge,
    Switch,
    Scene,
    MotionSensor,
}

impl AccessoryKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            AccessoryKind::Bridge => "bridge",
            AccessoryKind::Switch => "switch",
            AccessoryKind::Scene => "scene",
            AccessoryKind::MotionSensor => "motion_sensor",
        }
    }
}

/// One accessory as the bridge should publish it. `slug` is the
/// switches.json key (camera id for sensors, `bridge` for aid 1);
/// aid allocation stays with the store's high-water counters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AccessorySnapshot {
    pub aid: u64,
    pub slug: String,
    pub name: String,
    pub kind: AccessoryKind,
    pub model: String,
    pub serial: String,
    pub on: bool,
}

/// Read-only inventory row for the console: every switch/scene/
/// sensor row, including hidden/disabled/invalid ones that are
/// *not* published, with the reason they are held back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AccessoryEntry {
    pub aid: Option<u64>,
    pub slug: String,
    pub name: String,
    pub kind: AccessoryKind,
    pub on: Option<bool>,
    pub hidden: bool,
    pub visible: bool,
    /// Why this row is not published (`hidden`, `sensor_disabled`,
    /// `invalid_aid`, `duplicate_aid`); `None` when visible.
    pub held_back: Option<String>,
}

/// Full snapshot: published accessories in stable order
/// (bridge → global → camera by slug → custom by slug → scenes →
/// sensors; SPEC §4.4, the order feeds configHash), the console
/// inventory, and warnings for rows that had to be skipped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub accessories: Vec<AccessorySnapshot>,
    pub entries: Vec<AccessoryEntry>,
    pub warnings: Vec<String>,
}

fn aid_value(row: &Json) -> Option<u64> {
    match row.get("aid") {
        Some(Json::Number(n)) => n.as_u64(),
        // Hand-edited / Go-era rows may carry the aid as a string;
        // the store's high-water scan counts those too.
        Some(Json::String(s)) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

fn row_name(row: &Json, fallback: &str) -> String {
    row.get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .to_string()
}

fn hidden(row: &Json) -> bool {
    // Missing field = visible (global/camera/instant rows never
    // had the field written).
    row.get("homekit_hidden")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn section<'a>(root: &'a Json, name: &str) -> Vec<(&'a String, &'a Json)> {
    let mut rows: Vec<(&String, &Json)> = root
        .get(name)
        .and_then(|s| s.as_object())
        .map(|m| m.iter().collect())
        .unwrap_or_default();
    rows.sort_by(|a, b| a.0.cmp(b.0));
    rows
}

/// Reflected scene state: ON only when every member switch is in
/// its target state; an empty scene is OFF (Go parity).
fn scene_on(root: &Json, scene: &Json) -> bool {
    let Some(actions) = scene.get("actions").and_then(|a| a.as_array()) else {
        return false;
    };
    if actions.is_empty() {
        return false;
    }
    actions.iter().all(|action| {
        let member = action.get("slug").and_then(|v| v.as_str()).unwrap_or("");
        let want = action
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        root.get("switches")
            .and_then(|s| s.get(member))
            .and_then(|r| r.get("enabled"))
            .and_then(|e| e.as_bool())
            == Some(want)
    })
}

struct Builder {
    snap: Snapshot,
    used_aids: HashSet<u64>,
}

impl Builder {
    /// Register one row. `publish` is the caller's visibility
    /// decision (hidden / sensor-disabled); aid validity is
    /// enforced here, fail-closed: an invalid or duplicate aid is
    /// skipped with a warning, never silently renumbered (that
    /// would break Home automations bound to the aid).
    #[allow(clippy::too_many_arguments)]
    fn push(
        &mut self,
        slug: &str,
        name: String,
        kind: AccessoryKind,
        model: &str,
        serial: String,
        on: bool,
        is_hidden: bool,
        publish: bool,
        held_back: Option<&str>,
        aid: Option<u64>,
    ) {
        // HAP Name limit is 64 chars: truncate one over-long
        // switch/scene/sensor name (with a console-visible
        // warning) instead of letting it fail the whole bridge
        // or freeze every accessory sync (review P1-5). The
        // stored name in switches.json is untouched; renaming
        // to <=64 chars restores the full name in Home.
        let name = if name.chars().count() > 64 {
            self.snap.warnings.push(format!(
                "homekit: {} {slug:?} name is {} chars; truncated to 64 for HomeKit (rename it to shorten)",
                kind.as_str(),
                name.chars().count()
            ));
            name.chars().take(64).collect()
        } else {
            name
        };
        let mut visible = publish;
        let mut reason = held_back.map(str::to_string);
        if visible {
            match aid {
                Some(a) if a > 1 => {
                    if !self.used_aids.insert(a) {
                        visible = false;
                        reason = Some("duplicate_aid".to_string());
                        self.snap.warnings.push(format!(
                            "homekit: {} {slug:?} reuses aid {a}; skipped (fix switches.json, aids are never renumbered automatically)",
                            kind.as_str()
                        ));
                    }
                }
                _ => {
                    visible = false;
                    reason = Some("invalid_aid".to_string());
                    self.snap.warnings.push(format!(
                        "homekit: {} {slug:?} has no valid aid; skipped (fix switches.json)",
                        kind.as_str()
                    ));
                }
            }
        }
        if visible {
            self.snap.accessories.push(AccessorySnapshot {
                aid: aid.unwrap_or_default(),
                slug: slug.to_string(),
                name: name.clone(),
                kind,
                model: model.to_string(),
                serial,
                on,
            });
        }
        self.snap.entries.push(AccessoryEntry {
            aid,
            slug: slug.to_string(),
            name,
            kind,
            on: Some(on),
            hidden: is_hidden,
            visible,
            held_back: reason,
        });
    }
}

/// Build the accessory snapshot from the switches document root
/// and the live motion map (camera → detected). Pure: no IO, no
/// locks; the caller clones root+motion under the store locks
/// (switches → motion order) and diffs outside them.
pub fn build_snapshot(root: &Json, motion: &BTreeMap<String, bool>) -> Snapshot {
    let mut b = Builder {
        snap: Snapshot::default(),
        used_aids: HashSet::from([1]),
    };
    // Bridge (aid 1, protocol constant, not in switches.json).
    b.snap.accessories.push(AccessorySnapshot {
        aid: 1,
        slug: "bridge".to_string(),
        name: BRIDGE_NAME.to_string(),
        kind: AccessoryKind::Bridge,
        model: "FNP-Bridge".to_string(),
        serial: "FNP-BRIDGE-1".to_string(),
        on: false,
    });
    b.snap.entries.push(AccessoryEntry {
        aid: Some(1),
        slug: "bridge".to_string(),
        name: BRIDGE_NAME.to_string(),
        kind: AccessoryKind::Bridge,
        on: None,
        hidden: false,
        visible: true,
        held_back: None,
    });

    // Switches: global → camera (slug order) → custom (slug order).
    let switches = section(root, "switches");
    let rank = |slug: &str, row: &Json| -> u8 {
        match row.get("type").and_then(|v| v.as_str()) {
            Some("global") => 0,
            Some("camera") => 1,
            Some(_) => 2,
            None if slug == "global" => 0,
            None if slug.starts_with("camera_") => 1,
            None => 2,
        }
    };
    let mut ordered = switches;
    ordered.sort_by(|a, c| {
        rank(a.0, a.1)
            .cmp(&rank(c.0, c.1))
            .then_with(|| a.0.cmp(c.0))
    });
    for (slug, row) in ordered {
        let is_hidden = hidden(row);
        b.push(
            slug,
            row_name(row, slug),
            AccessoryKind::Switch,
            "FNP-Switch",
            format!("FNP-{slug}"),
            row.get("enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            is_hidden,
            !is_hidden,
            is_hidden.then_some("hidden"),
            aid_value(row),
        );
    }
    // Scenes (slug order), reflected state.
    for (slug, row) in section(root, "scenes") {
        let is_hidden = hidden(row);
        b.push(
            slug,
            row_name(row, slug),
            AccessoryKind::Scene,
            "FNP-Scene",
            format!("FNP-SCENE-{slug}"),
            scene_on(root, row),
            is_hidden,
            !is_hidden,
            is_hidden.then_some("hidden"),
            aid_value(row),
        );
    }
    // Motion sensors (camera order): only enabled, non-hidden
    // sensors are published (a disabled switch still publishes
    // with On=false; a disabled sensor does not publish at all).
    for (camera, row) in section(root, "sensors") {
        let is_hidden = hidden(row);
        let enabled = row.get("enabled").and_then(|v| v.as_bool()) == Some(true);
        let publish = enabled && !is_hidden;
        let reason = if is_hidden {
            Some("hidden")
        } else if !enabled {
            Some("sensor_disabled")
        } else {
            None
        };
        b.push(
            camera,
            row_name(row, camera),
            AccessoryKind::MotionSensor,
            "FNP-MotionSensor",
            format!("FNP-SENSOR-{camera}"),
            motion.get(camera).copied().unwrap_or(false),
            is_hidden,
            publish,
            reason,
            aid_value(row),
        );
    }
    b.snap
}

/// Public bridge status — safe for the unauthenticated
/// capabilities endpoint: no setup code, no setup URI, no bridge
/// id. `status` is one of `disabled` / `starting` / `unpaired` /
/// `paired` / `error` / `unavailable`.
#[derive(Debug, Clone, Serialize)]
pub struct HomeKitStatus {
    pub available: bool,
    pub enabled: bool,
    pub paired: bool,
    pub pairings: usize,
    pub status: String,
    pub config_number: Option<u16>,
    pub accessory_count: usize,
    pub identity_regenerated: bool,
    pub error: Option<String>,
    pub paired_data_preserved: bool,
    pub message: String,
}

impl HomeKitStatus {
    pub fn disabled() -> Self {
        HomeKitStatus {
            available: false,
            enabled: false,
            paired: false,
            pairings: 0,
            status: "disabled".to_string(),
            config_number: None,
            accessory_count: 0,
            identity_regenerated: false,
            error: None,
            paired_data_preserved: true,
            message: "HomeKit 已关闭（alerts.controls.homekit_enabled=false），配对数据保留"
                .to_string(),
        }
    }
    pub fn unavailable(message: impl Into<String>) -> Self {
        HomeKitStatus {
            available: false,
            enabled: true,
            paired: false,
            pairings: 0,
            status: "unavailable".to_string(),
            config_number: None,
            accessory_count: 0,
            identity_regenerated: false,
            error: None,
            paired_data_preserved: true,
            message: message.into(),
        }
    }
}

/// Authenticated detail: the public status plus the pairing
/// material and the read-only aid inventory. Only ever served
/// behind console auth.
#[derive(Debug, Clone, Serialize)]
pub struct HomeKitDetail {
    #[serde(flatten)]
    pub status: HomeKitStatus,
    pub setup_code: Option<String>,
    pub setup_uri: Option<String>,
    pub bridge_id: Option<String>,
    pub setup_id: Option<String>,
    pub port: Option<u16>,
    pub accessories: Vec<AccessoryEntry>,
    pub warnings: Vec<String>,
}

/// The bridge surface the API/console consume. The runtime owns
/// the real bridge; `NullHomeKit` is the honest not-running
/// implementation for tests and engine-less API use.
pub trait HomeKitBridge: Send + Sync {
    fn status(&self) -> HomeKitStatus;
    fn detail(&self) -> HomeKitDetail {
        HomeKitDetail {
            status: self.status(),
            setup_code: None,
            setup_uri: None,
            bridge_id: None,
            setup_id: None,
            port: None,
            accessories: Vec::new(),
            warnings: Vec::new(),
        }
    }
    fn forget_pairings(&self) -> Result<HomeKitDetail, String>;
    fn reset_identity(&self) -> Result<HomeKitDetail, String>;
}

/// Bridge not running (disabled, engine not started, or failed to
/// start). Pairing data on disk is left byte-identical.
#[derive(Debug, Clone)]
pub struct NullHomeKit {
    pub status: HomeKitStatus,
}

impl Default for NullHomeKit {
    fn default() -> Self {
        NullHomeKit {
            status: HomeKitStatus::unavailable("HomeKit 桥未运行"),
        }
    }
}

impl HomeKitBridge for NullHomeKit {
    fn status(&self) -> HomeKitStatus {
        self.status.clone()
    }
    fn forget_pairings(&self) -> Result<HomeKitDetail, String> {
        Err("homekit bridge is not running".to_string())
    }
    fn reset_identity(&self) -> Result<HomeKitDetail, String> {
        Err("homekit bridge is not running".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn root() -> Json {
        json!({
            "version": 1, "next_camera_aid": 12, "next_custom_aid": 105,
            "switches": {
                "custom_b": {"name": "B", "type": "custom", "enabled": false, "aid": 101, "homekit_hidden": false},
                "global": {"name": "全局通知", "type": "global", "enabled": true, "aid": 2},
                "camera_front": {"name": "Front", "type": "camera", "enabled": true, "aid": 10},
                "camera_back": {"name": "Back", "type": "camera", "enabled": false, "aid": 11},
                "custom_a": {"name": "A", "type": "custom", "enabled": true, "aid": 100},
                "secret": {"name": "S", "type": "custom", "enabled": true, "aid": 102, "homekit_hidden": true}
            },
            "scenes": {
                "night": {"name": "Night", "aid": 103, "actions": [{"slug": "global", "enabled": true}, {"slug": "custom_b", "enabled": false}]},
                "away": {"name": "Away", "aid": 104, "homekit_hidden": true, "actions": []}
            },
            "sensors": {
                "front": {"enabled": true, "aid": 105},
                "back": {"enabled": false, "aid": 106},
                "yard": {"enabled": true, "aid": 107, "homekit_hidden": true}
            }
        })
    }

    #[test]
    fn snapshot_order_hidden_and_sensor_rules() {
        let motion = BTreeMap::from([("front".to_string(), true)]);
        let snap = build_snapshot(&root(), &motion);
        let aids: Vec<u64> = snap.accessories.iter().map(|a| a.aid).collect();
        // bridge, global, cameras by slug, customs by slug, scene, sensor.
        assert_eq!(aids, vec![1, 2, 11, 10, 100, 101, 103, 105]);
        let by_aid = |aid: u64| snap.accessories.iter().find(|a| a.aid == aid).unwrap();
        assert_eq!(by_aid(103).kind, AccessoryKind::Scene);
        assert!(by_aid(103).on, "all members in target state = reflected ON");
        assert_eq!(by_aid(103).serial, "FNP-SCENE-night");
        assert_eq!(by_aid(105).kind, AccessoryKind::MotionSensor);
        assert!(by_aid(105).on);
        assert_eq!(
            by_aid(105).name,
            "front",
            "sensor name falls back to camera id"
        );
        assert!(!by_aid(101).on, "disabled switch still publishes On=false");
        // Inventory keeps held-back rows with reasons.
        let held: Vec<(&str, &str)> = snap
            .entries
            .iter()
            .filter_map(|e| e.held_back.as_deref().map(|r| (e.slug.as_str(), r)))
            .collect();
        assert!(held.contains(&("secret", "hidden")), "{held:?}");
        assert!(held.contains(&("away", "hidden")), "{held:?}");
        assert!(held.contains(&("back", "sensor_disabled")), "{held:?}");
        assert!(held.contains(&("yard", "hidden")), "{held:?}");
        assert!(snap.warnings.is_empty(), "{:?}", snap.warnings);
    }

    #[test]
    fn snapshot_invalid_and_duplicate_aids_fail_closed() {
        let root = json!({
            "switches": {
                "global": {"name": "G", "type": "global", "enabled": true, "aid": 2},
                "dupe": {"name": "D", "type": "custom", "enabled": true, "aid": 2},
                "noaid": {"name": "N", "type": "custom", "enabled": true},
                "bridge_aid": {"name": "B", "type": "custom", "enabled": true, "aid": 1},
                "stringy": {"name": "S", "type": "custom", "enabled": true, "aid": "100"}
            },
            "scenes": {}, "sensors": {}
        });
        let snap = build_snapshot(&root, &BTreeMap::new());
        let aids: Vec<u64> = snap.accessories.iter().map(|a| a.aid).collect();
        assert_eq!(
            aids,
            vec![1, 2, 100],
            "string aid accepted, bad rows skipped"
        );
        assert_eq!(snap.warnings.len(), 3, "{:?}", snap.warnings);
        let reason = |slug: &str| {
            snap.entries
                .iter()
                .find(|e| e.slug == slug)
                .and_then(|e| e.held_back.clone())
        };
        assert_eq!(reason("dupe").as_deref(), Some("duplicate_aid"));
        assert_eq!(reason("noaid").as_deref(), Some("invalid_aid"));
        assert_eq!(reason("bridge_aid").as_deref(), Some("invalid_aid"));
    }

    #[test]
    fn snapshot_long_name_truncated_not_fatal() {
        // P1-5: one >64-char switch name truncates with a
        // warning; every other accessory still publishes.
        let long = "长".repeat(70);
        let root = json!({
            "switches": {
                "global": {"name": "G", "type": "global", "enabled": true, "aid": 2},
                "longy": {"name": long, "type": "custom", "enabled": true, "aid": 100}
            },
            "scenes": {}, "sensors": {}
        });
        let snap = build_snapshot(&root, &BTreeMap::new());
        let aids: Vec<u64> = snap.accessories.iter().map(|a| a.aid).collect();
        assert_eq!(aids, vec![1, 2, 100]);
        let acc = snap.accessories.iter().find(|a| a.aid == 100).unwrap();
        assert_eq!(acc.name.chars().count(), 64);
        assert_eq!(
            snap.warnings.len(),
            1,
            "truncation must be surfaced: {:?}",
            snap.warnings
        );
        assert!(snap.warnings[0].contains("truncated to 64"));
        // Console inventory shows the same truncated name.
        let entry = snap.entries.iter().find(|e| e.slug == "longy").unwrap();
        assert_eq!(entry.name.chars().count(), 64);
        assert!(entry.visible);
    }

    #[test]
    fn public_status_never_carries_setup_material() {
        let status = HomeKitStatus::unavailable("x");
        let text = serde_json::to_string(&status).unwrap();
        for forbidden in ["setup_code", "setup_uri", "bridge_id", "X-HM"] {
            assert!(!text.contains(forbidden), "{forbidden} leaked: {text}");
        }
    }
}
