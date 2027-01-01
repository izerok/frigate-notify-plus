//! Pushover sender (Go `notifier/pushover.go`): form or multipart
//! POST to `https://api.pushover.net/1/messages.json`, token+userkey
//! in the form, snapshot as multipart attachment (2,621,440-byte
//! cap). Validation mirrors the Go client exactly (30-char alnum
//! tokens, length caps, emergency priority needs retry+expire) so a
//! misconfigured profile fails as `config` before any request.
//!
//! Sends exactly once — no in-request retry (see `send` in lib.rs):
//! Pushover may accept a message even when the response is lost.
//! Success requires the API's `{"status":1}` shape; `errors[]` in
//! the body is a provider failure even on HTTP 200.

use crate::{
    Message, Profile, Rendered, SendOptions, bad_shape, client_for, http, read_response_raw,
    snapshot_bytes,
};
use fnp_core::failure::{Failure, classify_http_status};
use serde_json::Value as Json;

const MESSAGE_MAX: usize = 1024;
const TITLE_MAX: usize = 250;
const URL_MAX: usize = 512;
const URL_TITLE_MAX: usize = 100;
const MAX_ATTACHMENT_BYTES: usize = 2_621_440;

fn valid_token(s: &str) -> bool {
    s.len() == 30 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn valid_device(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 25
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// application/x-www-form-urlencoded encoding (reqwest's `form`
/// feature is not enabled in this workspace).
fn form_encode(fields: &[(String, String)]) -> String {
    fn enc(s: &str) -> String {
        let mut out = String::new();
        for b in s.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    out.push(b as char)
                }
                b' ' => out.push('+'),
                _ => out.push_str(&format!("%{b:02X}")),
            }
        }
        out
    }
    fields
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&")
}

pub(crate) async fn send_pushover(
    profile: &Profile,
    message: &Message,
    rendered: &Rendered,
    opts: &SendOptions,
) -> Result<Option<String>, Failure> {
    let token = profile.get_str("token");
    let userkey = profile.get_str("userkey");
    if token.is_empty() {
        return Err(Failure::config("pushover: empty API token"));
    }
    if !valid_token(&token) {
        return Err(Failure::config("pushover: invalid API token"));
    }
    if userkey.is_empty() {
        return Err(Failure::config("pushover: empty recipient token"));
    }
    if !valid_token(&userkey) {
        return Err(Failure::config("pushover: invalid recipient token"));
    }

    // Go renders the html template and strips <br /> (html=1).
    let body = rendered.body.replace("<br />", "");
    if body.is_empty() {
        return Err(Failure::config("pushover: message empty"));
    }
    if body.chars().count() > MESSAGE_MAX {
        return Err(Failure::config("pushover: message too long"));
    }
    if rendered.title.chars().count() > TITLE_MAX {
        return Err(Failure::config("pushover: message title too long"));
    }
    let url = message.link_url.clone();
    let url_title = if url.is_empty() {
        String::new()
    } else if !message.review_id.is_empty() {
        "Review Event".to_string()
    } else {
        "View Clip".to_string()
    };
    if url.chars().count() > URL_MAX {
        return Err(Failure::config("pushover: message URL too long"));
    }
    if url_title.chars().count() > URL_TITLE_MAX {
        return Err(Failure::config("pushover: message URL title too long"));
    }

    // Profile priority wins when set (non-zero), else the threat
    // mapping the runtime resolved, else 0 (Go pushoverPriority).
    let profile_priority = profile.get_i64("priority", 0);
    let priority = if profile_priority != 0 {
        profile_priority
    } else {
        message.pushover_priority.unwrap_or(0)
    };
    if !(-2..=2).contains(&priority) {
        return Err(Failure::config("pushover: invalid priority"));
    }
    let retry = profile.get_i64("retry", 0);
    let expire = profile.get_i64("expire", 0);
    if priority == 2 && (retry == 0 || expire == 0) {
        return Err(Failure::config("pushover: missing emergency parameter"));
    }
    let devices = profile.get_str("devices").replace(' ', "");
    if !devices.is_empty() && !devices.split(',').all(valid_device) {
        return Err(Failure::config("pushover: invalid device name"));
    }
    let snapshot = snapshot_bytes(profile, message);
    if let Some(bytes) = snapshot {
        if bytes.len() > MAX_ATTACHMENT_BYTES {
            return Err(Failure::config("pushover: message attachment is too large"));
        }
    }

    let mut fields: Vec<(String, String)> = vec![
        ("token".into(), token.clone()),
        ("user".into(), userkey.clone()),
        ("message".into(), body),
        ("priority".into(), priority.to_string()),
        ("html".into(), "1".into()),
    ];
    if !rendered.title.is_empty() {
        fields.push(("title".into(), rendered.title.clone()));
    }
    if !url.is_empty() {
        fields.push(("url".into(), url));
        fields.push(("url_title".into(), url_title));
    }
    let sound = profile.get_str("sound");
    if !sound.is_empty() {
        fields.push(("sound".into(), sound));
    }
    if !devices.is_empty() {
        fields.push(("device".into(), devices));
    }
    if priority == 2 {
        fields.push(("retry".into(), retry.to_string()));
        fields.push(("expire".into(), expire.to_string()));
    }
    let ttl = profile.get_i64("ttl", 0);
    if ttl != 0 {
        fields.push(("ttl".into(), ttl.to_string()));
    }

    let base = if opts.pushover_api_base.is_empty() {
        "https://api.pushover.net/1".to_string()
    } else {
        opts.pushover_api_base.clone()
    };
    let endpoint = format!("{}/messages.json", base.trim_end_matches('/'));
    let client = client_for(profile, opts)?;
    let resp = if let Some(bytes) = snapshot {
        let mut form = reqwest::multipart::Form::new().part(
            "attachment",
            reqwest::multipart::Part::bytes(bytes.to_vec())
                .file_name("attachment")
                .mime_str("image/jpeg")
                .map_err(|e| Failure::config(e.to_string()))?,
        );
        for (k, v) in fields {
            form = form.text(k, v);
        }
        client
            .post(&endpoint)
            .multipart(form)
            .send()
            .await
            .map_err(|e| http::classify_reqwest_error(&e))?
    } else {
        client
            .post(&endpoint)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(form_encode(&fields))
            .send()
            .await
            .map_err(|e| http::classify_reqwest_error(&e))?
    };

    let (status, text, retry_after) = read_response_raw(resp).await;
    let body_json: Json = serde_json::from_str(&text).unwrap_or(Json::Null);
    let errors: Vec<String> = body_json
        .get("errors")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if !errors.is_empty() {
        // Surface the API's own error text (sanitized: never echo
        // the token/userkey back into the ledger), keeping the HTTP
        // classification when the status already marked failure.
        let detail = errors
            .join("; ")
            .replace(&token, "<token>")
            .replace(&userkey, "<userkey>");
        let detail: String = detail.chars().take(300).collect();
        if (200..300).contains(&status) {
            let mut f = Failure::provider(format!("Pushover rejected the message: {detail}"));
            f.code = "pushover_error".into();
            return Err(f);
        }
        let mut f = classify_http_status(status, retry_after);
        f.message = format!("{}: {detail}", f.message);
        return Err(f);
    }
    if !(200..300).contains(&status) {
        return Err(classify_http_status(status, retry_after));
    }
    match body_json.get("status").and_then(|v| v.as_i64()) {
        Some(1) => Ok(body_json
            .get("request")
            .and_then(|v| v.as_str())
            .map(str::to_string)),
        Some(other) => {
            let mut f = Failure::provider(format!("pushover: API returned status {other}"));
            f.code = "pushover_error".into();
            Err(f)
        }
        None => Err(bad_shape("Pushover", "missing status=1 in response body")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_shapes() {
        assert!(valid_token(&"a".repeat(30)));
        assert!(!valid_token(&"a".repeat(29)));
        assert!(!valid_token(&format!("{}!", "a".repeat(29))));
        assert!(valid_device("my-phone_1"));
        assert!(!valid_device(""));
        assert!(!valid_device(&"d".repeat(26)));
        assert_eq!(
            form_encode(&[("a b".into(), "x&y=z".into())]),
            "a+b=x%26y%3Dz"
        );
    }
}
