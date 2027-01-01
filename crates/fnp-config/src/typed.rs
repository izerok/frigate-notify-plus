//! Typed view over the effective config DOM (file + env overrides).
//! Only the M1 surface is modelled field-by-field; every other known
//! field stays in the DOM and round-trips untouched (SPEC §5.4 R1).
//! Pointer-field semantics from Go are kept as `Option<T>` where the
//! distinction unset-vs-explicit matters.

use serde::Serialize;
use serde_json::{Map, Value};

#[derive(Debug, Clone, Serialize)]
pub struct TypedConfig {
    pub mode: String,
    pub api_enabled: bool,
    pub api_port: u16,
    pub frigate: Frigate,
    pub general: General,
    pub labels_allow: Vec<String>,
    pub labels_block: Vec<String>,
    pub labels_min_score: f64,
    pub quiet_start: String,
    pub quiet_end: String,
    pub cameras_exclude: Vec<String>,
    pub controls_mqtt_enabled: bool,
    pub controls_topic_prefix: String,
    pub controls_homekit_enabled: bool,
    pub routing_no_match: String,
    pub routing_rules: usize,
    pub profiles: Vec<Profile>,
    pub monitor_enabled: bool,
    pub monitor_interval: i64,
    /// Heartbeat ping URL is a secret: never serialized.
    #[serde(skip)]
    pub monitor_url: String,
    pub monitor_ignoressl: bool,
    pub advanced: Advanced,
}

/// M2 advanced-engine config snapshot parsed from the effective DOM
/// (AUDIT-GO §2 keys). Defaults are the生效 values from the audit.
#[derive(Debug, Clone, Serialize, Default)]
pub struct Advanced {
    pub zones_allow: Vec<String>,
    pub zones_block: Vec<String>,
    pub zones_unzoned: String,
    pub sublabels_allow: Vec<String>,
    pub sublabels_block: Vec<String>,
    pub sublabels_min_score: f64,
    pub plate_enabled: bool,
    pub plate_allow: Vec<String>,
    pub plate_block: Vec<String>,
    pub camera_cooldown: std::collections::BTreeMap<String, i64>,
    pub incident_enabled: bool,
    pub incident_window_seconds: i64,
    pub incident_labels: Vec<String>,
    pub silence_recap_enabled: bool,
    pub genai_update_notif: bool,
    pub genai_wait_timeout_seconds: i64,
    pub threat_priority: fnp_core::advanced::ThreatPriority,
    pub reremind_enabled: bool,
    pub reremind_interval_minutes: i64,
    pub reremind_max_reminders: i64,
    pub routing_rules: Vec<fnp_core::advanced::RoutingRule>,
    pub escalation_rules: Vec<fnp_core::advanced::EscalationRule>,
    pub semantic_triggers_enabled: bool,
    pub classification_rules: Vec<fnp_core::advanced::ClassificationRule>,
    pub audio_rules: Vec<fnp_core::advanced::AudioRule>,
    pub mute_enabled: bool,
    pub mute_cameras: Vec<String>,
    pub feedback_enabled: bool,
    pub feedback_min_samples: i64,
    pub feedback_window_days: i64,
    pub profiles_enabled: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Frigate {
    pub server: String,
    pub ignoressl: bool,
    pub public_url: String,
    pub username: String,
    /// Secret: presence only, never the value, in any serialized view.
    pub password_set: bool,
    pub webapi_enabled: bool,
    pub mqtt_enabled: bool,
    pub mqtt_server: String,
    pub mqtt_port: u16,
    pub mqtt_clientid: String,
    pub mqtt_username: String,
    pub mqtt_password_set: bool,
    pub mqtt_topic_prefix: String,
    /// Custom headers (name, value); values are secrets and are
    /// never serialized in typed views.
    #[serde(skip)]
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct General {
    pub cooldown: i64,
    pub max_notifications_per_hour: i64,
    pub visit_merge: String,
    pub title: String,
    pub language: String,
    pub nosnap: String,
    pub attach_snapshot: bool,
    pub notify_once: bool,
    pub history_retention: Option<i64>,
    pub ledger_retention: i64,
    pub stats_digest: Option<StatsDigest>,
    /// Effective scheduled summaries: the new array if present, else a
    /// task derived from legacy `stats_digest` (marked `legacy_derived`).
    pub scheduled_summaries: Vec<ScheduledSummary>,
    pub genai_enabled: bool,
    pub genai_schedules_enabled: usize,
    pub ask_genai_enabled: Option<bool>,
    pub metrics_enabled: Option<bool>,
    /// Update banner check (Go `alerts.general.update_check_enabled`,
    /// default true; never self-updates).
    pub update_check_enabled: Option<bool>,
    pub audio_only: String,
    pub notify_detections: bool,
    pub max_snap_retry: i64,
    pub snap_bbox: bool,
    pub snap_timestamp: bool,
    pub snap_crop: bool,
    pub snap_hires: bool,
    pub delivery_retry_enabled: bool,
    /// Explicit caps when set (None = Go defaults 6h / 100);
    /// validate enforces the Go ranges on explicit values.
    pub delivery_retry_max_age_hours: Option<i64>,
    pub delivery_retry_max_entries: Option<i64>,
    pub mqtt_backfill_enabled: bool,
    pub disconnect_alerts: DisconnectAlerts,
    /// `alerts.actions.callback_base_url`: phone-reachable console
    /// address for ntfy/Gotify action buttons (empty = no buttons).
    pub actions_callback_base_url: String,
    pub proxy_url: String,
    pub proxy_no_proxy: Vec<String>,
}

/// `alerts.general.disconnect_alerts` (M3-B; default off).
#[derive(Debug, Clone, Serialize)]
pub struct DisconnectAlerts {
    pub enabled: bool,
    pub threshold_minutes: i64,
    pub reminder_minutes: i64,
    pub frigate: bool,
    pub mqtt: bool,
    pub cameras: bool,
    pub targets: Vec<Target>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatsDigest {
    pub enabled: bool,
    pub frequency: String,
    pub time: String,
    pub weekday: i64,
    pub targets: Vec<Target>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Target {
    pub provider: String,
    pub index: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ScheduledSummary {
    pub id: String,
    pub enabled: bool,
    pub times: Vec<String>,
    pub repeat_type: String,
    pub weekdays: Vec<i64>,
    pub content_counts: bool,
    pub content_snapshots: bool,
    pub content_heartbeat: bool,
    pub targets: Vec<Target>,
    pub simple_managed: bool,
    /// True when derived from legacy `stats_digest` and not yet written
    /// as a `scheduled_summaries[]` entry (MAPPING §2.6 rule 2).
    pub legacy_derived: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Profile {
    pub provider: String,
    pub index: usize,
    pub enabled: bool,
    /// Historical M1 set membership (kept for existing consumers).
    pub m1_supported: bool,
    /// Can send in this build (M3: 12/12).
    pub supported: bool,
    pub title: String,
    pub send_after_genai: bool,
    pub has_filters: bool,
    pub fallback: Option<Target>,
    /// Non-secret profile fields verbatim; secrets appear as
    /// `{"set": bool}` markers only.
    pub fields: Map<String, Value>,
}

pub(crate) fn get<'a>(v: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut cur = v;
    for p in path {
        cur = cur.get(*p)?;
    }
    Some(cur)
}
pub(crate) fn s(v: &Value, path: &[&str]) -> String {
    get(v, path)
        .and_then(|x| x.as_str())
        .unwrap_or_default()
        .to_string()
}
pub(crate) fn b(v: &Value, path: &[&str], default: bool) -> bool {
    get(v, path).and_then(|x| x.as_bool()).unwrap_or(default)
}
pub(crate) fn i(v: &Value, path: &[&str], default: i64) -> i64 {
    get(v, path).and_then(|x| x.as_i64()).unwrap_or(default)
}
pub(crate) fn opt_i(v: &Value, path: &[&str]) -> Option<i64> {
    get(v, path).and_then(|x| x.as_i64())
}
pub(crate) fn opt_b(v: &Value, path: &[&str]) -> Option<bool> {
    get(v, path).and_then(|x| x.as_bool())
}
pub(crate) fn str_list(v: Option<&Value>) -> Vec<String> {
    v.and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}
pub(crate) fn targets(v: Option<&Value>) -> Vec<Target> {
    v.and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .map(|t| Target {
                    provider: t
                        .get("provider")
                        .and_then(|x| x.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    index: t.get("index").and_then(|x| x.as_i64()).unwrap_or(-1),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Secret-bearing leaf names anywhere in the config (MAPPING §4.2.3:
/// GET never returns secret plaintext). This is deliberately broad:
/// whole credential-bearing structures (`urls` embeds bot tokens,
/// `headers`/`params` carry Authorization values, webhook `server`
/// is a secret URL, ntfy `topic` is the only credential, signal
/// `account`/`recipients` and matrix `roomid` / telegram `chatid`
/// are private identifiers) are masked as one `{"set": bool}` marker,
/// and any leaf whose name merely smells like a credential is masked
/// too. Masking a harmless field costs a UI round-trip; leaking a
/// credential to the LAN (default is no console password) does not
/// get undone.
pub fn is_secret_leaf(leaf: &str) -> bool {
    let leaf = leaf.to_ascii_lowercase();
    if matches!(
        leaf.as_str(),
        "password"
            | "token"
            | "device_key"
            | "webhook"
            | "userkey"
            | "urls"
            | "headers"
            | "params"
            | "topic"
            | "account"
            | "chatid"
            | "roomid"
            | "recipients"
            | "proxy"
            | "callback_base_url"
            | "secret"
            | "api_key"
            | "apikey"
            | "authorization"
            | "cookie"
            | "private_key"
            | "client_secret"
            | "actions_secret"
    ) {
        return true;
    }
    [
        "password",
        "passwd",
        "token",
        "secret",
        "credential",
        "api_key",
        "apikey",
        "private_key",
        "auth_key",
        "session_key",
        "signing",
    ]
    .iter()
    .any(|needle| leaf.contains(needle))
}

/// Path-aware secret check: some innocuous leaf names are credentials
/// only in context (webhook `server` is the secret URL itself; bark
/// click `url` templates routinely embed tokens; the monitor
/// heartbeat `url` carries its ping key in the path).
pub fn is_secret_path(path: &str, leaf: &str) -> bool {
    if is_secret_leaf(leaf) {
        return true;
    }
    let pattern = crate::pattern_of(path);
    matches!(
        pattern.as_str(),
        "alerts.webhook[].server" | "alerts.bark[].url" | "frigate.headers" | "monitor.url"
    )
}

/// Whether a masked value counts as set: non-empty string, non-zero
/// number, non-empty array/object, or `true`.
pub fn secret_is_set(v: &Value) -> bool {
    match v {
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => !m.is_empty(),
        Value::Bool(b) => *b,
        Value::Null => false,
    }
}

pub fn typed_from_effective(v: &Value) -> TypedConfig {
    let mode = {
        let m = s(v, &["app", "mode"]);
        if m.is_empty() { "reviews".into() } else { m }
    };
    let language = {
        let l = s(v, &["alerts", "general", "language"]);
        if l.is_empty() { "zh".into() } else { l }
    };
    let history_retention = opt_i(v, &["alerts", "general", "history_retention"]);
    let ledger_retention = opt_i(v, &["alerts", "general", "ledger_retention"])
        .or(history_retention)
        .unwrap_or(2000);
    let stats_digest = get(v, &["alerts", "general", "stats_digest"])
        .filter(|x| x.is_object())
        .map(|d| StatsDigest {
            enabled: d.get("enabled").and_then(|x| x.as_bool()).unwrap_or(false),
            frequency: {
                let f = d.get("frequency").and_then(|x| x.as_str()).unwrap_or("");
                if f.is_empty() {
                    "daily".into()
                } else {
                    f.into()
                }
            },
            time: {
                let t = d.get("time").and_then(|x| x.as_str()).unwrap_or("");
                if t.is_empty() {
                    "08:00".into()
                } else {
                    t.into()
                }
            },
            weekday: d.get("weekday").and_then(|x| x.as_i64()).unwrap_or(1),
            targets: targets(d.get("targets")),
        });
    let scheduled_summaries = parse_scheduled_summaries(v, &stats_digest);
    let genai_schedules_enabled = get(v, &["alerts", "general", "genai", "schedules"])
        .and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .filter(|sch| sch.get("enabled").and_then(|x| x.as_bool()).unwrap_or(true))
                .count()
        })
        .unwrap_or(0);
    let mut profiles = Vec::new();
    for provider in fnp_core::PROVIDERS {
        if let Some(arr) = get(v, &["alerts", provider]).and_then(|x| x.as_array()) {
            for (index, p) in arr.iter().enumerate() {
                profiles.push(profile_from(provider, index, p));
            }
        }
    }
    let advanced = parse_advanced(v);
    TypedConfig {
        advanced,
        mode,
        api_enabled: b(v, &["app", "api", "enabled"], true),
        api_port: i(v, &["app", "api", "port"], 8000).clamp(0, 65535) as u16,
        frigate: Frigate {
            server: s(v, &["frigate", "server"]),
            ignoressl: b(v, &["frigate", "ignoressl"], false),
            public_url: s(v, &["frigate", "public_url"]),
            username: s(v, &["frigate", "username"]),
            password_set: !s(v, &["frigate", "password"]).is_empty(),
            webapi_enabled: b(v, &["frigate", "webapi", "enabled"], false),
            mqtt_enabled: b(v, &["frigate", "mqtt", "enabled"], false),
            mqtt_server: normalize_mqtt_server(&s(v, &["frigate", "mqtt", "server"])),
            mqtt_port: i(v, &["frigate", "mqtt", "port"], 1883).clamp(0, 65535) as u16,
            mqtt_clientid: {
                let c = s(v, &["frigate", "mqtt", "clientid"]);
                if c.is_empty() {
                    "frigate-notify-plus".into()
                } else {
                    c
                }
            },
            mqtt_username: s(v, &["frigate", "mqtt", "username"]),
            mqtt_password_set: !s(v, &["frigate", "mqtt", "password"]).is_empty(),
            mqtt_topic_prefix: {
                let t = s(v, &["frigate", "mqtt", "topic_prefix"]);
                if t.is_empty() { "frigate".into() } else { t }
            },
            headers: {
                let mut out = Vec::new();
                if let Some(arr) = get(v, &["frigate", "headers"]).and_then(|x| x.as_array()) {
                    for item in arr {
                        if let Some(map) = item.as_object() {
                            for (k, val) in map {
                                if let Some(val) = val.as_str() {
                                    out.push((k.clone(), val.to_string()));
                                }
                            }
                        }
                    }
                }
                out
            },
        },
        general: General {
            cooldown: i(v, &["alerts", "general", "cooldown"], 0),
            max_notifications_per_hour: i(
                v,
                &["alerts", "general", "max_notifications_per_hour"],
                0,
            ),
            visit_merge: s(v, &["alerts", "general", "visit_merge"]),
            title: {
                let t = s(v, &["alerts", "general", "title"]);
                if t.is_empty() {
                    "Frigate Alert".into()
                } else {
                    t
                }
            },
            language,
            nosnap: {
                let n = s(v, &["alerts", "general", "nosnap"]);
                if n.is_empty() { "allow".into() } else { n }
            },
            attach_snapshot: b(v, &["alerts", "general", "attach_snapshot"], true),
            notify_once: b(v, &["alerts", "general", "notify_once"], false),
            history_retention,
            ledger_retention,
            stats_digest,
            scheduled_summaries,
            genai_enabled: b(v, &["alerts", "general", "genai", "enabled"], true),
            genai_schedules_enabled,
            ask_genai_enabled: opt_b(v, &["alerts", "general", "ask_genai_enabled"]),
            metrics_enabled: opt_b(v, &["alerts", "general", "metrics_enabled"]),
            update_check_enabled: opt_b(v, &["alerts", "general", "update_check_enabled"]),
            audio_only: {
                let a = s(v, &["alerts", "general", "audio_only"]);
                if a.is_empty() { "allow".into() } else { a }
            },
            notify_detections: b(v, &["alerts", "general", "notify_detections"], false),
            max_snap_retry: i(v, &["alerts", "general", "max_snap_retry"], 10),
            snap_bbox: b(v, &["alerts", "general", "snap_bbox"], false),
            snap_timestamp: b(v, &["alerts", "general", "snap_timestamp"], false),
            snap_crop: b(v, &["alerts", "general", "snap_crop"], false),
            snap_hires: b(v, &["alerts", "general", "snap_hires"], false),
            delivery_retry_enabled: b(
                v,
                &["alerts", "general", "delivery_retry", "enabled"],
                false,
            ),
            delivery_retry_max_age_hours: opt_i(
                v,
                &["alerts", "general", "delivery_retry", "max_age_hours"],
            ),
            delivery_retry_max_entries: opt_i(
                v,
                &["alerts", "general", "delivery_retry", "max_entries"],
            ),
            mqtt_backfill_enabled: b(v, &["alerts", "general", "mqtt_backfill", "enabled"], false),
            disconnect_alerts: DisconnectAlerts {
                enabled: b(
                    v,
                    &["alerts", "general", "disconnect_alerts", "enabled"],
                    false,
                ),
                threshold_minutes: i(
                    v,
                    &[
                        "alerts",
                        "general",
                        "disconnect_alerts",
                        "threshold_minutes",
                    ],
                    5,
                ),
                reminder_minutes: i(
                    v,
                    &["alerts", "general", "disconnect_alerts", "reminder_minutes"],
                    0,
                ),
                frigate: b(
                    v,
                    &["alerts", "general", "disconnect_alerts", "frigate"],
                    true,
                ),
                mqtt: b(v, &["alerts", "general", "disconnect_alerts", "mqtt"], true),
                cameras: b(
                    v,
                    &["alerts", "general", "disconnect_alerts", "cameras"],
                    true,
                ),
                targets: targets(get(
                    v,
                    &["alerts", "general", "disconnect_alerts", "targets"],
                )),
            },
            actions_callback_base_url: s(v, &["alerts", "actions", "callback_base_url"])
                .trim()
                .trim_end_matches('/')
                .to_string(),
            proxy_url: s(v, &["alerts", "general", "proxy", "url"]),
            proxy_no_proxy: str_list(get(v, &["alerts", "general", "proxy", "no_proxy"])),
        },
        labels_allow: str_list(get(v, &["alerts", "labels", "allow"])),
        labels_block: str_list(get(v, &["alerts", "labels", "block"])),
        labels_min_score: get(v, &["alerts", "labels", "min_score"])
            .and_then(|x| x.as_f64())
            .unwrap_or(0.0),
        quiet_start: s(v, &["alerts", "quiet", "start"]),
        quiet_end: s(v, &["alerts", "quiet", "end"]),
        cameras_exclude: str_list(get(v, &["frigate", "cameras", "exclude"])),
        controls_mqtt_enabled: b(v, &["alerts", "controls", "mqtt_enabled"], true),
        controls_topic_prefix: {
            let t = s(v, &["alerts", "controls", "topic_prefix"]);
            if t.is_empty() {
                "frigate-notify-plus".into()
            } else {
                t
            }
        },
        controls_homekit_enabled: b(v, &["alerts", "controls", "homekit_enabled"], true),
        routing_no_match: {
            let n = s(v, &["alerts", "routing", "no_match"]);
            if n.is_empty() { "all".into() } else { n }
        },
        routing_rules: get(v, &["alerts", "routing", "rules"])
            .and_then(|x| x.as_array())
            .map(|a| a.len())
            .unwrap_or(0),
        profiles,
        monitor_enabled: b(v, &["monitor", "enabled"], false),
        monitor_interval: i(v, &["monitor", "interval"], 60),
        monitor_url: s(v, &["monitor", "url"]),
        monitor_ignoressl: b(v, &["monitor", "ignoressl"], false),
    }
}

fn parse_scheduled_summaries(v: &Value, legacy: &Option<StatsDigest>) -> Vec<ScheduledSummary> {
    if let Some(arr) =
        get(v, &["alerts", "general", "scheduled_summaries"]).and_then(|x| x.as_array())
    {
        return arr
            .iter()
            .map(|t| ScheduledSummary {
                id: t
                    .get("id")
                    .and_then(|x| x.as_str())
                    .unwrap_or_default()
                    .to_string(),
                enabled: t.get("enabled").and_then(|x| x.as_bool()).unwrap_or(false),
                times: str_list(t.get("times")),
                repeat_type: t
                    .get("repeat")
                    .and_then(|r| r.get("type"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("daily")
                    .to_string(),
                weekdays: t
                    .get("repeat")
                    .and_then(|r| r.get("weekdays"))
                    .and_then(|x| x.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_i64()).collect())
                    .unwrap_or_default(),
                content_counts: t
                    .get("content")
                    .and_then(|c| c.get("counts"))
                    .and_then(|x| x.as_bool())
                    .unwrap_or(true),
                content_snapshots: t
                    .get("content")
                    .and_then(|c| c.get("snapshots"))
                    .and_then(|x| x.as_bool())
                    .unwrap_or(false),
                content_heartbeat: t
                    .get("content")
                    .and_then(|c| c.get("heartbeat"))
                    .and_then(|x| x.as_bool())
                    .unwrap_or(true),
                targets: targets(t.get("targets")),
                simple_managed: t
                    .get("simple_managed")
                    .and_then(|x| x.as_bool())
                    .unwrap_or(false),
                legacy_derived: false,
            })
            .collect();
    }
    // Legacy conversion (MAPPING §2.6 rule 2): heartbeat=true is locked by
    // the Go behaviour of sending even when the count is zero.
    match legacy {
        Some(d) => vec![ScheduledSummary {
            id: "legacy-stats-digest".into(),
            enabled: d.enabled,
            times: vec![d.time.clone()],
            repeat_type: if d.frequency == "weekly" {
                "custom".into()
            } else {
                "daily".into()
            },
            weekdays: if d.frequency == "weekly" {
                vec![d.weekday]
            } else {
                vec![]
            },
            content_counts: true,
            content_snapshots: false,
            content_heartbeat: true,
            targets: d.targets.clone(),
            simple_managed: true,
            legacy_derived: true,
        }],
        None => vec![],
    }
}

fn profile_from(provider: &str, index: usize, p: &Value) -> Profile {
    // Same masking as the masked file DOM (path-aware, unknown string
    // values masked conservatively) so the typed view can never leak
    // what the file view hides.
    let masked = crate::mask_secrets_at(p, &format!("alerts.{provider}[{index}]"));
    let fields = masked.as_object().cloned().unwrap_or_default();
    Profile {
        provider: provider.to_string(),
        index,
        enabled: p.get("enabled").and_then(|x| x.as_bool()).unwrap_or(false),
        m1_supported: fnp_core::is_m1_supported(provider),
        supported: fnp_core::is_supported(provider),
        title: p
            .get("title")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
        send_after_genai: p
            .get("send_after_genai")
            .and_then(|x| x.as_bool())
            .unwrap_or(false),
        has_filters: p
            .get("filters")
            .map(|f| f.as_object().map(|o| !o.is_empty()).unwrap_or(false))
            .unwrap_or(false),
        fallback: p.get("fallback").filter(|f| f.is_object()).map(|f| Target {
            provider: f
                .get("provider")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string(),
            index: f.get("index").and_then(|x| x.as_i64()).unwrap_or(0),
        }),
        fields,
    }
}

/// Go validate normalises the MQTT server by stripping scheme, path and
/// an embedded port. Normalize (typed view) and validate stay separate:
/// this never rewrites the file (SPEC §3.2).
pub fn normalize_mqtt_server(raw: &str) -> String {
    let mut s = raw.trim();
    if let Some(rest) = s.split("://").nth(1) {
        s = rest;
    }
    let s = s.split('/').next().unwrap_or(s);
    // Strip embedded :port for non-IPv6 hosts.
    if !s.starts_with('[') {
        if let Some((host, port)) = s.rsplit_once(':') {
            if port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty() {
                return host.to_string();
            }
        }
    }
    s.to_string()
}

fn parse_advanced(v: &Value) -> Advanced {
    let list = |path: &[&str]| str_list(get(v, path));
    let routing_rules = get(v, &["alerts", "routing", "rules"])
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .map(|r| fnp_core::advanced::RoutingRule {
                    name: r
                        .get("name")
                        .and_then(|x| x.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    enabled: r.get("enabled").and_then(|x| x.as_bool()).unwrap_or(true),
                    cameras: str_list(r.get("cameras")),
                    labels: str_list(r.get("labels")),
                    zones: str_list(r.get("zones")),
                    sublabels: str_list(r.get("sublabels")),
                    min_threat: r.get("min_threat").and_then(|x| x.as_i64()),
                    max_threat: r.get("max_threat").and_then(|x| x.as_i64()),
                    triggers: str_list(r.get("triggers")),
                    min_trigger_score: r
                        .get("min_trigger_score")
                        .and_then(|x| x.as_f64())
                        .unwrap_or(0.0),
                    targets: targets(r.get("targets"))
                        .into_iter()
                        .map(|t| (t.provider, t.index))
                        .collect(),
                })
                .collect()
        })
        .unwrap_or_default();
    let escalation_rules = get(v, &["alerts", "routing", "escalation"])
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .map(|r| fnp_core::advanced::EscalationRule {
                    min_threat: r.get("min_threat").and_then(|x| x.as_i64()).unwrap_or(1),
                    targets: targets(r.get("targets"))
                        .into_iter()
                        .map(|t| (t.provider, t.index))
                        .collect(),
                })
                .collect()
        })
        .unwrap_or_default();
    let classification_rules = get(v, &["alerts", "signals", "classification"])
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .map(|r| fnp_core::advanced::ClassificationRule {
                    camera: r
                        .get("camera")
                        .and_then(|x| x.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    model: r
                        .get("model")
                        .and_then(|x| x.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    states: str_list(r.get("states")),
                    cooldown_seconds: r
                        .get("cooldown_seconds")
                        .and_then(|x| x.as_i64())
                        .unwrap_or(0),
                    targets: targets(r.get("targets"))
                        .into_iter()
                        .map(|t| (t.provider, t.index))
                        .collect(),
                })
                .collect()
        })
        .unwrap_or_default();
    let audio_rules = get(v, &["alerts", "signals", "audio"])
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .map(|r| fnp_core::advanced::AudioRule {
                    camera: r
                        .get("camera")
                        .and_then(|x| x.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    types: str_list(r.get("types")),
                    cooldown_seconds: r
                        .get("cooldown_seconds")
                        .and_then(|x| x.as_i64())
                        .unwrap_or(300),
                    targets: targets(r.get("targets"))
                        .into_iter()
                        .map(|t| (t.provider, t.index))
                        .collect(),
                })
                .collect()
        })
        .unwrap_or_default();
    let tp =
        |key: &str, default: i64| i(v, &["alerts", "general", "threat_priority", key], default);
    let tpb =
        |key: &str, default: bool| b(v, &["alerts", "general", "threat_priority", key], default);
    Advanced {
        zones_allow: list(&["alerts", "zones", "allow"]),
        zones_block: list(&["alerts", "zones", "block"]),
        zones_unzoned: {
            let u = s(v, &["alerts", "zones", "unzoned"]);
            if u.is_empty() { "allow".into() } else { u }
        },
        sublabels_allow: list(&["alerts", "sublabels", "allow"]),
        sublabels_block: list(&["alerts", "sublabels", "block"]),
        sublabels_min_score: get(v, &["alerts", "sublabels", "min_score"])
            .and_then(|x| x.as_f64())
            .unwrap_or(0.0),
        plate_enabled: b(v, &["alerts", "license_plate", "enabled"], false),
        plate_allow: list(&["alerts", "license_plate", "allow"]),
        plate_block: list(&["alerts", "license_plate", "block"]),
        camera_cooldown: get(v, &["alerts", "general", "camera_cooldown"])
            .and_then(|x| x.as_object())
            .map(|m| {
                m.iter()
                    .filter_map(|(k, val)| val.as_i64().map(|n| (k.clone(), n)))
                    .collect()
            })
            .unwrap_or_default(),
        incident_enabled: b(
            v,
            &["alerts", "general", "incident_grouping", "enabled"],
            false,
        ),
        incident_window_seconds: i(
            v,
            &["alerts", "general", "incident_grouping", "window_seconds"],
            180,
        ),
        incident_labels: list(&["alerts", "general", "incident_grouping", "labels"]),
        silence_recap_enabled: b(v, &["alerts", "general", "silence_recap", "enabled"], false),
        genai_update_notif: b(v, &["alerts", "general", "genai", "update_notif"], true),
        genai_wait_timeout_seconds: i(
            v,
            &["alerts", "general", "genai", "wait_timeout_seconds"],
            120,
        ),
        threat_priority: fnp_core::advanced::ThreatPriority {
            ntfy: [
                tp("ntfy_normal", 3),
                tp("ntfy_suspicious", 4),
                tp("ntfy_critical", 5),
            ],
            gotify: [
                tp("gotify_normal", 5),
                tp("gotify_suspicious", 8),
                tp("gotify_critical", 10),
            ],
            pushover: [
                tp("pushover_normal", 0),
                tp("pushover_suspicious", 1),
                tp("pushover_critical", 2),
            ],
            telegram_silent: [
                tpb("telegram_silent_normal", true),
                tpb("telegram_silent_suspicious", false),
                tpb("telegram_silent_critical", false),
            ],
        },
        reremind_enabled: b(
            v,
            &["alerts", "general", "threat_reremind", "enabled"],
            false,
        ),
        reremind_interval_minutes: i(
            v,
            &["alerts", "general", "threat_reremind", "interval_minutes"],
            10,
        )
        .clamp(5, 60),
        reremind_max_reminders: i(
            v,
            &["alerts", "general", "threat_reremind", "max_reminders"],
            2,
        )
        .clamp(0, 3),
        routing_rules,
        escalation_rules,
        semantic_triggers_enabled: b(
            v,
            &["alerts", "routing", "semantic_triggers", "enabled"],
            false,
        ),
        classification_rules,
        audio_rules,
        mute_enabled: b(v, &["alerts", "mute", "enabled"], false),
        mute_cameras: list(&["alerts", "mute", "cameras"]),
        feedback_enabled: b(v, &["alerts", "feedback", "enabled"], true),
        feedback_min_samples: i(v, &["alerts", "feedback", "min_samples"], 5),
        feedback_window_days: i(v, &["alerts", "feedback", "window_days"], 14),
        profiles_enabled: b(v, &["alerts", "profiles", "enabled"], true),
    }
}
