//! Apprise API sender (Go `notifier/apprise-api.go`): JSON POST to
//! `{server}/notify[/{token}]` with title/body/tags/urls and the
//! snapshot as a base64 attachment. The config token travels in the
//! URL path (Apprise API's own scheme) and must never reach logs or
//! the ledger — failure messages here never include the URL.

use crate::{
    Message, Profile, Rendered, SendOptions, bad_shape, check_response, client_for,
    encode_path_segment, http, snapshot_bytes,
};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use fnp_core::failure::Failure;
use serde_json::json;

pub(crate) async fn send_apprise(
    profile: &Profile,
    message: &Message,
    rendered: &Rendered,
    opts: &SendOptions,
) -> Result<Option<String>, Failure> {
    let server = profile.get_str("server");
    if server.is_empty() {
        return Err(Failure::config("Apprise server not configured"));
    }
    let token = profile.get_str("token");
    let urls = profile.get_string_list("urls");
    let tags = profile.get_string_list("tags");
    if token.is_empty() && urls.is_empty() {
        return Err(Failure::config(
            "Apprise needs a config token or target urls (neither set)",
        ));
    }

    let mut payload = json!({
        "title": rendered.title,
        "body": rendered.body,
    });
    if !urls.is_empty() {
        payload["urls"] = json!(urls.join(","));
    }
    if !tags.is_empty() {
        payload["tags"] = json!(tags.join(","));
    }
    if let Some(snapshot) = snapshot_bytes(profile, message) {
        payload["attachment"] = json!([{
            "filename": "snapshot.jpg",
            "base64": STANDARD.encode(snapshot),
            "mimetype": "image/jpeg",
        }]);
    }

    let mut url = server.trim_end_matches('/').to_string();
    if !url.ends_with("/notify") {
        url.push_str("/notify");
    }
    if !token.is_empty() {
        url.push('/');
        url.push_str(&encode_path_segment(&token));
    }

    let client = client_for(profile, opts)?;
    let resp = client
        .post(&url)
        .json(&payload)
        .send()
        .await
        .map_err(|e| http::classify_reqwest_error(&e))?;
    let (_, body) = check_response(resp).await?;
    // Apprise API answers 200 with an empty/`{}` body on delivery
    // and 4xx (incl. 424 when no target accepted) on failure, which
    // check_response already classified. A 2xx body carrying an
    // explicit error is still a failure, not delivery.
    if let Some(error) = body.get("error").and_then(|v| v.as_str()) {
        if !error.is_empty() {
            let mut f = Failure::provider(format!(
                "Apprise rejected the message: {}",
                error.chars().take(200).collect::<String>()
            ));
            f.code = "apprise_error".into();
            return Err(f);
        }
    }
    if body.is_string() || body.is_array() {
        return Err(bad_shape("Apprise", "unexpected response body shape"));
    }
    Ok(None)
}
