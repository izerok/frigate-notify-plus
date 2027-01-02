//! Accessory model and the exact `/accessories` layout of the Go product
//! (HOMEKIT-SAMPLE §3, SPEC §4.4). The spike's self-invented layout is
//! void: every accessory has only an AccessoryInformation service
//! (iid 1, characteristics iid 2–7), switch/scene add a Switch service
//! (iid 8, `On` iid 9), motion adds a MotionSensor service (iid 8,
//! type 85, `MotionDetected` iid 9). No Name characteristic inside the
//! Switch/Motion service, no A2 ProtocolInformation on the bridge.

use md5::{Digest, Md5};
use serde_json::{Map, Value};

/// What an accessory is. `Switch` and `Scene` both expose a HAP Switch
/// service; they differ only in the model string the caller passes and
/// in how the runtime interprets writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccessoryKind {
    /// The bridge itself (aid 1, information service only).
    Bridge,
    /// A control switch (Switch service, writable `On`).
    Switch,
    /// A scene (Switch service, writable `On`; runtime semantics differ).
    Scene,
    /// A motion sensor (MotionSensor service, read-only
    /// `MotionDetected`).
    MotionSensor,
}

/// One accessory as the runtime describes it. The caller owns aid
/// allocation (switches.json high-water counters; aids are never
/// reused) and passes model/serial verbatim — the Go product uses
/// `FNP-Switch`/`FNP-Scene`/`FNP-MotionSensor`/`FNP-Bridge` models and
/// `FNP-<slug>` / `FNP-SCENE-<slug>` / `FNP-SENSOR-<camera>` /
/// `FNP-BRIDGE-1` serials. `on` is the initial `On`/`MotionDetected`
/// value (ignored for the bridge).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessoryDef {
    /// HAP accessory id. Bridge is 1; must be non-zero and unique.
    pub aid: u64,
    /// Display name (AccessoryInformation Name, iid 5).
    pub name: String,
    /// Model string (iid 4), e.g. `FNP-Switch`.
    pub model: String,
    /// Serial number string (iid 6), e.g. `FNP-global`.
    pub serial: String,
    /// Accessory kind; decides the second service, if any.
    pub kind: AccessoryKind,
    /// Current boolean value (`On` / `MotionDetected`).
    pub on: bool,
}

/// iid of the writable/readable boolean characteristic on switch,
/// scene and motion accessories.
pub(crate) const IID_VALUE: u64 = 9;
/// iid of the Identify characteristic.
pub(crate) const IID_IDENTIFY: u64 = 2;

const MANUFACTURER: &str = "Frigate Notify Plus";

fn characteristic(iid: u64, ty: &str, perms: &[&str], format: &str, value: Option<Value>) -> Value {
    let mut m = Map::new();
    m.insert("iid".into(), Value::from(iid));
    m.insert("type".into(), Value::from(ty));
    m.insert(
        "perms".into(),
        Value::Array(perms.iter().map(|p| Value::from(*p)).collect()),
    );
    m.insert("format".into(), Value::from(format));
    if let Some(v) = value {
        m.insert("value".into(), v);
    }
    Value::Object(m)
}

fn accessory_json(acc: &AccessoryDef, firmware: &str) -> Value {
    let info = {
        let mut m = Map::new();
        m.insert("iid".into(), Value::from(1u64));
        m.insert("type".into(), Value::from("3E"));
        m.insert(
            "characteristics".into(),
            Value::Array(vec![
                characteristic(2, "14", &["pw"], "bool", None),
                characteristic(3, "20", &["pr"], "string", Some(MANUFACTURER.into())),
                characteristic(4, "21", &["pr"], "string", Some(acc.model.clone().into())),
                characteristic(5, "23", &["pr"], "string", Some(acc.name.clone().into())),
                characteristic(6, "30", &["pr"], "string", Some(acc.serial.clone().into())),
                characteristic(7, "52", &["pr"], "string", Some(firmware.into())),
            ]),
        );
        Value::Object(m)
    };
    let mut services = vec![info];
    let second = match acc.kind {
        AccessoryKind::Bridge => None,
        AccessoryKind::Switch | AccessoryKind::Scene => Some(("49", "25", &["pr", "pw", "ev"][..])),
        AccessoryKind::MotionSensor => Some(("85", "22", &["pr", "ev"][..])),
    };
    if let Some((svc_ty, char_ty, perms)) = second {
        let mut m = Map::new();
        m.insert("iid".into(), Value::from(8u64));
        m.insert("type".into(), Value::from(svc_ty));
        m.insert(
            "characteristics".into(),
            Value::Array(vec![characteristic(
                IID_VALUE,
                char_ty,
                perms,
                "bool",
                Some(Value::from(acc.on)),
            )]),
        );
        services.push(Value::Object(m));
    }
    let mut m = Map::new();
    m.insert("aid".into(), Value::from(acc.aid));
    m.insert("services".into(), Value::Array(services));
    Value::Object(m)
}

/// The full `GET /accessories` document. Key order matches the Go
/// struct marshaling (aid, services / iid, type, characteristics /
/// iid, type, perms, format, value).
pub(crate) fn accessories_value(accs: &[AccessoryDef], firmware: &str) -> Value {
    let mut m = Map::new();
    m.insert(
        "accessories".into(),
        Value::Array(accs.iter().map(|a| accessory_json(a, firmware)).collect()),
    );
    Value::Object(m)
}

pub(crate) fn accessories_json(accs: &[AccessoryDef], firmware: &str) -> String {
    accessories_value(accs, firmware).to_string()
}

/// Go `configHash` (brutella/hap misc.go): marshal the accessories
/// document, unmarshal into a generic map, delete every `value` field
/// recursively, re-marshal (Go maps marshal with lexicographically
/// sorted keys, compact), MD5. The hash therefore depends only on
/// aid/iid/type/perms/format structure — not on names, serials,
/// firmware or current values.
pub(crate) fn config_hash(accs: &[AccessoryDef], firmware: &str) -> [u8; 16] {
    let doc = accessories_value(accs, firmware);
    let mut out = String::new();
    write_canonical(&doc, &mut out);
    let digest = Md5::digest(out.as_bytes());
    let mut hash = [0u8; 16];
    hash.copy_from_slice(&digest);
    hash
}

/// Serialize `v` the way Go's `json.Marshal` serializes a
/// `map[string]interface{}` tree: object keys sorted, compact, HTML
/// escaping of `<`, `>`, `&` (and U+2028/U+2029) inside strings,
/// `value` keys dropped at every level.
fn write_canonical(v: &Value, out: &mut String) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => write_go_string(s, out),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().filter(|k| k.as_str() != "value").collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_go_string(k, out);
                out.push(':');
                write_canonical(&map[*k], out);
            }
            out.push('}');
        }
    }
}

fn write_go_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Validate a caller-supplied accessory list and normalize it to
/// bridge-first form. If the list has no aid-1 bridge, one is
/// synthesized from `bridge_name` (model `FNP-Bridge`, serial
/// `FNP-BRIDGE-1`, matching the Go product). Order of the remaining
/// accessories is preserved verbatim — it feeds the config hash, so
/// the runtime must pass a stable order (global → camera by slug →
/// custom by slug → scenes → sensors).
/// HAP Name characteristic limit (chars, not bytes).
pub(crate) const MAX_NAME_CHARS: usize = 64;

pub(crate) fn normalize_accessories(
    mut accs: Vec<AccessoryDef>,
    bridge_name: &str,
) -> Result<Vec<AccessoryDef>, String> {
    let mut seen = std::collections::HashSet::new();
    for acc in &mut accs {
        if acc.aid == 0 {
            return Err(format!("accessory {:?} has aid 0", acc.name));
        }
        if !seen.insert(acc.aid) {
            return Err(format!("duplicate accessory aid {}", acc.aid));
        }
        if acc.name.trim().is_empty() {
            return Err(format!("accessory aid {} has an empty name", acc.aid));
        }
        // One over-long switch/scene name must never take the whole
        // bridge down (review P1-5): truncate that accessory's Name
        // to the HAP limit instead of failing the full list. The
        // snapshot layer truncates first and surfaces a warning in
        // the console; this is the last-resort guard for direct
        // callers.
        if acc.name.chars().count() > MAX_NAME_CHARS {
            tracing::warn!(
                aid = acc.aid,
                "homekit accessory name exceeds {MAX_NAME_CHARS} chars; truncating for HAP"
            );
            acc.name = acc.name.chars().take(MAX_NAME_CHARS).collect();
        }
        if acc.aid == 1 && acc.kind != AccessoryKind::Bridge {
            return Err("aid 1 must be the bridge accessory".into());
        }
        if acc.kind == AccessoryKind::Bridge && acc.aid != 1 {
            return Err(format!("bridge accessory must have aid 1, got {}", acc.aid));
        }
    }
    match accs.iter().position(|a| a.aid == 1) {
        Some(0) => {}
        Some(pos) => {
            let bridge = accs.remove(pos);
            accs.insert(0, bridge);
        }
        None => {
            accs.insert(
                0,
                AccessoryDef {
                    aid: 1,
                    name: bridge_name.to_string(),
                    model: "FNP-Bridge".into(),
                    serial: "FNP-BRIDGE-1".into(),
                    kind: AccessoryKind::Bridge,
                    on: false,
                },
            );
        }
    }
    Ok(accs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_accs() -> Vec<AccessoryDef> {
        // The exact accessory set of the real Go sample
        // (homekit-sample, firmware 0.27.0). Names/values do not feed
        // the hash; structure does.
        let mk = |aid, name: &str, model: &str, serial: &str, kind, on| AccessoryDef {
            aid,
            name: name.into(),
            model: model.into(),
            serial: serial.into(),
            kind,
            on,
        };
        vec![
            mk(
                1,
                "Frigate Notify",
                "FNP-Bridge",
                "FNP-BRIDGE-1",
                AccessoryKind::Bridge,
                false,
            ),
            mk(
                2,
                "全局通知",
                "FNP-Switch",
                "FNP-global",
                AccessoryKind::Switch,
                true,
            ),
            mk(
                10,
                "Front Door",
                "FNP-Switch",
                "FNP-camera_front_door",
                AccessoryKind::Switch,
                false,
            ),
            mk(
                100,
                "Night Mode",
                "FNP-Switch",
                "FNP-night_mode",
                AccessoryKind::Switch,
                true,
            ),
            mk(
                101,
                "Away",
                "FNP-Scene",
                "FNP-SCENE-away",
                AccessoryKind::Scene,
                false,
            ),
            mk(
                102,
                "front_door motion",
                "FNP-MotionSensor",
                "FNP-SENSOR-front_door",
                AccessoryKind::MotionSensor,
                false,
            ),
        ]
    }

    #[test]
    fn layout_matches_go_sample() {
        let json = accessories_json(&sample_accs(), "0.27.0");
        let doc: Value = serde_json::from_str(&json).unwrap();
        let accs = doc["accessories"].as_array().unwrap();
        assert_eq!(accs.len(), 6);
        // Bridge: information service only, no A2.
        let bridge_svcs = accs[0]["services"].as_array().unwrap();
        assert_eq!(bridge_svcs.len(), 1);
        assert_eq!(bridge_svcs[0]["iid"], 1);
        assert_eq!(bridge_svcs[0]["type"], "3E");
        let chars = bridge_svcs[0]["characteristics"].as_array().unwrap();
        let iids: Vec<u64> = chars.iter().map(|c| c["iid"].as_u64().unwrap()).collect();
        assert_eq!(iids, vec![2, 3, 4, 5, 6, 7]);
        let types: Vec<&str> = chars.iter().map(|c| c["type"].as_str().unwrap()).collect();
        assert_eq!(types, vec!["14", "20", "21", "23", "30", "52"]);
        // Switch: service iid 8 type 49, On iid 9, no Name inside.
        let sw = accs[1]["services"].as_array().unwrap();
        assert_eq!(sw[1]["iid"], 8);
        assert_eq!(sw[1]["type"], "49");
        let sw_chars = sw[1]["characteristics"].as_array().unwrap();
        assert_eq!(sw_chars.len(), 1);
        assert_eq!(sw_chars[0]["iid"], 9);
        assert_eq!(sw_chars[0]["type"], "25");
        assert_eq!(sw_chars[0]["perms"], serde_json::json!(["pr", "pw", "ev"]));
        // Motion: service iid 8 type 85, MotionDetected iid 9 type 22.
        let mo = accs[5]["services"].as_array().unwrap();
        assert_eq!(mo[1]["iid"], 8);
        assert_eq!(mo[1]["type"], "85");
        let mo_chars = mo[1]["characteristics"].as_array().unwrap();
        assert_eq!(mo_chars.len(), 1);
        assert_eq!(mo_chars[0]["iid"], 9);
        assert_eq!(mo_chars[0]["type"], "22");
        assert_eq!(mo_chars[0]["perms"], serde_json::json!(["pr", "ev"]));
    }

    #[test]
    fn config_hash_matches_real_go_sample() {
        // sample-data/homekit/configHash, generated by the real Go
        // library for the "extra" variant of this structure (the
        // sample store's final state includes aid 103; c#=3).
        let expected: [u8; 16] = [
            0x2f, 0x06, 0xbc, 0x17, 0x8c, 0x4e, 0x65, 0x58, 0xee, 0x57, 0x30, 0xdc, 0x1a, 0x92,
            0xbb, 0x4a,
        ];
        let mut extra = sample_accs();
        extra.push(AccessoryDef {
            aid: 103,
            name: "Porch".into(),
            model: "FNP-Switch".into(),
            serial: "FNP-porch".into(),
            kind: AccessoryKind::Switch,
            on: true,
        });
        assert_eq!(config_hash(&extra, "0.27.0"), expected);
        // Values, names, serials and firmware do not feed the hash.
        let mut renamed = extra.clone();
        renamed[1].name = "Renamed".into();
        renamed[1].on = false;
        renamed[1].serial = "FNP-other".into();
        assert_eq!(config_hash(&renamed, "9.9.9"), expected);
        // Structure does: dropping aid 103 changes the hash (this is
        // the base variant the Go server hashed at c#=2).
        assert_ne!(config_hash(&sample_accs(), "0.27.0"), expected);
    }

    #[test]
    fn normalize_synthesizes_bridge_and_rejects_bad_lists() {
        let accs = normalize_accessories(vec![], "Frigate Notify").unwrap();
        assert_eq!(accs.len(), 1);
        assert_eq!(accs[0].aid, 1);
        assert_eq!(accs[0].model, "FNP-Bridge");

        let dup = vec![
            AccessoryDef {
                aid: 2,
                name: "A".into(),
                model: "FNP-Switch".into(),
                serial: "FNP-a".into(),
                kind: AccessoryKind::Switch,
                on: false,
            },
            AccessoryDef {
                aid: 2,
                name: "B".into(),
                model: "FNP-Switch".into(),
                serial: "FNP-b".into(),
                kind: AccessoryKind::Switch,
                on: false,
            },
        ];
        assert!(normalize_accessories(dup, "B").is_err());
    }

    #[test]
    fn normalize_truncates_long_name_instead_of_failing() {
        // P1-5 last-resort guard: a >64-char name truncates, the
        // rest of the bridge list survives.
        let accs = normalize_accessories(
            vec![AccessoryDef {
                aid: 2,
                name: "x".repeat(100),
                model: "FNP-Switch".into(),
                serial: "FNP-a".into(),
                kind: AccessoryKind::Switch,
                on: true,
            }],
            "Frigate Notify",
        )
        .unwrap();
        assert_eq!(accs.len(), 2);
        assert_eq!(accs[1].name.chars().count(), 64);
    }
}
