//! Config secret redaction for backup rehearsal, redacted export
//! and the diagnostic bundle (SPEC §6.4 / §3.3, M3-C). Go parity:
//! `backup/redact.go` — secret-shaped keys, credential-by-path
//! values (monitor ping URL, webhook server URL, bark url, frigate
//! headers) and URL userinfo are stripped; field *paths* are
//! reported, values never are.
//!
//! On top of Go, unknown-key string values are treated as secret
//! too (same conservative rule as `mask_secrets_at` for API reads):
//! a future provider field must redact by default, not leak by
//! default. Redacted YAML is DOM-emitted, so comments are lost in
//! the redacted copy — it is a sharing/diagnostic artifact, and
//! restore refuses it, so fidelity loss is acceptable and noted.

use serde_json::{Map, Value as Json};

pub const REDACTED: &str = "REDACTED";

fn is_secret_at(path: &str, leaf: &str, value: &Json) -> bool {
    if crate::typed::is_secret_path(path, leaf) {
        return true;
    }
    // Monitor heartbeat ping URL: the UUID in the path is the
    // credential (Go isPathSecretValue).
    if leaf == "url" {
        let parent = path.rsplit_once('.').map(|(p, _)| p).unwrap_or("");
        if parent == "monitor" || parent.ends_with(".monitor") {
            return true;
        }
    }
    // Unknown keys: a string we do not recognise may be a
    // credential (mirrors mask_secrets_at).
    !crate::is_known_pattern(&crate::pattern_of(path)) && value.is_string()
}

fn has_value(v: &Json) -> bool {
    crate::typed::secret_is_set(v)
}

/// Walk the DOM, collecting secret field paths (dotted, array
/// indices as numbers, Go-style) and optionally building the
/// redacted copy.
fn walk(v: &Json, path: &str, fields: &mut Vec<String>) -> Json {
    match v {
        Json::Object(map) => {
            let mut out = Map::new();
            for (key, value) in map {
                let child = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                if is_secret_at(&child, key, value) {
                    if has_value(value) {
                        fields.push(child);
                    }
                    out.insert(key.clone(), Json::String(REDACTED.to_string()));
                } else {
                    out.insert(key.clone(), walk(value, &child, fields));
                }
            }
            Json::Object(out)
        }
        Json::Array(items) => Json::Array(
            items
                .iter()
                .enumerate()
                .map(|(i, item)| {
                    let child = if path.is_empty() {
                        format!("{i}")
                    } else {
                        format!("{path}.{i}")
                    };
                    // A bare string inside an unknown array is as
                    // suspect as one under an unknown key.
                    if item.is_string() && !crate::is_known_pattern(&crate::pattern_of(&child)) {
                        if has_value(item) {
                            fields.push(child);
                        }
                        Json::String(REDACTED.to_string())
                    } else {
                        walk(item, &child, fields)
                    }
                })
                .collect(),
        ),
        other => {
            // URL userinfo anywhere else: keep scheme+host, drop
            // user:password@ (Go stripURLUserinfo).
            if let Json::String(s) = other {
                if let Some(stripped) = strip_url_userinfo(s) {
                    if !path.is_empty() {
                        fields.push(path.to_string());
                    }
                    return Json::String(stripped);
                }
            }
            other.clone()
        }
    }
}

fn strip_url_userinfo(v: &str) -> Option<String> {
    let scheme_end = v.find("://")? + 3;
    let rest = &v[scheme_end..];
    let at = rest.find('@')?;
    if let Some(slash) = rest.find('/') {
        if slash < at {
            return None;
        }
    }
    Some(format!(
        "{}{REDACTED}@{}",
        &v[..scheme_end],
        &rest[at + 1..]
    ))
}

/// Redacted DOM plus the secret field paths that carried a value.
pub fn redact_dom(dom: &Json) -> (Json, Vec<String>) {
    let mut fields = Vec::new();
    let redacted = walk(dom, "", &mut fields);
    fields.sort();
    fields.dedup();
    (redacted, fields)
}

/// Secret field paths in a config.yml text (paths only, never
/// values). Used by backup rehearsal.
pub fn secret_fields_of_yaml(text: &str) -> Result<Vec<String>, String> {
    let doc = crate::ConfigDoc::load_str(text, &[]).map_err(|e| e.to_string())?;
    Ok(redact_dom(&doc.file).1)
}

/// config.yml with secrets replaced by `REDACTED`, plus the paths
/// stripped. Comments are not preserved (DOM emit).
pub fn redact_config_yaml(text: &str) -> Result<(String, Vec<String>), String> {
    let doc = crate::ConfigDoc::load_str(text, &[]).map_err(|e| e.to_string())?;
    let (redacted, fields) = redact_dom(&doc.file);
    let yaml = crate::emit_dom(&redacted).map_err(|e| e.to_string())?;
    Ok((yaml, fields))
}

/// Every secret *value* in the DOM (for scrubbing log lines and
/// status messages in the diagnostic bundle). Internal use only:
/// the result must never be serialised into an API response.
/// Values shorter than 4 chars are skipped — scrubbing "on"/"1"
/// would mangle the whole bundle, and such values are not
/// credentials in practice. Also collects URL-userinfo passwords
/// and the path/query of credential-by-path URLs.
pub fn secret_values(dom: &Json) -> Vec<String> {
    fn collect(v: &Json, path: &str, out: &mut Vec<String>) {
        match v {
            Json::Object(map) => {
                for (key, value) in map {
                    let child = if path.is_empty() {
                        key.clone()
                    } else {
                        format!("{path}.{key}")
                    };
                    if is_secret_at(&child, key, value) {
                        collect_strings(value, out);
                    } else {
                        collect(value, &child, out);
                    }
                }
            }
            Json::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    let child = if path.is_empty() {
                        format!("{i}")
                    } else {
                        format!("{path}.{i}")
                    };
                    if item.is_string() && !crate::is_known_pattern(&crate::pattern_of(&child)) {
                        collect_strings(item, out);
                    } else {
                        collect(item, &child, out);
                    }
                }
            }
            Json::String(s) => {
                if let Some(password) = url_userinfo_password(s) {
                    out.push(password);
                }
            }
            _ => {}
        }
    }
    fn collect_strings(v: &Json, out: &mut Vec<String>) {
        match v {
            Json::String(s) => {
                out.push(s.clone());
                // Webhook/monitor URLs: the credential rides in the
                // path/query, so scrub those fragments too.
                if let Some(scheme_end) = s.find("://") {
                    let rest = &s[scheme_end + 3..];
                    if let Some(slash) = rest.find('/') {
                        let tail = &rest[slash + 1..];
                        if tail.len() >= 4 {
                            out.push(tail.to_string());
                        }
                    }
                    if let Some(password) = url_userinfo_password(s) {
                        out.push(password);
                    }
                }
            }
            Json::Array(items) => items.iter().for_each(|i| collect_strings(i, out)),
            Json::Object(map) => map.values().for_each(|i| collect_strings(i, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    collect(dom, "", &mut out);
    out.retain(|s| s.chars().count() >= 4 && s != REDACTED);
    out.sort_by_key(|s| std::cmp::Reverse(s.len()));
    out.dedup();
    out
}

fn url_userinfo_password(v: &str) -> Option<String> {
    let scheme_end = v.find("://")? + 3;
    let rest = &v[scheme_end..];
    let at = rest.find('@')?;
    if let Some(slash) = rest.find('/') {
        if slash < at {
            return None;
        }
    }
    let userinfo = &rest[..at];
    let (_, password) = userinfo.split_once(':')?;
    if password.is_empty() {
        None
    } else {
        Some(password.to_string())
    }
}

/// Replace every occurrence of every secret value with `REDACTED`.
pub fn scrub_secrets(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_string();
    for secret in secrets {
        if out.contains(secret.as_str()) {
            out = out.replace(secret.as_str(), REDACTED);
        }
    }
    out
}

/// Config sections whose content differs between two config texts:
/// top-level keys, `alerts` expanded one level (Go rehearse parity).
/// Comparison on canonical JSON, so formatting-only differences do
/// not count.
pub fn sections_changed(current: &str, backup: &str) -> Vec<String> {
    fn sections(text: &str) -> std::collections::BTreeMap<String, String> {
        let mut out = std::collections::BTreeMap::new();
        let Ok(doc) = crate::ConfigDoc::load_str(text, &[]) else {
            return out;
        };
        if let Json::Object(map) = &doc.file {
            for (key, value) in map {
                if key == "alerts" {
                    if let Json::Object(alerts) = value {
                        for (sub, sub_value) in alerts {
                            out.insert(format!("alerts.{sub}"), crate::canonical_json(sub_value));
                        }
                        continue;
                    }
                }
                out.insert(key.clone(), crate::canonical_json(value));
            }
        }
        out
    }
    let cur = sections(current);
    let bak = sections(backup);
    let mut changed: Vec<String> = cur
        .keys()
        .chain(bak.keys())
        .filter(|k| cur.get(*k) != bak.get(*k))
        .cloned()
        .collect();
    changed.sort();
    changed.dedup();
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = r#"
frigate:
  server: http://frigate:5000
  password: FRIGATE-PASS-123
  headers:
    Authorization: Bearer HEADER-SECRET-456
  mqtt:
    server: broker
    password: MQTT-PASS-789
alerts:
  telegram:
    - token: TG-TOKEN-AAA
      chatid: "123456"
  webhook:
    - server: https://hooks.example.com/services/WEBHOOK-SECRET-BBB
  general:
    monitor:
      url: https://hc.example.com/ping/MONITOR-UUID-CCC
x_future_provider:
  credential_blob: FUTURE-SECRET-DDD
"#;

    #[test]
    fn redaction_covers_known_and_unknown_secrets() {
        let (yaml, fields) = redact_config_yaml(CONFIG).unwrap();
        for secret in [
            "FRIGATE-PASS-123",
            "HEADER-SECRET-456",
            "MQTT-PASS-789",
            "TG-TOKEN-AAA",
            "WEBHOOK-SECRET-BBB",
            "MONITOR-UUID-CCC",
            "FUTURE-SECRET-DDD",
        ] {
            assert!(
                !yaml.contains(secret),
                "redacted yaml leaked {secret}:\n{yaml}"
            );
        }
        assert!(
            fields.contains(&"frigate.password".to_string()),
            "{fields:?}"
        );
        assert!(
            fields.contains(&"alerts.telegram.0.token".to_string()),
            "{fields:?}"
        );
        // Non-secret structure stays for diagnosis.
        assert!(yaml.contains("frigate:5000"), "{yaml}");
    }

    #[test]
    fn secret_values_scrub_log_lines() {
        let doc = crate::ConfigDoc::load_str(CONFIG, &[]).unwrap();
        let secrets = secret_values(&doc.effective);
        let line = "connect mqtt://user:MQTT-PASS-789@broker failed token=TG-TOKEN-AAA url=https://hooks.example.com/services/WEBHOOK-SECRET-BBB";
        let scrubbed = scrub_secrets(line, &secrets);
        for secret in ["MQTT-PASS-789", "TG-TOKEN-AAA", "WEBHOOK-SECRET-BBB"] {
            assert!(!scrubbed.contains(secret), "{scrubbed}");
        }
    }

    #[test]
    fn sections_changed_expands_alerts() {
        let changed = sections_changed(
            "frigate:\n  server: a\nalerts:\n  telegram: []\n",
            "frigate:\n  server: a\nalerts:\n  telegram:\n    - token: x\n",
        );
        assert_eq!(changed, vec!["alerts.telegram".to_string()]);
    }
}
