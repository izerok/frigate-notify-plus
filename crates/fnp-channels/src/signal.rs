//! Signal sender (Go `notifier/signal.go`): JSON POST to a
//! signal-cli-rest-api server's `/v2/send` with
//! number/recipients/message and the snapshot as a base64
//! attachment. Digits-only account/recipient numbers get the `+`
//! prefix (Go normalization); group ids pass through untouched.
//! Success requires the API's timestamp shape (201
//! `{"timestamp":…}`, or a results array) — a bare 2xx is not
//! delivery confirmation.

use crate::{
    Message, Profile, Rendered, SendOptions, bad_shape, check_response, client_for, http,
    plain_text, snapshot_bytes,
};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use fnp_core::failure::Failure;
use serde_json::{Value as Json, json};

fn normalize_number(value: &str) -> String {
    let value = value.trim();
    if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
        format!("+{value}")
    } else {
        value.to_string()
    }
}

pub(crate) async fn send_signal(
    profile: &Profile,
    message: &Message,
    rendered: &Rendered,
    opts: &SendOptions,
) -> Result<Option<String>, Failure> {
    let server = profile.get_str("server");
    let account = profile.get_str("account");
    let recipients: Vec<String> = profile
        .get_string_list("recipients")
        .iter()
        .map(|r| normalize_number(r))
        .filter(|r| !r.is_empty())
        .collect();
    if server.is_empty() || account.is_empty() {
        return Err(Failure::config("Signal server/account not configured"));
    }
    if recipients.is_empty() {
        return Err(Failure::config("Signal recipients not configured"));
    }

    let mut payload = json!({
        "number": normalize_number(&account),
        "recipients": recipients,
        "message": plain_text(message, rendered),
    });
    if let Some(snapshot) = snapshot_bytes(profile, message) {
        payload["base64_attachments"] = json!([STANDARD.encode(snapshot)]);
    }

    let client = client_for(profile, opts)?;
    let resp = client
        .post(format!("{}/v2/send", server.trim_end_matches('/')))
        .json(&payload)
        .send()
        .await
        .map_err(|e| http::classify_reqwest_error(&e))?;
    let (_, body) = check_response(resp).await?;
    expect_signal(&body)
}

fn expect_signal(body: &Json) -> Result<Option<String>, Failure> {
    let timestamp = |v: &Json| -> Option<String> {
        match v.get("timestamp") {
            Some(Json::Number(n)) => Some(n.to_string()),
            Some(Json::String(s)) if !s.is_empty() => Some(s.clone()),
            _ => None,
        }
    };
    if let Some(ts) = timestamp(body) {
        return Ok(Some(ts));
    }
    if let Some(results) = body.as_array() {
        if let Some(ts) = results.iter().find_map(timestamp) {
            return Ok(Some(ts));
        }
    }
    Err(bad_shape("Signal", "missing timestamp in response body"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_normalization() {
        assert_eq!(normalize_number("15550001111"), "+15550001111");
        assert_eq!(normalize_number("+15550001111"), "+15550001111");
        assert_eq!(normalize_number("group-id"), "group-id");
        assert!(expect_signal(&json!({"timestamp": 123})).is_ok());
        assert!(expect_signal(&json!([{"timestamp": 123}])).is_ok());
        assert!(expect_signal(&json!({})).is_err());
        assert!(expect_signal(&Json::Null).is_err());
    }
}
