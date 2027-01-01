//! Diagnostic bundle, slim edition (SPEC §3.3: the full zip is
//! cut; this is redacted log tail + status summary + redacted
//! config as one downloadable text file, plus the JSON twin).
//! Go parity: `api/v1/diagnostics.go`.
//!
//! Redaction is three layers, and the bundle is only as good as
//! the weakest: (1) the config section is the fnp-config redacted
//! DOM (secret-shaped keys, credential-by-path URLs, unknown-key
//! strings); (2) every actual secret *value* from the effective
//! config is scrubbed verbatim from log lines and status text;
//! (3) pattern masking for credential-shaped content that is not
//! in the current config (rotated tokens in old log lines,
//! Authorization headers, webhook URLs, list-valued credentials).

use serde_json::Value as Json;

pub const DIAG_LOG_LINES: usize = 100;
const DIAG_LOG_MAX_BYTES: u64 = 256 << 10;

const SECRET_KEYS: [&str; 14] = [
    "token",
    "password",
    "passwd",
    "secret",
    "api_key",
    "apikey",
    "api-key",
    "device_key",
    "device-key",
    "userkey",
    "topic",
    "chatid",
    "account",
    "webhook",
];

fn is_secret_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    SECRET_KEYS.contains(&key.as_str())
        || key.contains("password")
        || key.contains("token")
        || key.contains("secret")
        || key == "authorization"
        || key == "proxy"
}

/// Mask `key=value` / `"key": "value"` credential pairs. The key
/// name stays (diagnostic value), the value goes.
fn mask_key_values(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < bytes.len() {
        // Find a word boundary start.
        if !(bytes[i].is_ascii_alphabetic() || bytes[i] == b'_') {
            // Push the whole UTF-8 char, not a byte.
            let ch_len = utf8_len(bytes[i]);
            out.push_str(&line[i..i + ch_len]);
            i += ch_len;
            continue;
        }
        let start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'-'))
        {
            i += 1;
        }
        let word = &line[start..i];
        // Skip optional quote, whitespace, then require : or =.
        let mut j = i;
        if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
            j += 1;
        }
        let mut k = j;
        while k < bytes.len() && (bytes[k] == b' ' || bytes[k] == b'\t') {
            k += 1;
        }
        let is_pair = k < bytes.len() && (bytes[k] == b':' || bytes[k] == b'=');
        // List/object-valued credentials: "urls": [...],
        // "recipients": [...], "headers": {...}, "params": {...}.
        let list_key = matches!(
            word.to_ascii_lowercase().as_str(),
            "urls" | "recipients" | "headers" | "params"
        );
        if is_pair && (is_secret_key(word) || list_key) {
            let mut v = k + 1;
            while v < bytes.len() && (bytes[v] == b' ' || bytes[v] == b'\t') {
                v += 1;
            }
            // Authorization: Bearer/Basic <token> — mask scheme too.
            out.push_str(&line[start..=k]);
            if v < bytes.len() && (bytes[v] == b'"' || bytes[v] == b'\'') {
                out.push(bytes[v] as char);
                v += 1;
            }
            if list_key && v < bytes.len() && (bytes[v] == b'[' || bytes[v] == b'{') {
                let (open, close) = if bytes[v] == b'[' {
                    (b'[', b']')
                } else {
                    (b'{', b'}')
                };
                let mut depth = 0i32;
                let mut end = v;
                while end < bytes.len() {
                    if bytes[end] == open {
                        depth += 1;
                    } else if bytes[end] == close {
                        depth -= 1;
                        if depth == 0 {
                            end += 1;
                            break;
                        }
                    }
                    end += 1;
                }
                out.push_str(if open == b'[' {
                    "[\"REDACTED\"]"
                } else {
                    "{\"REDACTED\":true}"
                });
                i = end;
                continue;
            }
            // Scalar value: up to whitespace / quote / comma / brace.
            let value_start = v;
            while v < bytes.len()
                && !matches!(bytes[v], b' ' | b'\t' | b'"' | b'\'' | b',' | b'}' | b']')
            {
                v += 1;
            }
            // "Bearer <token>" / "Basic <token>": the scheme word
            // is not the credential; consume the next token too.
            let first = &line[value_start..v];
            if first.eq_ignore_ascii_case("bearer") || first.eq_ignore_ascii_case("basic") {
                let mut w = v;
                while w < bytes.len() && bytes[w] == b' ' {
                    w += 1;
                }
                while w < bytes.len()
                    && !matches!(bytes[w], b' ' | b'\t' | b'"' | b'\'' | b',' | b'}' | b']')
                {
                    w += 1;
                }
                v = w;
            }
            if v > value_start {
                out.push_str("REDACTED");
            }
            i = v;
            continue;
        }
        out.push_str(word);
    }
    out
}

fn utf8_len(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first >> 5 == 0b110 {
        2
    } else if first >> 4 == 0b1110 {
        3
    } else {
        4
    }
}

/// Mask URLs: drop userinfo always; drop path+query when the path
/// looks credential-bearing (long segment, query string, or a
/// known webhook shape). Scheme+host stay for diagnosis.
fn mask_urls(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    loop {
        let Some(start) = rest.find("http://").or_else(|| rest.find("https://")) else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..start]);
        let url_and_tail = &rest[start..];
        let end = url_and_tail
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']'))
            .unwrap_or(url_and_tail.len());
        out.push_str(&mask_one_url(&url_and_tail[..end]));
        rest = &url_and_tail[end..];
    }
    out
}

fn mask_one_url(url: &str) -> String {
    let Some(scheme_end) = url.find("://").map(|i| i + 3) else {
        return url.to_string();
    };
    let after = &url[scheme_end..];
    // Strip userinfo.
    let host_and_path = match after.find('@') {
        Some(at) if after.find('/').map(|s| at < s).unwrap_or(true) => &after[at + 1..],
        _ => after,
    };
    let (host, path) = match host_and_path.find('/') {
        Some(slash) => (&host_and_path[..slash], &host_and_path[slash..]),
        None => (host_and_path, ""),
    };
    let credential_path = path.contains('?')
        || path
            .split('/')
            .any(|segment| segment.len() >= 16 && segment.chars().any(|c| c.is_ascii_digit()));
    if credential_path {
        format!("{}{host}/REDACTED", &url[..scheme_end])
    } else if host_and_path.len() != after.len() {
        format!("{}{host}{path}", &url[..scheme_end])
    } else {
        url.to_string()
    }
}

/// Full log-line redaction: exact secret values first, then
/// credential-shaped patterns, then URLs.
pub fn redact_log_line(line: &str, secrets: &[String]) -> String {
    let scrubbed = fnp_config::redact::scrub_secrets(line, secrets);
    mask_urls(&mask_key_values(&scrubbed))
}

/// Last `n` redacted lines of the log file. Missing/unreadable
/// yields no lines; the caller reports the path honestly.
pub fn recent_log_lines(path: &std::path::Path, n: usize, secrets: &[String]) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let Ok(meta) = file.metadata() else {
        return Vec::new();
    };
    let start = meta.len().saturating_sub(DIAG_LOG_MAX_BYTES);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::new();
    if file.read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines: Vec<&str> = text.trim_end_matches('\n').split('\n').collect();
    if start > 0 && !lines.is_empty() {
        lines.remove(0); // first line may be cut mid-way
    }
    if lines.len() > n {
        lines = lines[lines.len() - n..].to_vec();
    }
    lines
        .into_iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| redact_log_line(l, secrets))
        .collect()
}

/// One line per configured channel profile from the status JSON:
/// enabled, supported, last status/code/message (redacted).
pub fn channel_status_lines(status: &Json, secrets: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(channels) = status.get("channels").and_then(|c| c.as_array()) {
        for ch in channels {
            let provider = ch.get("provider").and_then(|v| v.as_str()).unwrap_or("?");
            let index = ch.get("index").and_then(|v| v.as_u64()).unwrap_or(0);
            let enabled = ch.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false);
            let supported = ch
                .get("supported")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let last_status = ch
                .get("last_status")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let mut line = format!(
                "{provider}#{index} enabled={enabled} supported={supported} last_status={last_status}"
            );
            if let Some(code) = ch.get("last_code").and_then(|v| v.as_str()) {
                line.push_str(&format!(" last_code={code}"));
            }
            if let Some(message) = ch.get("last_message").and_then(|v| v.as_str()) {
                if !message.is_empty() {
                    line.push_str(&format!(
                        " last_message={}",
                        redact_log_line(message, secrets)
                    ));
                }
            }
            out.push(line);
        }
    }
    out
}

pub struct BundleInput<'a> {
    pub generated_at: String,
    pub version: &'a str,
    pub status: &'a Json,
    pub secrets: &'a [String],
    pub redacted_config_yaml: Option<String>,
    pub secret_fields: Vec<String>,
    pub log_path: String,
    pub log_lines: Vec<String>,
    pub backup_summary: Vec<String>,
}

/// The plain-text bug-report bundle (slim edition).
pub fn diagnostic_bundle(input: &BundleInput) -> String {
    let status = input.status;
    let get_str = |path: &[&str]| -> String {
        let mut cur = status;
        for key in path {
            match cur.get(key) {
                Some(v) => cur = v,
                None => return String::new(),
            }
        }
        match cur {
            Json::String(s) => redact_log_line(s, input.secrets),
            Json::Bool(b) => b.to_string(),
            Json::Number(n) => n.to_string(),
            _ => String::new(),
        }
    };
    let mut b = String::new();
    b.push_str("Frigate Notify Plus diagnostics (slim bundle)\n");
    b.push_str(&format!("generated: {}\n", input.generated_at));
    b.push_str(&format!("version: {}\n", input.version));
    b.push_str(&format!("engine_status: {}\n", get_str(&["status"])));
    b.push_str(&format!("timezone: {}\n", get_str(&["timezone"])));
    b.push_str(&format!(
        "frigate_server: {}\n",
        get_str(&["connection", "frigate", "server"])
    ));
    b.push_str(&format!(
        "frigate_major_version: {}\n",
        get_str(&["connection", "frigate", "major_version"])
    ));
    b.push_str(&format!(
        "connection_healthy: {}\n",
        get_str(&["connection", "healthy"])
    ));
    b.push_str(&format!(
        "mqtt_healthy: {}\n",
        get_str(&["connection", "mqtt", "healthy"])
    ));
    b.push_str(&format!(
        "mqtt_state: {}\n",
        get_str(&["connection", "mqtt", "state"])
    ));
    b.push_str(&format!(
        "frigate_profile: {}\n",
        get_str(&["frigate_profile"])
    ));
    b.push_str(&format!(
        "ledger_entries: {}\n",
        get_str(&["ledger", "entries"])
    ));
    b.push_str(&format!("log_path: {}\n", input.log_path));
    b.push_str("\n--- channels ---\n");
    let channels = channel_status_lines(status, input.secrets);
    if channels.is_empty() {
        b.push_str("(no channels configured or engine not started)\n");
    } else {
        for line in channels {
            b.push_str(&line);
            b.push('\n');
        }
    }
    b.push_str("\n--- backups ---\n");
    if input.backup_summary.is_empty() {
        b.push_str("(none)\n");
    } else {
        for line in &input.backup_summary {
            b.push_str(line);
            b.push('\n');
        }
    }
    b.push_str("\n--- config.yml (secrets redacted) ---\n");
    match &input.redacted_config_yaml {
        Some(yaml) => {
            // Belt and braces: scrub exact values from the redacted
            // text too, in case a secret hides in a comment the DOM
            // emit kept or a shape the walker missed.
            b.push_str(&fnp_config::redact::scrub_secrets(yaml, input.secrets));
            if !yaml.ends_with('\n') {
                b.push('\n');
            }
        }
        None => b.push_str("(config could not be redacted; omitted)\n"),
    }
    if !input.secret_fields.is_empty() {
        b.push_str(&format!(
            "\nsecret fields present (values redacted): {}\n",
            input.secret_fields.join(", ")
        ));
    }
    b.push_str(&format!(
        "\n--- log tail (last {} lines, redacted) ---\n",
        DIAG_LOG_LINES
    ));
    if input.log_lines.is_empty() {
        b.push_str("(log file missing or empty)\n");
    } else {
        for line in &input.log_lines {
            b.push_str(line);
            b.push('\n');
        }
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn planted_secrets_never_survive() {
        let secrets = vec![
            "TG-TOKEN-AAA".to_string(),
            "MQTT-PASS-789".to_string(),
            "WEBHOOK-SECRET-BBB".to_string(),
        ];
        let lines = [
            "telegram send failed token=TG-TOKEN-AAA chat=1",
            r#"{"password": "MQTT-PASS-789", "server": "broker"}"#,
            "POST https://hooks.example.com/services/WEBHOOK-SECRET-BBB failed",
            "Authorization: Bearer ROTATED-TOKEN-999",
            "authorization=Basic dXNlcjpwYXNz",
            r#"{"urls": ["tgram://BOTTOKEN/CHAT"], "recipients": ["+8613800000000"]}"#,
            "mqtt://user:MQTT-PASS-789@broker:1883 disconnected",
            "GET https://frigate:5000/api/events/123.snapshot.jpg ok",
        ];
        for line in lines {
            let redacted = redact_log_line(line, &secrets);
            for secret in [
                "TG-TOKEN-AAA",
                "MQTT-PASS-789",
                "WEBHOOK-SECRET-BBB",
                "ROTATED-TOKEN-999",
                "dXNlcjpwYXNz",
                "BOTTOKEN",
                "+8613800000000",
            ] {
                assert!(
                    !redacted.contains(secret),
                    "{secret} survived in {redacted:?} (from {line:?})"
                );
            }
        }
        // Diagnostic value survives: host and shape.
        let redacted = redact_log_line(lines[7], &secrets);
        assert!(redacted.contains("frigate:5000"), "{redacted}");
    }

    #[test]
    fn bundle_grep_surface_is_clean() {
        let status = json!({
            "status": "running",
            "timezone": "Asia/Shanghai",
            "connection": {
                "healthy": true,
                "frigate": {"server": "http://frigate:5000", "major_version": 18},
                "mqtt": {"healthy": true, "state": "connected"}
            },
            "frigate_profile": "away",
            "ledger": {"entries": 42},
            "channels": [{
                "provider": "telegram", "index": 0, "enabled": true,
                "supported": true, "last_status": "failed",
                "last_code": "http_401",
                "last_message": "token TG-TOKEN-AAA rejected"
            }]
        });
        let secrets = vec!["TG-TOKEN-AAA".to_string()];
        let bundle = diagnostic_bundle(&BundleInput {
            generated_at: "2027-01-02T00:00:00Z".to_string(),
            version: "v1.0.0-rs.2",
            status: &status,
            secrets: &secrets,
            redacted_config_yaml: Some("alerts:\n  telegram:\n    - token: REDACTED\n".into()),
            secret_fields: vec!["alerts.telegram.0.token".into()],
            log_path: "/data/logs/frigate-notify.log".into(),
            log_lines: vec![redact_log_line("boot token=TG-TOKEN-AAA", &secrets)],
            backup_summary: vec!["backup-20270102-000000-manual.zip".into()],
        });
        assert!(!bundle.contains("TG-TOKEN-AAA"), "{bundle}");
        assert!(bundle.contains("telegram#0"), "{bundle}");
        assert!(bundle.contains("frigate_profile: away"), "{bundle}");
    }
}
