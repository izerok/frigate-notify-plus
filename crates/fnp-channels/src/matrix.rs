//! Matrix sender via the Client-Server API directly (SPEC §3.3:
//! the Go build's mautrix+goolm E2EE stack is cut; no matrix-sdk).
//!
//! Flow: password login (access token cached per
//! server+username+password-hash, so repeat sends neither re-login
//! nor mint a new device each time) → join room → encryption check
//! → optional snapshot upload + `m.image` → `m.text` with plain
//! `body` + HTML `formatted_body` (Go shape, image first then text).
//!
//! **Encrypted rooms are a cut-face exception**: if the room has an
//! `m.room.encryption` state event, sending fails explicitly with
//! code `matrix_e2ee_unsupported` (config class, not retryable) and
//! a message telling the user to disable room encryption or switch
//! channels. Plaintext is never sent into an encrypted room and
//! success is never faked. The Go `matrix.db` crypto store is
//! abandoned (SPEC §6.2); the migration report carries the same
//! warning per profile.
//!
//! Classification: HTTP status via the shared table, with Matrix
//! `errcode` surfaced in the message; `M_LIMIT_EXCEEDED` carries
//! `retry_after_ms`; `M_UNKNOWN_TOKEN` evicts the cached token,
//! re-logins once and retries the request once.

use crate::{
    Message, Profile, Rendered, SendOptions, bad_shape, client_for, encode_path_segment,
    escape_html, http, read_response_raw, snapshot_bytes,
};
use fnp_core::failure::{Failure, FailureClass, classify_http_status};
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Token cache key: (server, username, sha256(password) hex). The
/// password itself is never stored.
type TokenKey = (String, String, String);

fn token_cache() -> &'static Mutex<HashMap<TokenKey, String>> {
    static CACHE: OnceLock<Mutex<HashMap<TokenKey, String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

const TOKEN_CACHE_MAX: usize = 16;

fn cache_get(key: &TokenKey) -> Option<String> {
    token_cache().lock().ok()?.get(key).cloned()
}

fn cache_put(key: TokenKey, token: String) {
    if let Ok(mut cache) = token_cache().lock() {
        if cache.len() >= TOKEN_CACHE_MAX && !cache.contains_key(&key) {
            // Bounded: drop an arbitrary entry rather than growing
            // without limit across config edits.
            if let Some(old) = cache.keys().next().cloned() {
                cache.remove(&old);
            }
        }
        cache.insert(key, token);
    }
}

fn cache_evict(key: &TokenKey) {
    if let Ok(mut cache) = token_cache().lock() {
        cache.remove(key);
    }
}

fn txn_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("fnp{nanos:x}{:x}", COUNTER.fetch_add(1, Ordering::Relaxed))
}

/// Classify a Matrix error response: shared HTTP table + errcode in
/// the message + `retry_after_ms` honoured for rate limiting.
fn matrix_failure(status: u16, text: &str, retry_after: Option<u64>) -> Failure {
    let body: Json = serde_json::from_str(text).unwrap_or(Json::Null);
    let errcode = body
        .get("errcode")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let mut f = classify_http_status(status, retry_after);
    if errcode == "M_LIMIT_EXCEEDED" {
        if let Some(ms) = body.get("retry_after_ms").and_then(|v| v.as_u64()) {
            f.retry_after_secs = Some((ms.div_ceil(1000)).min(1800));
        }
    }
    if !errcode.is_empty() {
        f.message = format!("Matrix {errcode} (HTTP {status})");
    }
    f
}

struct MatrixClient {
    client: reqwest::Client,
    server: String,
    username: String,
    password: String,
    key: TokenKey,
    token: String,
}

impl MatrixClient {
    async fn login(&mut self) -> Result<(), Failure> {
        let resp = self
            .client
            .post(format!("{}/_matrix/client/v3/login", self.server))
            .json(&json!({
                "type": "m.login.password",
                "identifier": {"type": "m.id.user", "user": self.username},
                "password": self.password,
                "initial_device_display_name": "frigate-notify-plus",
            }))
            .send()
            .await
            .map_err(|e| http::classify_reqwest_error(&e))?;
        let (status, text, retry_after) = read_response_raw(resp).await;
        if !(200..300).contains(&status) {
            return Err(matrix_failure(status, &text, retry_after));
        }
        let body: Json = serde_json::from_str(&text).unwrap_or(Json::Null);
        let token = body
            .get("access_token")
            .and_then(|v| v.as_str())
            .filter(|t| !t.is_empty())
            .ok_or_else(|| bad_shape("Matrix", "login response missing access_token"))?;
        self.token = token.to_string();
        cache_put(self.key.clone(), self.token.clone());
        Ok(())
    }

    /// One authenticated request. On `M_UNKNOWN_TOKEN` the cached
    /// token is evicted, we re-login once and retry once.
    async fn request(
        &mut self,
        method: reqwest::Method,
        path: &str,
        body: Option<Json>,
        raw: Option<(Vec<u8>, &'static str)>,
    ) -> Result<(u16, String, Option<u64>), Failure> {
        for attempt in 0..2 {
            let mut req = self
                .client
                .request(method.clone(), format!("{}{path}", self.server))
                .bearer_auth(&self.token);
            if let Some(body) = &body {
                req = req.json(body);
            }
            if let Some((bytes, content_type)) = &raw {
                req = req
                    .header(reqwest::header::CONTENT_TYPE, *content_type)
                    .body(bytes.clone());
            }
            let resp = req
                .send()
                .await
                .map_err(|e| http::classify_reqwest_error(&e))?;
            let (status, text, retry_after) = read_response_raw(resp).await;
            let unknown_token = status == 401
                && serde_json::from_str::<Json>(&text)
                    .ok()
                    .and_then(|b| {
                        b.get("errcode")
                            .and_then(|v| v.as_str())
                            .map(|c| c == "M_UNKNOWN_TOKEN")
                    })
                    .unwrap_or(false);
            if unknown_token && attempt == 0 {
                cache_evict(&self.key);
                self.login().await?;
                continue;
            }
            return Ok((status, text, retry_after));
        }
        unreachable!("request loop always returns")
    }

    async fn request_json(
        &mut self,
        method: reqwest::Method,
        path: &str,
        body: Option<Json>,
    ) -> Result<Json, Failure> {
        let (status, text, retry_after) = self.request(method, path, body, None).await?;
        if (200..300).contains(&status) {
            Ok(serde_json::from_str(&text).unwrap_or(Json::Null))
        } else {
            Err(matrix_failure(status, &text, retry_after))
        }
    }
}

/// Strip HTML for the plain-text `body` that must accompany
/// `formatted_body` (clients that do not render HTML showed an
/// empty message when body was blank — Go comment).
fn strip_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut chars = html.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '<' {
            let mut tag = String::new();
            for t in chars.by_ref() {
                if t == '>' {
                    break;
                }
                tag.push(t);
            }
            let tag = tag.trim().trim_start_matches('/').to_lowercase();
            if tag.starts_with("br") || tag == "p" {
                out.push('\n');
            }
        } else {
            out.push(c);
        }
    }
    out.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

pub(crate) async fn send_matrix(
    profile: &Profile,
    message: &Message,
    rendered: &Rendered,
    opts: &SendOptions,
) -> Result<Option<String>, Failure> {
    let server = profile.get_str("server").trim_end_matches('/').to_string();
    let username = profile.get_str("username");
    let password = profile.get_str("password");
    let room_id = profile.get_str("roomid");
    if server.is_empty() || username.is_empty() || password.is_empty() || room_id.is_empty() {
        return Err(Failure::config(
            "Matrix server/username/password/roomid not configured",
        ));
    }
    if !(room_id.starts_with('!') || room_id.starts_with('#')) || !room_id.contains(':') {
        return Err(Failure::config(
            "Matrix roomid must be a room id (!room:server) or alias (#room:server)",
        ));
    }

    let key: TokenKey = (
        server.clone(),
        username.clone(),
        format!("{:x}", Sha256::digest(password.as_bytes())),
    );
    let mut mc = MatrixClient {
        client: client_for(profile, opts)?,
        server,
        username,
        password,
        token: cache_get(&key).unwrap_or_default(),
        key,
    };
    if mc.token.is_empty() {
        mc.login().await?;
    }

    // Join (idempotent when already joined). The response carries
    // the canonical room id, which also resolves aliases.
    let joined = mc
        .request_json(
            reqwest::Method::POST,
            &format!("/_matrix/client/v3/join/{}", encode_path_segment(&room_id)),
            Some(json!({})),
        )
        .await?;
    let room_id = joined
        .get("room_id")
        .and_then(|v| v.as_str())
        .filter(|r| !r.is_empty())
        .map(str::to_string)
        .unwrap_or(room_id);
    let room_path = encode_path_segment(&room_id);

    // E2EE cut face: an m.room.encryption state event means the
    // room is encrypted and this build cannot send into it. Fail
    // explicitly — never plaintext into an encrypted room, never a
    // faked success. Only an explicit 404 (no such state event)
    // proves the room is unencrypted; a 2xx whose body does not
    // positively carry an `algorithm` string is indeterminate
    // (malformed/proxied/compat homeserver) and fails closed too.
    let (status, text, retry_after) = mc
        .request(
            reqwest::Method::GET,
            &format!("/_matrix/client/v3/rooms/{room_path}/state/m.room.encryption/"),
            None,
            None,
        )
        .await?;
    if (200..300).contains(&status) {
        let state: Json = serde_json::from_str(&text).unwrap_or(Json::Null);
        let algorithm = state
            .get("algorithm")
            .and_then(|v| v.as_str())
            .filter(|a| !a.is_empty());
        if algorithm.is_some() {
            let mut f = Failure::new(
                FailureClass::Config,
                false,
                "matrix_e2ee_unsupported",
                "Matrix 加密房间不支持（E2EE 已砍，SPEC §3.3）：请关闭该房间的加密或改用其他渠道，未发送 / \
                 encrypted Matrix rooms are not supported; disable room encryption or use another channel",
            );
            f.http_status = None;
            return Err(f);
        }
        // 2xx but encryption state unconfirmed: fail closed,
        // retryable so a transient proxy/compat glitch can recover
        // through the redelivery queue instead of dropping.
        return Err(Failure::new(
            FailureClass::Provider,
            true,
            "matrix_encryption_state_unknown",
            "Matrix 房间加密状态无法确认（状态接口返回异常），为避免向加密房间发明文已停止发送 / \
             could not confirm the Matrix room is unencrypted; refusing to send plaintext",
        ));
    } else if status != 404 {
        // Cannot determine encryption state: fail closed rather
        // than risk plaintext into an encrypted room.
        return Err(matrix_failure(status, &text, retry_after));
    }

    // Snapshot first, then text (Go order). A failed upload fails
    // the delivery — never an m.image with no URL.
    if let Some(snapshot) = snapshot_bytes(profile, message) {
        let (status, text, retry_after) = mc
            .request(
                reqwest::Method::POST,
                "/_matrix/media/v3/upload?filename=snapshot.jpg",
                None,
                Some((snapshot.to_vec(), "image/jpeg")),
            )
            .await?;
        if !(200..300).contains(&status) {
            return Err(matrix_failure(status, &text, retry_after));
        }
        let uploaded: Json = serde_json::from_str(&text).unwrap_or(Json::Null);
        let content_uri = uploaded
            .get("content_uri")
            .and_then(|v| v.as_str())
            .filter(|u| u.starts_with("mxc://"))
            .ok_or_else(|| bad_shape("Matrix", "media upload returned no content_uri"))?;
        let image = json!({
            "msgtype": "m.image",
            "body": "snapshot.jpg",
            "url": content_uri,
            "info": {"mimetype": "image/jpeg", "size": snapshot.len()},
        });
        let sent = mc
            .request_json(
                reqwest::Method::PUT,
                &format!(
                    "/_matrix/client/v3/rooms/{room_path}/send/m.room.message/{}",
                    txn_id()
                ),
                Some(image),
            )
            .await?;
        if sent.get("event_id").and_then(|v| v.as_str()).is_none() {
            return Err(bad_shape("Matrix", "image send returned no event_id"));
        }
    }

    let (plain, formatted) = if message.template_context.is_some() {
        // Rendered body is the html template (or a custom template,
        // which Go sends as both bodies verbatim).
        let plain = if profile.get_str("template").is_empty() {
            strip_html(&rendered.body)
        } else {
            rendered.body.clone()
        };
        (plain, rendered.body.clone())
    } else {
        (
            format!("{}\n{}", rendered.title, rendered.body),
            format!(
                "<b>{}</b><br>{}",
                escape_html(&rendered.title),
                escape_html(&rendered.body).replace('\n', "<br>")
            ),
        )
    };
    let text_event = json!({
        "msgtype": "m.text",
        "body": plain.trim(),
        "format": "org.matrix.custom.html",
        "formatted_body": formatted,
    });
    let sent = mc
        .request_json(
            reqwest::Method::PUT,
            &format!(
                "/_matrix/client/v3/rooms/{room_path}/send/m.room.message/{}",
                txn_id()
            ),
            Some(text_event),
        )
        .await?;
    match sent.get("event_id").and_then(|v| v.as_str()) {
        Some(event_id) if !event_id.is_empty() => Ok(Some(event_id.to_string())),
        _ => Err(bad_shape("Matrix", "text send returned no event_id")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_html_keeps_text_and_breaks() {
        assert_eq!(
            strip_html("Detection<br />Camera: <b>front</b> &amp; door"),
            "Detection\nCamera: front & door"
        );
    }

    #[test]
    fn matrix_failure_errcode_and_rate_limit() {
        let f = matrix_failure(
            429,
            r#"{"errcode":"M_LIMIT_EXCEEDED","retry_after_ms":2500}"#,
            None,
        );
        assert!(f.retryable);
        assert_eq!(f.retry_after_secs, Some(3));
        assert!(f.message.contains("M_LIMIT_EXCEEDED"));
        let f = matrix_failure(403, r#"{"errcode":"M_FORBIDDEN"}"#, None);
        assert!(!f.retryable);
        assert_eq!(f.code, "http_403");
    }
}
