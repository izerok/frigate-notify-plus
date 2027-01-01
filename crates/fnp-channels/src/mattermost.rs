//! Mattermost sender (Go `notifier/mattermost.go`): JSON POST to
//! the incoming-webhook URL with text/channel/username/priority and
//! the snapshot as an `attachments[].image_url` (public snapshot
//! URL supplied by the runtime, same contract as Bark/Gotify).
//! Success shape is Mattermost's documented `200 ok` plain-text
//! reply — any other 2xx body is not delivery confirmation.

use crate::{
    Message, Profile, Rendered, SendOptions, bad_shape, client_for, header_value, http, kv_pairs,
    plain_text, read_response_raw, render_kv,
};
use fnp_core::failure::{Failure, classify_http_status};
use serde_json::json;

pub(crate) async fn send_mattermost(
    profile: &Profile,
    message: &Message,
    rendered: &Rendered,
    opts: &SendOptions,
    template_failed: &mut bool,
) -> Result<Option<String>, Failure> {
    let webhook = profile.get_str("webhook");
    if webhook.is_empty() {
        return Err(Failure::config("Mattermost webhook not configured"));
    }
    let priority = profile.get_str("priority");
    if !priority.is_empty() && !matches!(priority.as_str(), "standard" | "important" | "urgent") {
        return Err(Failure::config(format!(
            "Mattermost priority {priority:?} is not standard/important/urgent"
        )));
    }

    // Go sends the rendered markdown message as `text` (no separate
    // title); test/summary messages prepend the title.
    let text = if message.template_context.is_some() {
        rendered.body.clone()
    } else if rendered.title.is_empty() {
        plain_text(message, rendered)
    } else {
        format!("**{}**\n{}", rendered.title, rendered.body)
    };
    let mut payload = json!({"text": text});
    let channel = profile.get_str("channel");
    if !channel.is_empty() {
        payload["channel"] = json!(channel);
    }
    let username = profile.get_str("username");
    if !username.is_empty() {
        payload["username"] = json!(username);
    }
    if !priority.is_empty() {
        payload["priority"] = json!({"priority": priority});
    }
    if message.attach_snapshot {
        if let Some(url) = &message.snapshot_url {
            payload["attachments"] = json!([{"image_url": url}]);
        }
    }

    let client = client_for(profile, opts)?;
    let mut req = client.post(&webhook);
    for (name, value) in kv_pairs(profile, "headers") {
        let value = render_kv(&value, message, opts, template_failed);
        req = req.header(name.as_str(), header_value(&value)?);
    }
    let resp = req
        .json(&payload)
        .send()
        .await
        .map_err(|e| http::classify_reqwest_error(&e))?;
    let (status, text, retry_after) = read_response_raw(resp).await;
    if (200..300).contains(&status) {
        if text.trim() == "ok" {
            Ok(None)
        } else {
            Err(bad_shape("Mattermost", "expected the webhook 'ok' reply"))
        }
    } else if (300..400).contains(&status) {
        let mut f = Failure::provider(format!(
            "channel endpoint redirected (HTTP {status}); check the server URL"
        ));
        f.http_status = Some(status);
        f.code = format!("http_{status}");
        Err(f)
    } else {
        Err(classify_http_status(status, retry_after))
    }
}
