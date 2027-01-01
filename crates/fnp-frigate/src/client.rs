//! Frigate HTTP API client + connection probing.
//!
//! Frigate traffic is never proxied and always carries a total
//! timeout (SPEC §4.3). Probing is best-effort prefill, not a
//! promise (SPEC §4.3 probe downgrade): API reachability + camera
//! list are automatic; an MQTT hint from `/api/config` is tried
//! once, fills only missing keys, and failure expands the human
//! "消息服务器" form — the form is the main path.

use crate::http::{HttpOptions, build_client, classify_reqwest_error};
use fnp_core::failure::{Failure, classify_http_status};
use serde::Serialize;
use serde_json::Value as Json;
use std::collections::BTreeMap;
use std::time::Duration;

pub const MAX_SNAPSHOT_BYTES: usize = 10 * 1024 * 1024;
pub const MAX_JSON_BYTES: usize = 5 * 1024 * 1024;

/// Event ids come from MQTT payloads / old ledger rows and are
/// interpolated into a URL path carrying the Frigate login cookie.
/// Only the real Frigate id charset is allowed; anything with
/// `/ ? # ..` or whitespace is rejected before any request is
/// made (R2 P1-8 path injection).
pub fn validate_event_id(event_id: &str) -> Result<&str, Failure> {
    if event_id.is_empty()
        || event_id.len() > 128
        || event_id.contains("..")
        || !event_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return Err(Failure::config(format!(
            "invalid event id {event_id:?}: refusing to build Frigate URL"
        )));
    }
    Ok(event_id)
}

/// Percent-encode one URL path segment (defence in depth behind
/// `validate_event_id`, and for channel device keys/topics).
pub fn encode_path_segment(segment: &str) -> String {
    let mut out = String::new();
    for b in segment.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn looks_like_image(bytes: &[u8], content_type: &str) -> bool {
    if content_type.starts_with("image/") {
        return true;
    }
    bytes.starts_with(&[0xFF, 0xD8, 0xFF]) // JPEG
        || bytes.starts_with(&[0x89, b'P', b'N', b'G']) // PNG
        || (bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
}

async fn read_capped(resp: reqwest::Response, cap: usize, what: &str) -> Result<Vec<u8>, Failure> {
    if let Some(len) = resp.content_length() {
        if len > cap as u64 {
            return Err(Failure::config(format!(
                "{what} response too large ({len} bytes, cap {cap})"
            )));
        }
    }
    let mut resp = resp;
    let mut buf: Vec<u8> = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| classify_reqwest_error(&e))? {
        if buf.len() + chunk.len() > cap {
            return Err(Failure::config(format!(
                "{what} response exceeded {cap} byte cap"
            )));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

#[derive(Debug, Clone)]
pub struct FrigateConfig {
    pub server: String,
    pub username: String,
    pub password: String,
    pub ignoressl: bool,
    /// Custom headers from `frigate.headers` (name -> value).
    pub headers: Vec<(String, String)>,
    pub timeout: Duration,
}

impl Default for FrigateConfig {
    fn default() -> Self {
        Self {
            server: String::new(),
            username: String::new(),
            password: String::new(),
            ignoressl: false,
            headers: Vec::new(),
            timeout: Duration::from_secs(10),
        }
    }
}

#[derive(Clone)]
pub struct FrigateClient {
    cfg: FrigateConfig,
    http: reqwest::Client,
}

#[derive(Debug, Clone, Serialize)]
pub struct CameraInfo {
    pub id: String,
    pub enabled: bool,
    /// objects.track labels for this camera (chip grey-out判据).
    pub track_labels: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct MqttHint {
    pub host: String,
    pub port: Option<u16>,
    pub topic_prefix: Option<String>,
}

impl FrigateClient {
    pub fn new(cfg: FrigateConfig) -> Result<Self, Failure> {
        let http = build_client(&HttpOptions {
            timeout: cfg.timeout,
            ignoressl: cfg.ignoressl,
            cookie_store: true,
            proxy: None, // Frigate is never proxied.
            ..Default::default()
        })?;
        Ok(Self { cfg, http })
    }

    pub fn server(&self) -> &str {
        &self.cfg.server
    }

    fn url(&self, path: &str) -> String {
        format!(
            "{}/{}",
            self.cfg.server.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let mut req = self.http.request(method, self.url(path));
        for (name, value) in &self.cfg.headers {
            req = req.header(name.as_str(), value.as_str());
        }
        req
    }

    /// Login with username/password, storing the session cookie.
    /// Frigate 8971 auth shape: POST /api/login {user, password}.
    async fn login(&self) -> Result<(), Failure> {
        if self.cfg.username.is_empty() {
            return Err(Failure::auth(
                "Frigate requires login but no username is configured",
            ));
        }
        let resp = self
            .request(reqwest::Method::POST, "/api/login")
            .json(&serde_json::json!({
                "user": self.cfg.username,
                "password": self.cfg.password,
            }))
            .send()
            .await
            .map_err(|e| classify_reqwest_error(&e))?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(classify_http_status(resp.status().as_u16(), None))
        }
    }

    /// GET with one login-and-retry on 401 when credentials exist.
    async fn get(&self, path: &str) -> Result<reqwest::Response, Failure> {
        let resp = self
            .request(reqwest::Method::GET, path)
            .send()
            .await
            .map_err(|e| classify_reqwest_error(&e))?;
        if resp.status().as_u16() == 401 && !self.cfg.username.is_empty() {
            self.login().await?;
            return self
                .request(reqwest::Method::GET, path)
                .send()
                .await
                .map_err(|e| classify_reqwest_error(&e));
        }
        Ok(resp)
    }

    pub(crate) async fn get_json(&self, path: &str) -> Result<Json, Failure> {
        let resp = self.get(path).await?;
        if !resp.status().is_success() {
            return Err(classify_http_status(resp.status().as_u16(), None));
        }
        let bytes = read_capped(resp, MAX_JSON_BYTES, "Frigate JSON").await?;
        serde_json::from_slice::<Json>(&bytes)
            .map_err(|e| Failure::config(format!("Frigate response was not valid JSON: {e}")))
    }

    pub async fn version(&self) -> Result<String, Failure> {
        let resp = self.get("/api/version").await?;
        if !resp.status().is_success() {
            return Err(classify_http_status(resp.status().as_u16(), None));
        }
        let bytes = read_capped(resp, 64 * 1024, "Frigate version").await?;
        let text = String::from_utf8_lossy(&bytes);
        let version = text.trim().trim_matches('"').trim().to_string();
        // A captive-portal / login HTML page on 2xx is not Frigate.
        let plausible = version.len() <= 64
            && !version.contains('<')
            && version.chars().next().is_some_and(|c| c.is_ascii_digit())
            && version.contains('.');
        if !plausible {
            return Err(Failure::config(format!(
                "Frigate /api/version returned an unexpected body (not a version): {}",
                version.chars().take(80).collect::<String>()
            )));
        }
        Ok(version)
    }

    /// Camera list + track-label union + MQTT hint from /api/config.
    pub async fn cameras_and_hint(&self) -> Result<(Vec<CameraInfo>, Option<MqttHint>), Failure> {
        let config = self.get_json("/api/config").await?;
        if config.get("cameras").and_then(|v| v.as_object()).is_none() {
            return Err(Failure::config(
                "Frigate /api/config has no cameras object (peer may not be Frigate)",
            ));
        }
        Ok(parse_config_cameras(&config))
    }

    pub async fn event(&self, event_id: &str) -> Result<Json, Failure> {
        let event_id = validate_event_id(event_id)?;
        self.get_json(&format!("/api/events/{}", encode_path_segment(event_id)))
            .await
    }

    /// Snapshot bytes with late-ready retry: Frigate 404s until the
    /// snapshot is written; retry only on 404 (Go rhythm 2s ×
    /// max_snap_retry, both configurable for tests).
    pub async fn snapshot(
        &self,
        event_id: &str,
        query: &str,
        max_retries: u32,
        interval: Duration,
    ) -> Result<Vec<u8>, Failure> {
        let event_id = validate_event_id(event_id)?;
        let path = if query.is_empty() {
            format!("/api/events/{}/snapshot.jpg", encode_path_segment(event_id))
        } else {
            format!(
                "/api/events/{}/snapshot.jpg?{query}",
                encode_path_segment(event_id)
            )
        };
        let mut attempt = 0;
        loop {
            attempt += 1;
            let resp = self.get(&path).await?;
            let status = resp.status().as_u16();
            if resp.status().is_success() {
                let content_type = resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                let bytes = read_capped(resp, MAX_SNAPSHOT_BYTES, "snapshot").await?;
                // A login page / HTML error on 2xx is not a snapshot;
                // never hand it to channels as image/jpeg (P1-8).
                if bytes.is_empty() || !looks_like_image(&bytes, &content_type) {
                    return Err(Failure::config(format!(
                        "snapshot response is not an image (content-type {content_type:?}, {} bytes)",
                        bytes.len()
                    )));
                }
                return Ok(bytes);
            }
            let failure = classify_http_status(status, None);
            if status == 404 && attempt <= max_retries {
                tokio::time::sleep(interval).await;
                continue;
            }
            return Err(failure);
        }
    }
}

pub fn parse_config_cameras(config: &Json) -> (Vec<CameraInfo>, Option<MqttHint>) {
    let mut cameras = Vec::new();
    if let Some(map) = config.get("cameras").and_then(|v| v.as_object()) {
        for (id, cam) in map {
            let track_labels = cam
                .get("objects")
                .and_then(|o| o.get("track"))
                .and_then(|t| t.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            cameras.push(CameraInfo {
                id: id.clone(),
                enabled: cam.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true),
                track_labels,
            });
        }
    }
    cameras.sort_by(|a, b| a.id.cmp(&b.id));
    let hint = config.get("mqtt").and_then(|mqtt| {
        let host = mqtt.get("host").and_then(|v| v.as_str()).unwrap_or("");
        if host.is_empty() {
            None
        } else {
            Some(MqttHint {
                host: host.to_string(),
                port: mqtt
                    .get("port")
                    .and_then(|v| v.as_u64())
                    .and_then(|p| u16::try_from(p).ok()),
                topic_prefix: mqtt
                    .get("topic_prefix")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
            })
        }
    });
    (cameras, hint)
}

#[derive(Debug, Clone, Serialize)]
pub struct ProbeResult {
    pub reachable: bool,
    pub version: Option<String>,
    pub cameras: Vec<CameraInfo>,
    /// Union of objects.track across enabled cameras.
    pub track_labels_union: Vec<String>,
    pub mqtt_hint: Option<MqttHint>,
    /// One trial connection to the hint, when a hint existed.
    pub mqtt_trial_ok: Option<bool>,
    pub mqtt_trial_detail: String,
    /// Config paths -> values that may be filled (missing keys only).
    pub fill: BTreeMap<String, Json>,
    /// True when the human form must be shown (no hint / trial failed).
    pub human_form_needed: bool,
    /// Plain-language outcome for the simple UI. Never claims
    /// full-auto MQTT discovery.
    pub message: String,
    pub failure: Option<Failure>,
    /// Whether stored MQTT credentials were sent on the trial
    /// connection. The engine only allows that to a hint host that
    /// matches the configured MQTT/Frigate host (R2 P1-7); the UI
    /// must show this honestly.
    #[serde(default)]
    pub mqtt_credentials_sent: bool,
}

/// Probe a Frigate address. `present_mqtt_keys` lists config paths
/// already present in the file (e.g. `frigate.mqtt.server`); fill
/// values are produced only for absent keys (MAPPING §2.2).
/// `trial` performs the one MQTT trial connection to (host, port).
pub async fn probe<F, Fut>(
    cfg: FrigateConfig,
    present_mqtt_keys: &[String],
    trial: F,
) -> ProbeResult
where
    F: FnOnce(String, u16) -> Fut,
    Fut: std::future::Future<Output = Result<(), Failure>>,
{
    let mut result = ProbeResult {
        reachable: false,
        version: None,
        cameras: Vec::new(),
        track_labels_union: Vec::new(),
        mqtt_hint: None,
        mqtt_trial_ok: None,
        mqtt_trial_detail: String::new(),
        fill: BTreeMap::new(),
        human_form_needed: true,
        message: String::new(),
        failure: None,
        mqtt_credentials_sent: false,
    };
    let client = match FrigateClient::new(cfg) {
        Ok(c) => c,
        Err(f) => {
            result.message = f.message.clone();
            result.failure = Some(f);
            return result;
        }
    };
    match client.version().await {
        Ok(version) => {
            result.reachable = true;
            result.version = Some(version);
        }
        Err(f) => {
            result.message = format!("连不上 Frigate：{}", f.message);
            result.failure = Some(f);
            return result;
        }
    }
    match client.cameras_and_hint().await {
        Ok((cameras, hint)) => {
            result.track_labels_union = {
                let mut union: Vec<String> = Vec::new();
                for cam in cameras.iter().filter(|c| c.enabled) {
                    for label in &cam.track_labels {
                        if !union.contains(label) {
                            union.push(label.clone());
                        }
                    }
                }
                union
            };
            result.cameras = cameras;
            result.mqtt_hint = hint;
        }
        Err(f) => {
            result.message = format!("Frigate 能连上，但读不到摄像头列表：{}", f.message);
            result.failure = Some(f);
            return result;
        }
    }
    let Some(hint) = result.mqtt_hint.clone() else {
        result.message =
            "已连上 Frigate 并读到摄像头。消息服务器需要手动填写（在下方表单里填地址即可）。"
                .into();
        return result;
    };
    let port = hint.port.unwrap_or(1883);
    match trial(hint.host.clone(), port).await {
        Ok(()) => {
            result.mqtt_trial_ok = Some(true);
            result.human_form_needed = false;
            // Fill only missing keys, and say so plainly.
            let mut fill = BTreeMap::new();
            let mut offer = |path: &str, value: Json| {
                if !present_mqtt_keys.iter().any(|p| p == path) {
                    fill.insert(path.to_string(), value);
                }
            };
            offer("frigate.mqtt.enabled", Json::Bool(true));
            offer("frigate.mqtt.server", Json::String(hint.host.clone()));
            offer("frigate.mqtt.port", Json::from(port));
            if let Some(prefix) = &hint.topic_prefix {
                offer("frigate.mqtt.topic_prefix", Json::String(prefix.clone()));
            }
            result.fill = fill;
            result.message = if result.fill.is_empty() {
                "已连上 Frigate，消息服务器试连成功（已有配置未改动）。".into()
            } else {
                "已连上 Frigate，消息服务器试连成功，已自动填入缺失项（保存后生效）。".into()
            };
        }
        Err(f) => {
            result.mqtt_trial_ok = Some(false);
            result.mqtt_trial_detail = f.message.clone();
            result.message = format!(
                "已连上 Frigate 并读到摄像头，但消息服务器试连没成功（{}）。请在下方表单里手动填写消息服务器。",
                f.message
            );
            result.failure = Some(f);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_id_injection_rejected() {
        for bad in [
            "../../config",
            "x?y=1",
            "x#frag",
            "a/b",
            "",
            "a b",
            "..",
            "a\\b",
        ] {
            assert!(validate_event_id(bad).is_err(), "{bad:?}");
        }
        assert!(validate_event_id("1735689600.123-abc_DEF").is_ok());
        assert_eq!(encode_path_segment("a/b?c"), "a%2Fb%3Fc");
        assert!(looks_like_image(&[0xFF, 0xD8, 0xFF, 0xE0], "text/html"));
        assert!(!looks_like_image(b"<html>login</html>", "text/html"));
    }

    #[test]
    fn parse_cameras_and_hint() {
        let config = serde_json::json!({
            "cameras": {
                "front": {"enabled": true, "objects": {"track": ["person", "car"]}},
                "back": {"enabled": false, "objects": {"track": ["cat"]}}
            },
            "mqtt": {"enabled": true, "host": "mosquitto", "port": 1883, "topic_prefix": "frigate"}
        });
        let (cameras, hint) = parse_config_cameras(&config);
        assert_eq!(cameras.len(), 2);
        assert_eq!(cameras[1].id, "front");
        assert_eq!(hint.unwrap().host, "mosquitto");
    }
}
