//! Validation, separated from normalization (SPEC §3.2). Normalize
//! (typed view defaults, MQTT server stripping) never rejects; validate
//! reports structured errors/warnings and never touches the network —
//! connectivity checks are a separate action, saving must not block on
//! Frigate being reachable.
//!
//! Gate: existing configs must keep passing. Cut-face hits (events
//! mode, webapi polling, Matrix, SMTP long-tail authtype) are warnings
//! here and blocking-confirmation items in the migration report, not
//! load errors — rejecting a legacy file at load would lose the config.

use crate::typed::{self, TypedConfig};
use serde::Serialize;
use serde_json::Value as Json;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Validation {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

impl Validation {
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }
}

pub fn is_hhmm(s: &str) -> bool {
    let mut parts = s.split(':');
    let (Some(h), Some(m), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    h.len() == 2
        && m.len() == 2
        && h.parse::<u32>().map(|v| v < 24).unwrap_or(false)
        && m.parse::<u32>().map(|v| v < 60).unwrap_or(false)
}

fn is_http_url(s: &str) -> bool {
    (s.starts_with("http://") || s.starts_with("https://"))
        && s.split("://")
            .nth(1)
            .map(|r| !r.is_empty())
            .unwrap_or(false)
}

/// SMTP authtypes this build cannot send (M3 lettre measurement;
/// xoauth2 IS supported). Single source: fnp-core, shared with the
/// sender so validate/report never diverge from send behaviour.
pub use fnp_core::SMTP_UNSUPPORTED_AUTHTYPES;
pub const SMTP_AUTHTYPES: [&str; 12] = [
    "plain",
    "plain-noenc",
    "login",
    "login-noenc",
    "noauth",
    "cram-md5",
    "xoauth2",
    "scram-sha-1",
    "scram-sha-1-plus",
    "scram-sha-256",
    "scram-sha-256-plus",
    "autodiscover",
];

pub fn validate(t: &TypedConfig, effective: &Json) -> Validation {
    let mut v = Validation::default();
    validate_dom_types(&mut v, effective);
    let err = |v: &mut Validation, m: String| v.errors.push(m);
    let warn = |v: &mut Validation, m: String| v.warnings.push(m);

    if !matches!(t.mode.as_str(), "reviews" | "events") {
        err(
            &mut v,
            format!("app.mode must be reviews|events, got {:?}", t.mode),
        );
    }
    if t.mode == "events" {
        warn(
            &mut v,
            "app.mode=events is retired in the Rust line (cut-face)".into(),
        );
    }
    if t.api_port == 0 {
        err(&mut v, "app.api.port must be 1-65535".into());
    }
    if !t.frigate.server.is_empty() && !is_http_url(&t.frigate.server) {
        err(&mut v, "frigate.server must be an http(s) URL".into());
    }
    if t.frigate.server.is_empty() {
        warn(
            &mut v,
            "frigate.server is empty (not configured yet)".into(),
        );
    }
    if t.frigate.webapi_enabled {
        warn(
            &mut v,
            "frigate.webapi.enabled polling is retired (cut-face)".into(),
        );
    }
    if t.frigate.mqtt_port == 0 {
        err(&mut v, "frigate.mqtt.port must be 1-65535".into());
    }
    if t.frigate.mqtt_enabled && t.frigate.mqtt_server.is_empty() {
        warn(
            &mut v,
            "frigate.mqtt.enabled but mqtt server is empty".into(),
        );
    }
    if t.frigate.username.is_empty() != !t.frigate.password_set {
        // username set XOR password set
        if t.frigate.username.is_empty() && t.frigate.password_set
            || !t.frigate.username.is_empty() && !t.frigate.password_set
        {
            warn(
                &mut v,
                "frigate username/password should be set as a pair".into(),
            );
        }
    }
    if !matches!(t.general.language.as_str(), "zh" | "en") {
        err(
            &mut v,
            format!(
                "alerts.general.language must be zh|en, got {:?}",
                t.general.language
            ),
        );
    }
    if !matches!(t.general.nosnap.as_str(), "allow" | "drop") {
        err(&mut v, "alerts.general.nosnap must be allow|drop".into());
    }
    if !matches!(
        t.general.visit_merge.as_str(),
        "" | "quiet" | "balanced" | "sensitive" | "off"
    ) {
        err(
            &mut v,
            format!(
                "alerts.general.visit_merge invalid: {:?}",
                t.general.visit_merge
            ),
        );
    }
    if t.general.cooldown < 0 || t.general.max_notifications_per_hour < 0 {
        err(
            &mut v,
            "cooldown / max_notifications_per_hour must be >= 0".into(),
        );
    }
    // M3-B delivery infrastructure ranges (Go validate parity;
    // explicit values only — unset takes the Go default).
    if let Some(hours) = t.general.delivery_retry_max_age_hours {
        if !(1..=72).contains(&hours) {
            err(
                &mut v,
                format!("alerts.general.delivery_retry.max_age_hours must be 1-72, got {hours}"),
            );
        }
    }
    if let Some(entries) = t.general.delivery_retry_max_entries {
        if !(1..=1000).contains(&entries) {
            err(
                &mut v,
                format!("alerts.general.delivery_retry.max_entries must be 1-1000, got {entries}"),
            );
        }
    }
    if !(0..=1440).contains(&t.general.disconnect_alerts.reminder_minutes) {
        err(
            &mut v,
            format!(
                "alerts.general.disconnect_alerts.reminder_minutes must be 0-1440, got {}",
                t.general.disconnect_alerts.reminder_minutes
            ),
        );
    }
    if t.general.disconnect_alerts.threshold_minutes < 0 {
        err(
            &mut v,
            "alerts.general.disconnect_alerts.threshold_minutes must be >= 0".into(),
        );
    }
    if !(0.0..=1.0).contains(&t.labels_min_score) {
        err(&mut v, "alerts.labels.min_score must be 0-1".into());
    }
    for (name, val) in [
        ("alerts.quiet.start", &t.quiet_start),
        ("alerts.quiet.end", &t.quiet_end),
    ] {
        if !val.is_empty() && !is_hhmm(val) {
            err(&mut v, format!("{name} must be HH:MM"));
        }
    }
    if let Some(d) = &t.general.stats_digest {
        if !matches!(d.frequency.as_str(), "daily" | "weekly") {
            err(&mut v, "stats_digest.frequency must be daily|weekly".into());
        }
        if !is_hhmm(&d.time) {
            err(&mut v, "stats_digest.time must be HH:MM".into());
        }
        if !(1..=7).contains(&d.weekday) {
            err(&mut v, "stats_digest.weekday must be 1-7".into());
        }
    }
    let mut seen_ids = Vec::new();
    for task in &t.general.scheduled_summaries {
        if task.id.is_empty() {
            err(&mut v, "scheduled_summaries[].id must not be empty".into());
        }
        if seen_ids.contains(&task.id) {
            err(
                &mut v,
                format!("scheduled_summaries duplicate id {:?}", task.id),
            );
        }
        seen_ids.push(task.id.clone());
        if task.enabled && task.times.is_empty() {
            err(
                &mut v,
                format!("scheduled summary {:?} enabled with no times", task.id),
            );
        }
        let mut seen_times: Vec<&String> = Vec::new();
        for time in &task.times {
            if seen_times.contains(&time) {
                err(
                    &mut v,
                    format!("scheduled summary {:?} duplicate time {time:?}", task.id),
                );
            }
            seen_times.push(time);
            if !is_hhmm(time) {
                err(
                    &mut v,
                    format!(
                        "scheduled summary {:?} time {time:?} must be HH:MM",
                        task.id
                    ),
                );
            }
        }
        if !matches!(
            task.repeat_type.as_str(),
            "daily" | "weekday" | "weekend" | "custom"
        ) {
            err(
                &mut v,
                format!("scheduled summary {:?} repeat.type invalid", task.id),
            );
        }
        if task.repeat_type == "custom" && task.weekdays.is_empty() {
            err(
                &mut v,
                format!(
                    "scheduled summary {:?} custom repeat needs weekdays",
                    task.id
                ),
            );
        }
        if task.weekdays.iter().any(|d| !(1..=7).contains(d)) {
            err(
                &mut v,
                format!("scheduled summary {:?} weekdays must be 1-7", task.id),
            );
        }
        if !task.content_counts && !task.content_snapshots && !task.content_heartbeat {
            err(
                &mut v,
                format!(
                    "scheduled summary {:?} content must enable at least one item",
                    task.id
                ),
            );
        }
        validate_targets(&mut v, &task.targets, t, "scheduled_summaries");
    }
    if !matches!(t.routing_no_match.as_str(), "all" | "none") {
        err(&mut v, "alerts.routing.no_match must be all|none".into());
    }
    // Routing / escalation / signal targets reference integrity.
    for holder in [
        vec!["alerts", "routing", "rules"],
        vec!["alerts", "routing", "escalation"],
        vec!["alerts", "signals", "classification"],
        vec!["alerts", "signals", "audio"],
        vec!["alerts", "general", "genai", "schedules"],
    ] {
        if let Some(arr) = typed::get(effective, &holder).and_then(|x| x.as_array()) {
            for item in arr {
                validate_targets(
                    &mut v,
                    &typed::targets(item.get("targets")),
                    t,
                    &holder.join("."),
                );
            }
        }
    }
    if let Some(d) = &t.general.stats_digest {
        validate_targets(&mut v, &d.targets, t, "stats_digest");
    }

    let mut any_enabled = false;
    for p in &t.profiles {
        if p.enabled {
            any_enabled = true;
            let raw = typed::get(effective, &["alerts", &p.provider]).and_then(|a| a.get(p.index));
            validate_profile(&mut v, p, raw);
        }
        if let Some(fb) = &p.fallback {
            if !fnp_core::is_provider(&fb.provider) {
                err(
                    &mut v,
                    format!("{}.fallback provider {:?} unknown", p.provider, fb.provider),
                );
            }
        }
    }
    if !any_enabled {
        // Wizard "稍后再说" state is legal; saving other fields must not
        // be blocked by it (MAPPING §2.5).
        warn(&mut v, "no channel profile is enabled yet".into());
    }
    v
}

fn validate_targets(v: &mut Validation, targets: &[typed::Target], t: &TypedConfig, where_: &str) {
    for target in targets {
        if !fnp_core::is_provider(&target.provider) {
            v.errors.push(format!(
                "{where_} target provider {:?} unknown",
                target.provider
            ));
            continue;
        }
        if target.index < -1 {
            v.errors
                .push(format!("{where_} target index must be >= -1"));
        }
        if target.index >= 0 {
            let count = t
                .profiles
                .iter()
                .filter(|p| p.provider == target.provider)
                .count();
            if (target.index as usize) >= count {
                v.errors.push(format!(
                    "{where_} target {}#{} out of range ({count} profiles)",
                    target.provider, target.index
                ));
            }
        }
    }
}

fn raw_str<'a>(raw: Option<&'a Json>, key: &str) -> &'a str {
    raw.and_then(|r| r.get(key))
        .and_then(|x| x.as_str())
        .unwrap_or("")
}
fn raw_set(raw: Option<&Json>, key: &str) -> bool {
    match raw.and_then(|r| r.get(key)) {
        Some(Json::String(s)) => !s.is_empty(),
        Some(Json::Array(a)) => !a.is_empty(),
        Some(Json::Object(m)) => !m.is_empty(),
        Some(Json::Number(n)) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Some(Json::Bool(b)) => *b,
        _ => false,
    }
}

fn validate_profile(v: &mut Validation, p: &typed::Profile, raw: Option<&Json>) {
    let who = format!("alerts.{}[{}]", p.provider, p.index);
    let mut need = |cond: bool, what: &str| {
        if !cond {
            v.errors
                .push(format!("{who} enabled but {what} is missing/invalid"));
        }
    };
    match p.provider.as_str() {
        "telegram" => {
            need(raw_set(raw, "token"), "token");
            need(
                raw.and_then(|r| r.get("chatid"))
                    .and_then(|x| x.as_i64())
                    .unwrap_or(0)
                    != 0,
                "chatid",
            );
        }
        "bark" => need(raw_set(raw, "device_key"), "device_key"),
        "ntfy" => {
            need(is_http_url(raw_str(raw, "server")), "server URL");
            need(!raw_str(raw, "topic").is_empty(), "topic");
        }
        "gotify" => {
            need(is_http_url(raw_str(raw, "server")), "server URL");
            need(raw_set(raw, "token"), "token");
        }
        "discord" | "mattermost" => need(raw_set(raw, "webhook"), "webhook"),
        "smtp" => {
            need(!raw_str(raw, "server").is_empty(), "server");
            let port = raw
                .and_then(|r| r.get("port"))
                .and_then(|x| x.as_i64())
                .unwrap_or(25);
            need((1..=65535).contains(&port), "port 1-65535");
            need(raw_str(raw, "from").contains('@'), "from email");
            need(raw_str(raw, "recipient").contains('@'), "recipient email");
            let authtype = {
                let a = raw_str(raw, "authtype").trim().to_lowercase();
                if a.is_empty() { "plain".to_string() } else { a }
            };
            if !SMTP_AUTHTYPES.contains(&authtype.as_str()) {
                v.errors
                    .push(format!("{who} authtype {authtype:?} unknown"));
            } else if SMTP_UNSUPPORTED_AUTHTYPES.contains(&authtype.as_str()) {
                v.warnings.push(format!(
                    "{who} authtype {authtype} is not supported in this version (cut-face); \
                     sending will fail explicitly — change to plain/login/xoauth2 or another channel"
                ));
            }
        }
        "webhook" => need(is_http_url(raw_str(raw, "server")), "server URL"),
        "pushover" => {
            need(raw_set(raw, "token"), "token");
            need(raw_set(raw, "userkey"), "userkey");
        }
        "apprise_api" => {
            need(is_http_url(raw_str(raw, "server")), "server URL");
            need(raw_set(raw, "urls") || raw_set(raw, "tags"), "urls or tags");
        }
        "matrix" => {
            need(!raw_str(raw, "server").is_empty(), "server");
            need(!raw_str(raw, "username").is_empty(), "username");
            need(raw_set(raw, "password"), "password");
            need(!raw_str(raw, "roomid").is_empty(), "roomid");
            v.warnings.push(format!(
                "{who} matrix E2EE is cut; encrypted rooms will not work (cut-face)"
            ));
        }
        "signal" => {
            need(!raw_str(raw, "server").is_empty(), "server");
            need(!raw_str(raw, "account").is_empty(), "account");
            need(raw_set(raw, "recipients"), "recipients");
        }
        _ => {}
    }
}

/// DOM type checks for the modelled surface. The typed view defaults
/// wrong-typed values away (`language: 123` reads as ""), so without
/// this a patch could write a type the Go loader would reject and
/// poison the rollback window. Null means unset everywhere (the
/// example config is full of nulls) and is always allowed here;
/// required-ness is validate_profile's job. Unknown keys are not
/// type-checked: they round-trip as-is.
fn validate_dom_types(v: &mut Validation, root: &Json) {
    fn type_name(x: &Json) -> &'static str {
        match x {
            Json::Null => "null",
            Json::Bool(_) => "bool",
            Json::Number(_) => "number",
            Json::String(_) => "string",
            Json::Array(_) => "array",
            Json::Object(_) => "object",
        }
    }
    fn check(v: &mut Validation, root: &Json, path: &[&str], want: &str, ok: fn(&Json) -> bool) {
        if let Some(x) = typed::get(root, path) {
            if !x.is_null() && !ok(x) {
                v.errors.push(format!(
                    "{} must be {want}, got {}",
                    path.join("."),
                    type_name(x)
                ));
            }
        }
    }
    let is_str = |x: &Json| x.is_string();
    let is_bool = |x: &Json| x.is_boolean();
    let is_int = |x: &Json| x.as_i64().is_some();
    let is_port = |x: &Json| {
        x.as_i64()
            .map(|p| (1..=65535).contains(&p))
            .unwrap_or(false)
    };
    let is_str_list = |x: &Json| {
        x.as_array()
            .map(|a| a.iter().all(|i| i.is_string()))
            .unwrap_or(false)
    };
    let is_obj = |x: &Json| x.is_object();
    let is_arr = |x: &Json| x.is_array();

    for (path, want, ok) in [
        (vec!["app", "mode"], "a string", is_str as fn(&Json) -> bool),
        (vec!["app", "api", "enabled"], "a bool", is_bool),
        (
            vec!["app", "api", "port"],
            "an integer port 1-65535",
            is_port,
        ),
        (
            vec!["app", "internal", "http", "timeout"],
            "an integer",
            is_int,
        ),
        (
            vec!["app", "internal", "http", "attempts"],
            "an integer",
            is_int,
        ),
        (vec!["alerts", "mute"], "an object", is_obj),
        (vec!["alerts", "mute", "enabled"], "a bool", is_bool),
        (
            vec!["alerts", "mute", "cameras"],
            "a list of strings",
            is_str_list,
        ),
        (vec!["frigate", "server"], "a string", is_str),
        (vec!["frigate", "ignoressl"], "a bool", is_bool),
        (vec!["frigate", "public_url"], "a string", is_str),
        (vec!["frigate", "username"], "a string", is_str),
        (vec!["frigate", "password"], "a string", is_str),
        (
            vec!["frigate", "headers"],
            "an array of header objects",
            is_arr,
        ),
        (vec!["frigate", "webapi", "enabled"], "a bool", is_bool),
        (vec!["frigate", "webapi", "interval"], "an integer", is_int),
        (vec!["frigate", "mqtt", "enabled"], "a bool", is_bool),
        (vec!["frigate", "mqtt", "server"], "a string", is_str),
        (
            vec!["frigate", "mqtt", "port"],
            "an integer port 1-65535",
            is_port,
        ),
        (vec!["frigate", "mqtt", "clientid"], "a string", is_str),
        (vec!["frigate", "mqtt", "username"], "a string", is_str),
        (vec!["frigate", "mqtt", "password"], "a string", is_str),
        (vec!["frigate", "mqtt", "topic_prefix"], "a string", is_str),
        (
            vec!["frigate", "cameras", "exclude"],
            "a list of strings",
            is_str_list,
        ),
        (vec!["alerts", "general", "language"], "a string", is_str),
        (vec!["alerts", "general", "title"], "a string", is_str),
        (vec!["alerts", "general", "nosnap"], "a string", is_str),
        (vec!["alerts", "general", "visit_merge"], "a string", is_str),
        (
            vec!["alerts", "general", "attach_snapshot"],
            "a bool",
            is_bool,
        ),
        (vec!["alerts", "general", "notify_once"], "a bool", is_bool),
        (
            vec!["alerts", "general", "ask_genai_enabled"],
            "a bool",
            is_bool,
        ),
        (
            vec!["alerts", "general", "metrics_enabled"],
            "a bool",
            is_bool,
        ),
        (vec!["alerts", "general", "cooldown"], "an integer", is_int),
        (
            vec!["alerts", "general", "max_notifications_per_hour"],
            "an integer",
            is_int,
        ),
        (
            vec!["alerts", "general", "history_retention"],
            "an integer",
            is_int,
        ),
        (
            vec!["alerts", "general", "ledger_retention"],
            "an integer",
            is_int,
        ),
        (
            vec!["alerts", "general", "stats_digest"],
            "an object",
            is_obj,
        ),
        (
            vec!["alerts", "general", "scheduled_summaries"],
            "an array of tasks",
            is_arr,
        ),
        (
            vec!["alerts", "labels", "allow"],
            "a list of strings",
            is_str_list,
        ),
        (
            vec!["alerts", "labels", "block"],
            "a list of strings",
            is_str_list,
        ),
        (
            vec!["alerts", "labels", "min_score"],
            "a number 0-1",
            (|x: &Json| {
                x.as_f64()
                    .map(|f| (0.0..=1.0).contains(&f))
                    .unwrap_or(false)
            }) as fn(&Json) -> bool,
        ),
        (vec!["alerts", "quiet", "start"], "a string", is_str),
        (vec!["alerts", "quiet", "end"], "a string", is_str),
        (
            vec!["alerts", "controls", "mqtt_enabled"],
            "a bool",
            is_bool,
        ),
        (
            vec!["alerts", "controls", "homekit_enabled"],
            "a bool",
            is_bool,
        ),
        (
            vec!["alerts", "controls", "topic_prefix"],
            "a string",
            is_str,
        ),
        (vec!["alerts", "routing", "no_match"], "a string", is_str),
        (vec!["alerts", "routing", "rules"], "an array", is_arr),
        (vec!["monitor", "enabled"], "a bool", is_bool),
        (vec!["monitor", "ignoressl"], "a bool", is_bool),
        (vec!["monitor", "interval"], "an integer", is_int),
        (vec!["monitor", "url"], "a string", is_str),
    ] {
        check(v, root, &path, want, ok);
    }

    // Scheduled summary task field types.
    if let Some(tasks) =
        typed::get(root, &["alerts", "general", "scheduled_summaries"]).and_then(|x| x.as_array())
    {
        for (i, task) in tasks.iter().enumerate() {
            let who = format!("alerts.general.scheduled_summaries[{i}]");
            if !task.is_object() {
                v.errors.push(format!("{who} must be an object"));
                continue;
            }
            for (field, want, ok) in [
                ("id", "a string", is_str as fn(&Json) -> bool),
                ("enabled", "a bool", is_bool),
                ("times", "a list of strings", is_str_list),
                ("repeat", "an object", is_obj),
                ("content", "an object", is_obj),
                ("targets", "an array", is_arr),
                ("simple_managed", "a bool", is_bool),
            ] {
                if let Some(x) = task.get(field) {
                    if !x.is_null() && !ok(x) {
                        v.errors.push(format!(
                            "{who}.{field} must be {want}, got {}",
                            type_name(x)
                        ));
                    }
                }
            }
            if let Some(repeat) = task.get("repeat") {
                if let Some(x) = repeat.get("type") {
                    if !x.is_null() && !x.is_string() {
                        v.errors.push(format!("{who}.repeat.type must be a string"));
                    }
                }
                if let Some(x) = repeat.get("weekdays") {
                    let ok = x
                        .as_array()
                        .map(|a| a.iter().all(|d| d.as_i64().is_some()))
                        .unwrap_or(false);
                    if !x.is_null() && !ok {
                        v.errors
                            .push(format!("{who}.repeat.weekdays must be a list of integers"));
                    }
                }
            }
            if let Some(content) = task.get("content") {
                for field in ["counts", "snapshots", "heartbeat"] {
                    if let Some(x) = content.get(field) {
                        if !x.is_null() && !x.is_boolean() {
                            v.errors
                                .push(format!("{who}.content.{field} must be a bool"));
                        }
                    }
                }
            }
        }
    }

    // Every targets[] row anywhere: provider string, index integer
    // (a string index used to read as -1 = all profiles).
    fn walk_targets(v: &mut Validation, node: &Json, path: &str) {
        match node {
            Json::Object(m) => {
                for (k, val) in m {
                    let child = if path.is_empty() {
                        k.clone()
                    } else {
                        format!("{path}.{k}")
                    };
                    if k == "targets" {
                        if let Some(rows) = val.as_array() {
                            for (i, row) in rows.iter().enumerate() {
                                if let Some(p) = row.get("provider") {
                                    if !p.is_string() {
                                        v.errors.push(format!(
                                            "{child}[{i}].provider must be a string"
                                        ));
                                    }
                                }
                                if let Some(ix) = row.get("index") {
                                    if ix.as_i64().is_none() {
                                        v.errors
                                            .push(format!("{child}[{i}].index must be an integer"));
                                    }
                                }
                            }
                        } else if !val.is_null() {
                            v.errors.push(format!("{child} must be an array"));
                        }
                    }
                    walk_targets(v, val, &child);
                }
            }
            Json::Array(a) => {
                for (i, val) in a.iter().enumerate() {
                    walk_targets(v, val, &format!("{path}[{i}]"));
                }
            }
            _ => {}
        }
    }
    walk_targets(v, root, "");

    // Profile arrays and their known field types (by leaf name).
    const BOOL_FIELDS: &[&str] = &[
        "enabled",
        "send_after_genai",
        "ignoressl",
        "disable_embed",
        "update_in_place",
        "tls",
    ];
    const INT_FIELDS: &[&str] = &["port", "chatid", "badge"];
    const STR_FIELDS: &[&str] = &[
        "title",
        "token",
        "password",
        "device_key",
        "webhook",
        "userkey",
        "server",
        "topic",
        "account",
        "roomid",
        "username",
        "from",
        "recipient",
        "authtype",
        "template",
        "group",
        "sound",
        "level",
        "channel",
        "method",
        "ack_action",
        "proxy",
        "url",
        "icon",
    ];
    const LIST_FIELDS: &[&str] = &["urls", "tags", "recipients"];
    for provider in fnp_core::PROVIDERS {
        let Some(node) = typed::get(root, &["alerts", provider]) else {
            continue;
        };
        if node.is_null() {
            continue;
        }
        // The stock example config writes some providers as a single
        // mapping instead of a one-element array; accept that shape
        // (type-check it as one profile) rather than rejecting a
        // stock file. Patching into it by index is refused in patch.
        let single;
        let arr: &[Json] = match node.as_array() {
            Some(a) => a,
            None if node.is_object() => {
                single = [node.clone()];
                &single
            }
            None => {
                v.errors
                    .push(format!("alerts.{provider} must be an array of profiles"));
                continue;
            }
        };
        for (i, profile) in arr.iter().enumerate() {
            let who = format!("alerts.{provider}[{i}]");
            let Some(obj) = profile.as_object() else {
                v.errors.push(format!("{who} must be an object"));
                continue;
            };
            for (field, val) in obj {
                if val.is_null() {
                    continue;
                }
                let bad = if field == "priority" {
                    // mattermost priority is a string, gotify/pushover int.
                    if provider == "mattermost" {
                        !val.is_string()
                    } else {
                        val.as_i64().is_none()
                    }
                } else if BOOL_FIELDS.contains(&field.as_str()) {
                    !val.is_boolean()
                } else if field == "port" {
                    !is_port(val)
                } else if INT_FIELDS.contains(&field.as_str()) {
                    val.as_i64().is_none()
                } else if STR_FIELDS.contains(&field.as_str()) {
                    !val.is_string()
                } else if LIST_FIELDS.contains(&field.as_str()) {
                    !is_str_list(val)
                } else if matches!(field.as_str(), "headers" | "params") {
                    !val.is_array()
                } else if matches!(field.as_str(), "filters" | "fallback") {
                    !val.is_object()
                } else {
                    false
                };
                if bad {
                    v.errors.push(format!(
                        "{who}.{field} has the wrong type ({})",
                        type_name(val)
                    ));
                }
            }
        }
    }
}
