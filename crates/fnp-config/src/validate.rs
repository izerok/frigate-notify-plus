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

/// SMTP authtypes lettre is not expected to cover (SPEC §3.3); the full
/// supported set is locked in M3, these three are prepared exceptions.
pub const SMTP_LONGTAIL_AUTHTYPES: [&str; 3] =
    ["xoauth2", "scram-sha-1-plus", "scram-sha-256-plus"];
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
        for time in &task.times {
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
            validate_profile(&mut v, p);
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

fn field_str<'a>(p: &'a typed::Profile, key: &str) -> &'a str {
    p.fields.get(key).and_then(|x| x.as_str()).unwrap_or("")
}
fn field_set(p: &typed::Profile, key: &str) -> bool {
    // Secrets are markers; plain fields are values.
    match p.fields.get(key) {
        Some(Json::Object(m)) => m.get("set").and_then(|x| x.as_bool()).unwrap_or(false),
        Some(Json::String(s)) => !s.is_empty(),
        Some(_) => true,
        None => false,
    }
}

fn validate_profile(v: &mut Validation, p: &typed::Profile) {
    let who = format!("alerts.{}[{}]", p.provider, p.index);
    let mut need = |cond: bool, what: &str| {
        if !cond {
            v.errors
                .push(format!("{who} enabled but {what} is missing/invalid"));
        }
    };
    match p.provider.as_str() {
        "telegram" => {
            need(field_set(p, "token"), "token");
            need(
                p.fields.get("chatid").and_then(|x| x.as_i64()).unwrap_or(0) != 0,
                "chatid",
            );
        }
        "bark" => need(field_set(p, "device_key"), "device_key"),
        "ntfy" => {
            need(is_http_url(field_str(p, "server")), "server URL");
            need(!field_str(p, "topic").is_empty(), "topic");
        }
        "gotify" => {
            need(is_http_url(field_str(p, "server")), "server URL");
            need(field_set(p, "token"), "token");
        }
        "discord" | "mattermost" => need(field_set(p, "webhook"), "webhook"),
        "smtp" => {
            need(!field_str(p, "server").is_empty(), "server");
            let port = p.fields.get("port").and_then(|x| x.as_i64()).unwrap_or(25);
            need((1..=65535).contains(&port), "port 1-65535");
            need(field_str(p, "from").contains('@'), "from email");
            need(field_str(p, "recipient").contains('@'), "recipient email");
            let authtype = {
                let a = field_str(p, "authtype");
                if a.is_empty() { "plain" } else { a }
            };
            if !SMTP_AUTHTYPES.contains(&authtype) {
                v.errors
                    .push(format!("{who} authtype {authtype:?} unknown"));
            } else if SMTP_LONGTAIL_AUTHTYPES.contains(&authtype) {
                v.warnings.push(format!(
                    "{who} authtype {authtype} is SMTP long-tail (cut-face, may be unsupported)"
                ));
            }
        }
        "webhook" => need(is_http_url(field_str(p, "server")), "server URL"),
        "pushover" => {
            need(field_set(p, "token"), "token");
            need(field_set(p, "userkey"), "userkey");
        }
        "apprise_api" => {
            need(is_http_url(field_str(p, "server")), "server URL");
            let has_urls = p
                .fields
                .get("urls")
                .and_then(|x| x.as_array())
                .map(|a| !a.is_empty())
                .unwrap_or(false);
            let has_tags = p
                .fields
                .get("tags")
                .and_then(|x| x.as_array())
                .map(|a| !a.is_empty())
                .unwrap_or(false);
            need(has_urls || has_tags, "urls or tags");
        }
        "matrix" => {
            need(!field_str(p, "server").is_empty(), "server");
            need(!field_str(p, "username").is_empty(), "username");
            need(field_set(p, "password"), "password");
            need(!field_str(p, "roomid").is_empty(), "roomid");
            v.warnings.push(format!(
                "{who} matrix E2EE is cut; encrypted rooms will not work (cut-face)"
            ));
        }
        "signal" => {
            need(!field_str(p, "server").is_empty(), "server");
            need(!field_str(p, "account").is_empty(), "account");
            need(
                p.fields
                    .get("recipients")
                    .and_then(|x| x.as_array())
                    .map(|a| !a.is_empty())
                    .unwrap_or(false),
                "recipients",
            );
        }
        _ => {}
    }
}
