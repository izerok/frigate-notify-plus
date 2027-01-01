//! Channel senders (SPEC §4.1/§5.2): all 12 channels since M3
//! (Telegram/Bark/ntfy/Gotify/Discord/SMTP/Webhook from M1, plus
//! Pushover/Apprise/Mattermost/Matrix/Signal) with test send,
//! snapshot attachment, six-class failure classification and
//! in-request retry on 429/503/504 (Pushover excluded: Go sends
//! exactly once, a retry duplicates emergency alerts). Matrix is
//! CS-API direct; encrypted rooms fail explicitly, never a faked
//! send (SPEC §3.3 cut face).
//!
//! Protocol shapes follow AUDIT-GO §3.0 / the Go senders. Template
//! rendering uses the fnp-core Go-template subset; a render failure
//! sends fallback text and flags `template_failed` for the ledger
//! (`template_render_failed`, SPEC §3.2).
//!
//! Notification action buttons: [`actions`] is the unified action
//! model + signed-token mint/verify, [`telegram_buttons`] the
//! Telegram inline keyboard render/parse/handle core. The runtime
//! owns the actions secret file, polling and applying actions.

pub mod actions;
pub mod apprise;
pub mod http;
pub mod matrix;
pub mod mattermost;
pub mod pushover;
pub mod signal;
pub mod smtp;
pub mod telegram_buttons;

use fnp_core::failure::{Failure, classify_body_code, classify_http_status};
use fnp_core::template::{Value as TemplateValue, builtin_template, render_with_env};
use serde::Serialize;
use serde_json::{Map, Value as Json, json};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize)]
pub struct ChannelInfo {
    pub provider: &'static str,
    /// Historical M1 set membership (kept for existing UI/API
    /// consumers); since M3 every provider sends, see `supported`.
    pub m1_supported: bool,
    /// True when this build can send to the provider (M3: 12/12).
    pub supported: bool,
}

pub fn catalogue() -> Vec<ChannelInfo> {
    fnp_core::PROVIDERS
        .iter()
        .map(|p| ChannelInfo {
            provider: p,
            m1_supported: fnp_core::is_m1_supported(p),
            supported: fnp_core::is_supported(p),
        })
        .collect()
}

/// One `alerts.<provider>[index]` profile from the effective config.
#[derive(Debug, Clone)]
pub struct Profile {
    pub provider: String,
    pub index: usize,
    pub enabled: bool,
    pub fields: Map<String, Json>,
}

impl Profile {
    pub fn key(&self) -> String {
        format!("{}#{}", self.provider, self.index)
    }
    pub fn get_str(&self, field: &str) -> String {
        self.fields
            .get(field)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    }
    pub fn get_bool(&self, field: &str, default: bool) -> bool {
        self.fields
            .get(field)
            .and_then(|v| v.as_bool())
            .unwrap_or(default)
    }
    pub fn get_i64(&self, field: &str, default: i64) -> i64 {
        self.fields
            .get(field)
            .and_then(|v| v.as_i64())
            .unwrap_or(default)
    }
    /// String list field (`urls`, `tags`, `recipients`,
    /// `action_buttons`, …). A lone string is accepted as a
    /// one-element list (hand-edited configs do this).
    pub fn get_string_list(&self, field: &str) -> Vec<String> {
        match self.fields.get(field) {
            Some(Json::Array(items)) => items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect(),
            Some(Json::String(s)) if !s.is_empty() => vec![s.clone()],
            _ => Vec::new(),
        }
    }
    /// Per-profile filters (advanced): cameras/labels allow lists
    /// and quiet hours. Empty allow list = all.
    pub fn filters(&self) -> ProfileFilters {
        let filters = self.fields.get("filters");
        let list = |name: &str| -> Vec<String> {
            filters
                .and_then(|f| f.get(name))
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        };
        ProfileFilters {
            cameras: list("cameras"),
            labels: list("labels"),
            quiet_start: filters
                .and_then(|f| f.get("quiet"))
                .and_then(|q| q.get("start"))
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            quiet_end: filters
                .and_then(|f| f.get("quiet"))
                .and_then(|q| q.get("end"))
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProfileFilters {
    pub cameras: Vec<String>,
    pub labels: Vec<String>,
    pub quiet_start: String,
    pub quiet_end: String,
}

impl ProfileFilters {
    /// `Some(detail)` when this profile filters the event out.
    /// `minute_of_day` is local time for per-profile quiet hours.
    pub fn exclusion(&self, camera: &str, labels: &[String], minute_of_day: i64) -> Option<String> {
        if !self.cameras.is_empty() && !self.cameras.iter().any(|c| c == camera) {
            return Some(format!("profile filter: camera {camera} not in allow list"));
        }
        if !self.labels.is_empty() && !labels.iter().any(|l| self.labels.iter().any(|a| a == l)) {
            return Some("profile filter: label not in allow list".into());
        }
        if let (Some(start), Some(end)) = (
            fnp_core::judge::parse_hhmm(&self.quiet_start),
            fnp_core::judge::parse_hhmm(&self.quiet_end),
        ) {
            let in_quiet = if start <= end {
                minute_of_day >= start && minute_of_day < end
            } else {
                minute_of_day >= start || minute_of_day < end
            };
            if in_quiet && start != end {
                return Some(format!(
                    "profile filter: quiet hours {}-{}",
                    self.quiet_start, self.quiet_end
                ));
            }
        }
        None
    }
}

/// All profiles from the effective config DOM, provider order as in
/// `fnp_core::PROVIDERS`, index order preserved (identity).
pub fn profiles_from_effective(effective: &Json) -> Vec<Profile> {
    let mut out = Vec::new();
    for provider in fnp_core::PROVIDERS {
        if let Some(arr) = effective
            .get("alerts")
            .and_then(|a| a.get(provider))
            .and_then(|v| v.as_array())
        {
            for (index, fields) in arr.iter().enumerate() {
                let fields = fields.as_object().cloned().unwrap_or_default();
                out.push(Profile {
                    provider: provider.to_string(),
                    index,
                    enabled: fields
                        .get("enabled")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                    fields,
                });
            }
        }
    }
    out
}

/// A message to deliver. For alerts the runtime supplies
/// `template_context` and each profile renders its own title/body;
/// for test/summary messages `title`/`body` are final text.
#[derive(Debug, Clone, Default)]
pub struct Message {
    pub title: String,
    pub body: String,
    pub snapshot: Option<Vec<u8>>,
    /// Public snapshot URL (Bark/Gotify image, webhook links).
    pub snapshot_url: Option<String>,
    pub link_url: String,
    pub review_id: String,
    pub event_id: String,
    pub camera: String,
    pub labels: Vec<String>,
    pub is_test: bool,
    pub template_context: Option<TemplateValue>,
    /// `alerts.general.title` fallback.
    pub general_title: String,
    pub language: String,
    pub attach_snapshot: bool,
    /// ntfy/Gotify priority override (threat mapping done upstream).
    pub priority: Option<i64>,
    /// Telegram disable_notification (threat silent mapping).
    pub silent: bool,
    /// Telegram message id to edit in place (GenAI update);
    /// Bark/ntfy update via sequence id instead.
    pub edit_message_id: Option<String>,
    /// Webhook default-body extras (zones/score/genai/...).
    pub webhook_extra: Map<String, Json>,
    /// Pushover priority from the threat mapping
    /// (`alerts.general.threat_priority.pushover_*`, resolved by the
    /// runtime). A non-zero profile `priority` wins over this
    /// (Go `pushoverPriority`); `None` means no mapping applied.
    pub pushover_priority: Option<i64>,
    /// Telegram inline-keyboard state at send/edit time (current
    /// mute/ack/feedback), supplied by the runtime. Only used when
    /// the profile has `buttons_enabled`.
    pub button_state: telegram_buttons::TelegramButtonState,
}

pub type EnvLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

#[derive(Clone)]
pub struct SendOptions {
    pub timeout: Duration,
    /// In-request retry switch (`delivery_retry.enabled` in Go also
    /// gates the 429/503/504 request retry, AUDIT-GO §1.4).
    pub delivery_retry_enabled: bool,
    pub max_attempts: u32,
    pub backoff_base: Duration,
    pub global_proxy: String,
    pub global_no_proxy: Vec<String>,
    /// Telegram Bot API base override (tests / self-hosted Bot API
    /// server). Empty = https://api.telegram.org.
    pub telegram_api_base: String,
    /// Pushover API base override (tests). Empty =
    /// https://api.pushover.net/1 (Go hard-codes this endpoint).
    pub pushover_api_base: String,
    /// Actions signing secret bytes (>= 32), loaded/created by the
    /// runtime from the `actions_secret` file. When present,
    /// Telegram inline buttons are minted in the signed fn2 form;
    /// when absent they fall back to the unsigned Go fn1 form.
    /// Never log, export or back this up (SPEC §6.4).
    pub actions_secret: Option<Vec<u8>>,
    /// Phone-reachable console base URL
    /// (`alerts.actions.callback_base_url`, no trailing slash).
    /// Empty = ntfy/Gotify action buttons are not rendered (the
    /// phone executes the callback itself, so it must be able to
    /// reach this address). Telegram buttons do not need it.
    pub callback_base_url: String,
    pub env: EnvLookup,
}

impl Default for SendOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(10),
            delivery_retry_enabled: false,
            max_attempts: 4,
            backoff_base: Duration::from_millis(500),
            global_proxy: String::new(),
            global_no_proxy: Vec::new(),
            telegram_api_base: String::new(),
            pushover_api_base: String::new(),
            actions_secret: None,
            callback_base_url: String::new(),
            env: Arc::new(|k| std::env::var(k).ok()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStatus {
    Sent,
    Failed,
    Skipped,
    /// M1-era status for the five then-undelivered channels. Since
    /// M3 all 12 providers send and this is never produced; the
    /// variant stays so existing runtime/API matches keep compiling
    /// until they drop it.
    UnsupportedM1,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeliveryOutcome {
    pub provider: String,
    pub index: usize,
    pub status: DeliveryStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<Failure>,
    pub latency_ms: u64,
    pub attempts: u32,
    pub template_failed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl DeliveryOutcome {
    fn base(profile: &Profile, status: DeliveryStatus) -> Self {
        Self {
            provider: profile.provider.clone(),
            index: profile.index,
            status,
            failure: None,
            latency_ms: 0,
            attempts: 0,
            template_failed: false,
            message_id: None,
            detail: String::new(),
        }
    }
    pub fn skipped(profile: &Profile, detail: impl Into<String>) -> Self {
        let mut out = Self::base(profile, DeliveryStatus::Skipped);
        out.detail = detail.into();
        out
    }
    pub fn to_json(&self) -> Json {
        serde_json::to_value(self).unwrap_or(Json::Null)
    }
}

/// Default template format per provider (Go renderMessage choice).
fn default_format(provider: &str) -> &'static str {
    // Go renderMessage choice per sender.
    match provider {
        "discord" | "gotify" | "apprise_api" | "mattermost" => "markdown",
        "smtp" | "telegram" | "matrix" | "pushover" => "html",
        _ => "plaintext",
    }
}

pub(crate) struct Rendered {
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) template_failed: bool,
}

/// Render title/body for one profile. Custom template/title win;
/// failure falls back to the default template / fallback text and
/// flags the ledger (never drops the alert).
fn render_for_profile(profile: &Profile, message: &Message, opts: &SendOptions) -> Rendered {
    let Some(context) = &message.template_context else {
        return Rendered {
            title: message.title.clone(),
            body: message.body.clone(),
            template_failed: false,
        };
    };
    let mut template_failed = false;
    let env = |k: &str| (opts.env)(k);

    let title_template = {
        let t = profile.get_str("title");
        if t.is_empty() {
            message.general_title.clone()
        } else {
            t
        }
    };
    let title = if title_template.is_empty() {
        "Frigate Alert".to_string()
    } else {
        match render_with_env(&title_template, context, &env) {
            Ok(t) if !t.trim().is_empty() => t.trim().to_string(),
            Ok(_) => {
                template_failed = true;
                "Frigate Alert".to_string()
            }
            Err(_) => {
                template_failed = true;
                "Frigate Alert".to_string()
            }
        }
    };

    // Webhook template may be an arbitrary JSON structure in config.
    let custom_template = match profile.fields.get("template") {
        Some(Json::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(other) if !other.is_null() => Some(other.to_string()),
        _ => None,
    };
    let body = match custom_template {
        Some(template) => match render_with_env(&template, context, &env) {
            Ok(b) => b,
            Err(_) => {
                template_failed = true;
                fallback_body(message)
            }
        },
        None => {
            let format = default_format(&profile.provider);
            match render_with_env(builtin_template(format), context, &env) {
                Ok(b) => b.trim_end().to_string(),
                Err(_) => {
                    template_failed = true;
                    fallback_body(message)
                }
            }
        }
    };
    Rendered {
        title,
        body,
        template_failed,
    }
}

fn fallback_body(message: &Message) -> String {
    let label = message.labels.first().cloned().unwrap_or_default();
    if message.language == "en" {
        format!(
            "Frigate alert: {label} detected on {} (message template failed)",
            message.camera
        )
    } else {
        format!(
            "Frigate 提醒：{} 在 {} 被检测到（消息模板渲染失败，已用默认文案）",
            label, message.camera
        )
    }
}

/// Render a header/param template value; failure sends the raw
/// value (Go renderHTTPKV policy) and flags the ledger.
pub(crate) fn render_kv(
    raw: &str,
    message: &Message,
    opts: &SendOptions,
    template_failed: &mut bool,
) -> String {
    let Some(context) = &message.template_context else {
        return raw.to_string();
    };
    if !raw.contains("{{") {
        return raw.to_string();
    }
    let env = |k: &str| (opts.env)(k);
    match render_with_env(raw, context, &env) {
        Ok(v) => v,
        Err(_) => {
            *template_failed = true;
            raw.to_string()
        }
    }
}

pub(crate) fn kv_pairs(profile: &Profile, field: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(arr) = profile.fields.get(field).and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(map) = item.as_object() {
                for (k, v) in map {
                    if let Some(v) = v.as_str() {
                        out.push((k.clone(), v.to_string()));
                    }
                }
            }
        }
    }
    out
}

fn profile_proxy<'a>(profile: &'a Profile, opts: &'a SendOptions) -> Option<&'a str> {
    let own = profile.fields.get("proxy").and_then(|v| v.as_str());
    match own {
        Some(p) if !p.is_empty() => Some(p),
        _ => {
            if opts.global_proxy.is_empty() {
                None
            } else {
                Some(opts.global_proxy.as_str())
            }
        }
    }
}

pub(crate) fn client_for(
    profile: &Profile,
    opts: &SendOptions,
) -> Result<reqwest::Client, Failure> {
    // Bark/Pushover ignoressl is hard-coded false in Go (no such
    // field); telegram/discord have no ignoressl field either.
    let ignoressl = match profile.provider.as_str() {
        "bark" | "telegram" | "discord" | "pushover" => false,
        _ => profile.get_bool("ignoressl", false),
    };
    http::build_client(
        opts.timeout,
        ignoressl,
        profile_proxy(profile, opts),
        &opts.global_no_proxy,
    )
}

pub(crate) fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect()
    }
}

/// Send one message to one profile, with in-request retry.
pub async fn send(profile: &Profile, message: &Message, opts: &SendOptions) -> DeliveryOutcome {
    let started = Instant::now();
    if !fnp_core::is_supported(&profile.provider) {
        // Unknown provider key: explicit config failure, never a
        // faked send. (All 12 known providers send since M3.)
        let mut out = DeliveryOutcome::base(profile, DeliveryStatus::Failed);
        out.failure = Some(Failure::config(format!(
            "unknown channel provider {:?} (not one of the 12)",
            profile.provider
        )));
        out.latency_ms = started.elapsed().as_millis() as u64;
        return out;
    }
    let rendered = render_for_profile(profile, message, opts);
    let mut template_failed = rendered.template_failed;
    let max_attempts = if opts.delivery_retry_enabled {
        opts.max_attempts.max(1)
    } else {
        1
    };
    let mut attempt = 0;
    let result = loop {
        attempt += 1;
        let attempt_result =
            send_once(profile, message, &rendered, opts, &mut template_failed).await;
        match attempt_result {
            Ok(message_id) => break Ok(message_id),
            Err(failure) => {
                // Auth/config/provider failures stop immediately;
                // only 429/503/504 retry in-request. Pushover never
                // retries in-request (Go HTTPPostProxiedOnce: the API
                // may have accepted the message even when the
                // response is lost, worst for emergency priority).
                if attempt < max_attempts
                    && failure.in_request_retryable()
                    && profile.provider != "pushover"
                {
                    // Retry-After: 0 must not spin zero-interval
                    // retries (R2 P1-12): floor is the exponential
                    // backoff, plus jitter so many profiles/events
                    // do not retry in lockstep.
                    let floor = opts.backoff_base * 2u32.pow(attempt - 1);
                    let backoff = failure
                        .retry_after_secs
                        .map(Duration::from_secs)
                        .unwrap_or(floor)
                        .max(floor)
                        .min(Duration::from_secs(30));
                    let jitter_ms = (std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.subsec_nanos() as u64)
                        .unwrap_or(0)
                        ^ ((attempt as u64) << 16))
                        % 250;
                    tokio::time::sleep(backoff + Duration::from_millis(jitter_ms)).await;
                    continue;
                }
                break Err(failure);
            }
        }
    };
    let mut out = match result {
        Ok(message_id) => {
            let mut out = DeliveryOutcome::base(profile, DeliveryStatus::Sent);
            out.message_id = message_id;
            out
        }
        Err(failure) => {
            let mut out = DeliveryOutcome::base(profile, DeliveryStatus::Failed);
            out.failure = Some(failure);
            out
        }
    };
    out.attempts = attempt;
    out.template_failed = template_failed;
    out.latency_ms = started.elapsed().as_millis() as u64;
    out
}

/// Test send: fixed test text, same protocol path as a real alert.
pub async fn send_test(profile: &Profile, language: &str, opts: &SendOptions) -> DeliveryOutcome {
    let (title, body) = if language == "en" {
        (
            "Frigate Notify test".to_string(),
            "This is a test notification from Frigate Notify Plus. If you received it, the channel works.".to_string(),
        )
    } else {
        (
            "Frigate Notify 测试".to_string(),
            "这是一条来自 Frigate Notify Plus 的测试通知。收到它说明这个渠道能正常发送。"
                .to_string(),
        )
    };
    let message = Message {
        title,
        body,
        is_test: true,
        language: language.to_string(),
        attach_snapshot: false,
        ..Default::default()
    };
    send(profile, &message, opts).await
}

async fn send_once(
    profile: &Profile,
    message: &Message,
    rendered: &Rendered,
    opts: &SendOptions,
    template_failed: &mut bool,
) -> Result<Option<String>, Failure> {
    match profile.provider.as_str() {
        "telegram" => send_telegram(profile, message, rendered, opts).await,
        "bark" => send_bark(profile, message, rendered, opts).await,
        "ntfy" => send_ntfy(profile, message, rendered, opts, template_failed).await,
        "gotify" => send_gotify(profile, message, rendered, opts).await,
        "discord" => send_discord(profile, message, rendered, opts).await,
        "webhook" => send_webhook(profile, message, rendered, opts, template_failed).await,
        "smtp" => smtp::send_smtp(profile, message, rendered, opts).await,
        "pushover" => pushover::send_pushover(profile, message, rendered, opts).await,
        "apprise_api" => apprise::send_apprise(profile, message, rendered, opts).await,
        "mattermost" => {
            mattermost::send_mattermost(profile, message, rendered, opts, template_failed).await
        }
        "matrix" => matrix::send_matrix(profile, message, rendered, opts).await,
        "signal" => signal::send_signal(profile, message, rendered, opts).await,
        other => Err(Failure::config(format!(
            "unknown channel provider {other:?}"
        ))),
    }
}

/// Read a channel response. 2xx alone is NOT success (R2 P1-1):
/// callers validate the provider's success shape with
/// `expect_*` below. Non-JSON bodies are preserved as text so a
/// shape check can fail explicitly instead of swallowing decode
/// errors into `Null` (pitfall 5).
/// Raw response read for channels whose error body carries the
/// classification detail (Pushover `errors[]`, Matrix `errcode`).
/// Returns `(status, body_text, retry_after_secs)` unclassified.
pub(crate) async fn read_response_raw(resp: reqwest::Response) -> (u16, String, Option<u64>) {
    let status = resp.status().as_u16();
    let retry_after = http::retry_after_secs(resp.headers());
    let text = resp.text().await.unwrap_or_default();
    (status, text, retry_after)
}

/// Text for channels with no title field (Mattermost/Signal/Matrix):
/// alert bodies already carry the event detail (Go sends the
/// rendered message only); test/summary messages prepend the title
/// so it is not lost.
pub(crate) fn plain_text(message: &Message, rendered: &Rendered) -> String {
    if message.template_context.is_some() || rendered.title.is_empty() {
        rendered.body.clone()
    } else {
        format!("{}\n{}", rendered.title, rendered.body)
    }
}

pub(crate) async fn check_response(resp: reqwest::Response) -> Result<(u16, Json), Failure> {
    let (status, text, retry_after) = read_response_raw(resp).await;
    if (200..300).contains(&status) {
        let body: Json = serde_json::from_str(&text).unwrap_or(Json::Null);
        Ok((status, body))
    } else if (300..400).contains(&status) {
        // Redirects are not followed (see http.rs); a 3xx from a
        // channel endpoint is a misconfiguration, not delivery.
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

pub(crate) fn bad_shape(provider: &str, detail: &str) -> Failure {
    let mut f = Failure::provider(format!(
        "{provider} response did not confirm delivery: {detail}"
    ));
    f.code = "bad_response_shape".into();
    f
}

/// Telegram: `{"ok":true,"result":{...}}` required.
fn expect_telegram(body: &Json) -> Result<Option<String>, Failure> {
    match body.get("ok").and_then(|v| v.as_bool()) {
        Some(true) => Ok(telegram_message_id(body)),
        Some(false) => {
            let code = body
                .get("error_code")
                .and_then(|v| v.as_u64())
                .unwrap_or(400) as u16;
            Err(classify_body_code(code))
        }
        None => Err(bad_shape("Telegram", "missing ok=true in response body")),
    }
}

/// Bark: `code: 200` must be present (empty/non-JSON is failure).
fn expect_bark(body: &Json) -> Result<Option<String>, Failure> {
    match body.get("code").and_then(|v| v.as_u64()) {
        Some(200) => Ok(None),
        Some(code) => Err(classify_body_code(code as u16)),
        None => Err(bad_shape("Bark", "missing code=200 in response body")),
    }
}

/// ntfy/Gotify/Discord: a message id must be present.
fn expect_id(provider: &str, body: &Json) -> Result<Option<String>, Failure> {
    match body.get("id") {
        Some(Json::String(id)) if !id.is_empty() => Ok(Some(id.clone())),
        Some(Json::Number(n)) => Ok(Some(n.to_string())),
        _ => Err(bad_shape(provider, "missing message id in response body")),
    }
}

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

pub(crate) fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub(crate) fn snapshot_bytes<'a>(profile: &Profile, message: &'a Message) -> Option<&'a [u8]> {
    if message.attach_snapshot {
        let _ = profile;
        message.snapshot.as_deref()
    } else {
        None
    }
}

async fn send_telegram(
    profile: &Profile,
    message: &Message,
    rendered: &Rendered,
    opts: &SendOptions,
) -> Result<Option<String>, Failure> {
    let token = profile.get_str("token");
    let chat_id = profile.get_i64("chatid", 0);
    if token.is_empty() || chat_id == 0 {
        return Err(Failure::config("Telegram token/chatid not configured"));
    }
    let base = {
        let own = profile.get_str("server");
        if !own.is_empty() {
            own
        } else if !opts.telegram_api_base.is_empty() {
            opts.telegram_api_base.clone()
        } else {
            "https://api.telegram.org".to_string()
        }
    };
    let client = client_for(profile, opts)?;
    let thread_id = profile.get_i64("message_thread_id", 0);
    // Inline action keyboard (buttons_enabled profiles). Computed
    // from current state on every send/edit: edits must re-send
    // reply_markup or Telegram silently deletes the keyboard.
    let keyboard = telegram_buttons::inline_keyboard(
        profile.get_bool("buttons_enabled", false),
        &profile.get_string_list("action_buttons"),
        message.is_test,
        &message.camera,
        &message.review_id,
        &message.button_state,
        opts.actions_secret.as_deref(),
    );
    // GenAI update edits the original message in place (caption for
    // photo messages, text otherwise); a failed edit falls through
    // to a fresh send so the update is never lost.
    if let Some(edit_id) = message
        .edit_message_id
        .as_deref()
        .and_then(|id| id.parse::<i64>().ok())
    {
        let caption = truncate_chars(&rendered.body, 1024);
        let mut payload = json!({
            "chat_id": chat_id,
            "message_id": edit_id,
            "caption": caption,
            "parse_mode": "HTML",
        });
        if let Some(kb) = &keyboard {
            payload["reply_markup"] = kb.clone();
        }
        let resp = client
            .post(format!(
                "{}/bot{token}/editMessageCaption",
                base.trim_end_matches('/')
            ))
            .json(&payload)
            .send()
            .await
            .map_err(|e| http::classify_reqwest_error(&e))?;
        if let Ok((_, body)) = check_response(resp).await {
            if let Ok(id) = expect_telegram(&body) {
                return Ok(id.or(Some(edit_id.to_string())));
            }
        }
        let mut payload = json!({
            "chat_id": chat_id,
            "message_id": edit_id,
            "text": truncate_chars(
                &format!("<b>{}</b>\n{}", escape_html(&rendered.title), rendered.body),
                4096,
            ),
            "parse_mode": "HTML",
        });
        if let Some(kb) = &keyboard {
            payload["reply_markup"] = kb.clone();
        }
        let resp = client
            .post(format!(
                "{}/bot{token}/editMessageText",
                base.trim_end_matches('/')
            ))
            .json(&payload)
            .send()
            .await
            .map_err(|e| http::classify_reqwest_error(&e))?;
        if let Ok((_, body)) = check_response(resp).await {
            if let Ok(id) = expect_telegram(&body) {
                return Ok(id.or(Some(edit_id.to_string())));
            }
        }
    }
    if let Some(snapshot) = snapshot_bytes(profile, message) {
        let caption = truncate_chars(&rendered.body, 1024);
        let mut form = reqwest::multipart::Form::new()
            .text("chat_id", chat_id.to_string())
            .text("caption", caption)
            .text("parse_mode", "HTML")
            .part(
                "photo",
                reqwest::multipart::Part::bytes(snapshot.to_vec())
                    .file_name("snapshot.jpg")
                    .mime_str("image/jpeg")
                    .map_err(|e| Failure::config(e.to_string()))?,
            );
        if thread_id != 0 {
            form = form.text("message_thread_id", thread_id.to_string());
        }
        if message.silent {
            form = form.text("disable_notification", "true");
        }
        if let Some(kb) = &keyboard {
            form = form.text("reply_markup", kb.to_string());
        }
        let resp = client
            .post(format!(
                "{}/bot{token}/sendPhoto",
                base.trim_end_matches('/')
            ))
            .multipart(form)
            .send()
            .await
            .map_err(|e| http::classify_reqwest_error(&e))?;
        let (_, body) = check_response(resp).await?;
        return expect_telegram(&body);
    }
    let mut payload = json!({
        "chat_id": chat_id,
        "text": truncate_chars(
            &format!("<b>{}</b>\n{}", escape_html(&rendered.title), rendered.body),
            4096,
        ),
        "parse_mode": "HTML",
    });
    if thread_id != 0 {
        payload["message_thread_id"] = json!(thread_id);
    }
    if message.silent {
        payload["disable_notification"] = json!(true);
    }
    if let Some(kb) = &keyboard {
        payload["reply_markup"] = kb.clone();
    }
    let url = format!("{}/bot{token}/sendMessage", base.trim_end_matches('/'));
    let resp = client
        .post(&url)
        .json(&payload)
        .send()
        .await
        .map_err(|e| http::classify_reqwest_error(&e))?;
    match check_response(resp).await {
        Ok((_, body)) => expect_telegram(&body),
        Err(f) if f.http_status == Some(400) => {
            // HTML parse_mode rejected (unescaped <>& in GenAI /
            // custom template text): retry once as plain text
            // rather than losing the alert (R2 P2).
            let mut plain = json!({
                "chat_id": chat_id,
                "text": truncate_chars(
                    &format!("{}\n{}", rendered.title, rendered.body),
                    4096,
                ),
            });
            if let Some(kb) = &keyboard {
                plain["reply_markup"] = kb.clone();
            }
            let resp = client
                .post(&url)
                .json(&plain)
                .send()
                .await
                .map_err(|e| http::classify_reqwest_error(&e))?;
            let (_, body) = check_response(resp).await?;
            expect_telegram(&body)
        }
        Err(f) => Err(f),
    }
}

fn telegram_message_id(body: &Json) -> Option<String> {
    body.get("result")
        .and_then(|r| r.get("message_id"))
        .and_then(|v| v.as_i64())
        .map(|id| id.to_string())
}

async fn send_bark(
    profile: &Profile,
    message: &Message,
    rendered: &Rendered,
    opts: &SendOptions,
) -> Result<Option<String>, Failure> {
    let device_key = profile.get_str("device_key");
    if device_key.is_empty() {
        return Err(Failure::config("Bark device_key not configured"));
    }
    let server = {
        let s = profile.get_str("server");
        if s.is_empty() {
            "https://api.day.app".to_string()
        } else {
            s
        }
    };
    let mut payload = json!({
        "title": rendered.title,
        "body": rendered.body,
    });
    for field in ["sound", "icon", "url", "group", "level"] {
        let value = profile.get_str(field);
        if !value.is_empty() {
            payload[field] = json!(value);
        }
    }
    let badge = profile.get_i64("badge", 0);
    if badge != 0 {
        payload["badge"] = json!(badge);
    }
    // Bark carries an image URL only (APNs payload limit).
    if message.attach_snapshot {
        if let Some(url) = &message.snapshot_url {
            payload["image"] = json!(url);
        }
    }
    if profile.get_bool("update_in_place", true) && !message.review_id.is_empty() {
        payload["id"] = json!(sequence_id(&message.review_id));
    }
    let client = client_for(profile, opts)?;
    let resp = client
        .post(format!(
            "{}/{}",
            server.trim_end_matches('/'),
            encode_path_segment(&device_key)
        ))
        .json(&payload)
        .send()
        .await
        .map_err(|e| http::classify_reqwest_error(&e))?;
    let (_, body) = check_response(resp).await?;
    // Bark reports failure in the body code even on HTTP 200;
    // a missing code is not success either.
    expect_bark(&body)
}

fn sequence_id(review_id: &str) -> String {
    actions::review_sequence_id(review_id)
}

/// Render the ntfy/Gotify action-button set for one message, or
/// an empty vec when buttons are off/unrenderable (buttons must
/// never break the alert). Go parity: profile `actions_enabled`,
/// a configured callback base URL, a camera, not a test send;
/// ack/feedback kinds need a review id; feedback kinds drop
/// while the feedback loop is disabled.
fn action_button_tokens(
    profile: &Profile,
    message: &Message,
    opts: &SendOptions,
    via: &str,
) -> Vec<(actions::ActionKind, String)> {
    if !profile.get_bool("actions_enabled", false)
        || opts.callback_base_url.trim().is_empty()
        || message.camera.is_empty()
        || message.is_test
    {
        return Vec::new();
    }
    let Some(secret) = opts.actions_secret.as_deref().filter(|s| s.len() >= 32) else {
        return Vec::new();
    };
    let kinds = actions::action_buttons_for(
        &profile.get_string_list("action_buttons"),
        &actions::DEFAULT_ACTION_BUTTONS,
        3,
        message.button_state.feedback_enabled,
    );
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let mut out = Vec::new();
    for kind in kinds {
        if matches!(
            kind,
            actions::ActionKind::Ack
                | actions::ActionKind::Useful
                | actions::ActionKind::FalseAlarm
        ) && message.review_id.is_empty()
        {
            continue;
        }
        let action = actions::Action {
            kind,
            camera: message.camera.clone(),
            review_id: message.review_id.clone(),
            via: via.to_string(),
        };
        match actions::sign_action_token(secret, &action, now) {
            Ok(token) => out.push((kind, token)),
            Err(_) => return Vec::new(),
        }
    }
    out
}

fn callback_url(opts: &SendOptions) -> String {
    format!(
        "{}/api/v1/actions/callback",
        opts.callback_base_url.trim().trim_end_matches('/')
    )
}

pub(crate) fn header_value(value: &str) -> Result<reqwest::header::HeaderValue, Failure> {
    if value.contains(['\r', '\n']) {
        return Err(Failure::config(
            "header value contains a newline (rendered template produced multi-line header)",
        ));
    }
    // ntfy headers carry UTF-8 text; HeaderValue accepts obs-text
    // bytes, which is how Go sends them too.
    reqwest::header::HeaderValue::from_bytes(value.as_bytes())
        .map_err(|_| Failure::config("header value contains invalid bytes"))
}

fn single_line(value: &str) -> String {
    value
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

async fn send_ntfy(
    profile: &Profile,
    message: &Message,
    rendered: &Rendered,
    opts: &SendOptions,
    template_failed: &mut bool,
) -> Result<Option<String>, Failure> {
    let server = profile.get_str("server");
    let topic = profile.get_str("topic");
    if server.is_empty() || topic.is_empty() {
        return Err(Failure::config("ntfy server/topic not configured"));
    }
    let client = client_for(profile, opts)?;
    // Body travels as the request body. X-Message must NOT carry
    // it: built-in templates are multi-line and header values
    // reject '\n' (R2 P1-2, masked until P0-1 was fixed).
    let mut req = client
        .post(format!(
            "{}/{}",
            server.trim_end_matches('/'),
            encode_path_segment(&topic)
        ))
        .header("X-Title", header_value(&single_line(&rendered.title))?)
        .header(
            "X-Priority",
            header_value(&message.priority.unwrap_or(3).to_string())?,
        );
    if !message.review_id.is_empty() {
        req = req.header(
            "X-Sequence-ID",
            header_value(&sequence_id(&message.review_id))?,
        );
    }
    // Action buttons (Go nfty.go): up to 3 http actions the phone
    // executes against the console callback. A user-supplied
    // X-Actions header always wins and disables the built-ins;
    // without buttons the classic view action stays, with buttons
    // the link demotes to X-Click (tap the notification body).
    let user_headers = kv_pairs(profile, "headers");
    let user_has_actions = user_headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("X-Actions"));
    let buttons = if user_has_actions {
        Vec::new()
    } else {
        action_button_tokens(profile, message, opts, "ntfy")
    };
    if !buttons.is_empty() {
        let rendered = buttons
            .iter()
            .map(|(kind, token)| {
                format!(
                    "http, {}, {}, method=POST, headers.X-FN-Action-Token={}, clear={}",
                    kind.label(),
                    callback_url(opts),
                    token,
                    if *kind == actions::ActionKind::Ack {
                        "true"
                    } else {
                        "false"
                    }
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        req = req.header("X-Actions", header_value(&rendered)?);
        if !message.link_url.is_empty() {
            req = req.header("X-Click", header_value(&message.link_url)?);
        }
    } else if !user_has_actions && !message.link_url.is_empty() {
        req = req.header(
            "X-Actions",
            header_value(&format!(
                "view, Review Event, {}, clear=true",
                message.link_url
            ))?,
        );
    } else if !message.link_url.is_empty() {
        req = req.header("X-Click", header_value(&message.link_url)?);
    }
    for (name, value) in user_headers {
        let value = render_kv(&value, message, opts, template_failed);
        req = req.header(name.as_str(), header_value(&value)?);
    }
    let req = if let Some(snapshot) = snapshot_bytes(profile, message) {
        req.header("X-Filename", "snapshot.jpg")
            .header(reqwest::header::CONTENT_TYPE, "image/jpeg")
            .body(snapshot.to_vec())
    } else {
        req.header(reqwest::header::CONTENT_TYPE, "text/markdown")
            .body(rendered.body.clone())
    };
    let resp = req
        .send()
        .await
        .map_err(|e| http::classify_reqwest_error(&e))?;
    let (_, body) = check_response(resp).await?;
    expect_id("ntfy", &body)
}

async fn send_gotify(
    profile: &Profile,
    message: &Message,
    rendered: &Rendered,
    opts: &SendOptions,
) -> Result<Option<String>, Failure> {
    let server = profile.get_str("server");
    let token = profile.get_str("token");
    if server.is_empty() || token.is_empty() {
        return Err(Failure::config("Gotify server/token not configured"));
    }
    let priority = message
        .priority
        .unwrap_or_else(|| profile.get_i64("priority", 5));
    let mut body_text = rendered.body.clone();
    let mut extras = json!({
        "client::display": {"contentType": "text/markdown"},
    });
    let mut notification = json!({});
    if message.attach_snapshot {
        if let Some(url) = &message.snapshot_url {
            body_text = format!("{body_text}\n\n![snapshot]({url})");
            notification["bigImageUrl"] = json!(url);
        }
    }
    if !message.link_url.is_empty() {
        notification["click"] = json!({"url": message.link_url});
    }
    if notification.as_object().is_some_and(|o| !o.is_empty()) {
        extras["client::notification"] = notification;
    }
    // Action buttons (Gotify server >= 3.2 client::action; only
    // the web UI renders them, the Android app ignores the extra).
    // The browser executes the POST with no cookies, so the token
    // travels in the X-FN-Action-Token header.
    let buttons = action_button_tokens(profile, message, opts, "gotify");
    if !buttons.is_empty() {
        extras["client::action"] = json!({
            "buttons": buttons.iter().map(|(kind, token)| json!({
                "label": kind.label(),
                "http": {
                    "method": "POST",
                    "url": callback_url(opts),
                    "headers": {"X-FN-Action-Token": token},
                },
            })).collect::<Vec<_>>(),
        });
    }
    let client = client_for(profile, opts)?;
    let resp = client
        .post(format!("{}/message", server.trim_end_matches('/')))
        .header("X-Gotify-Key", token.as_str())
        .json(&json!({
            "title": rendered.title,
            "message": body_text,
            "priority": priority,
            "extras": extras,
        }))
        .send()
        .await
        .map_err(|e| http::classify_reqwest_error(&e))?;
    let (_, body) = check_response(resp).await?;
    expect_id("Gotify", &body)
}

/// Reflect an acknowledgement onto the Bark copy of a review
/// (Go `syncBarkAck`): update in place to an acknowledged passive
/// state, or delete with `ack_action=delete`. Best effort —
/// returns whether the sync request succeeded; callers only log.
pub async fn sync_bark_ack(profile: &Profile, review_id: &str, opts: &SendOptions) -> bool {
    if review_id.is_empty() || !profile.enabled || !profile.get_bool("update_in_place", true) {
        return false;
    }
    let device_key = profile.get_str("device_key");
    if device_key.is_empty() {
        return false;
    }
    let server = {
        let s = profile.get_str("server");
        if s.is_empty() {
            "https://api.day.app".to_string()
        } else {
            s
        }
    };
    let id = sequence_id(review_id);
    let payload = if profile.get_str("ack_action") == "delete" {
        json!({
            "title": "已确认",
            "body": "该提醒已在其他渠道确认",
            "id": id,
            "delete": 1,
            "level": "passive",
        })
    } else {
        let mut payload = json!({
            "title": "✓ 已确认",
            "body": "该提醒已在其他渠道确认",
            "id": id,
            "level": "passive",
        });
        let group = profile.get_str("group");
        if !group.is_empty() {
            payload["group"] = json!(group);
        }
        payload
    };
    let Ok(client) = client_for(profile, opts) else {
        return false;
    };
    let resp = client
        .post(format!(
            "{}/{}",
            server.trim_end_matches('/'),
            encode_path_segment(&device_key)
        ))
        .json(&payload)
        .send()
        .await;
    match resp {
        Ok(resp) => check_response(resp)
            .await
            .map(|(_, body)| expect_bark(&body).is_ok())
            .unwrap_or(false),
        Err(_) => false,
    }
}

/// Clear the ntfy copy of an acknowledged review via sequence id
/// (Go `syncNtfyAck`: PUT /<topic>/<sequence_id>/clear). Only
/// action-button profiles are cleared. Best effort.
pub async fn sync_ntfy_ack(profile: &Profile, review_id: &str, opts: &SendOptions) -> bool {
    if review_id.is_empty() || !profile.enabled || !profile.get_bool("actions_enabled", false) {
        return false;
    }
    let server = profile.get_str("server");
    let topic = profile.get_str("topic");
    if server.is_empty() || topic.is_empty() {
        return false;
    }
    let Ok(client) = client_for(profile, opts) else {
        return false;
    };
    let mut req = client.put(format!(
        "{}/{}/{}/clear",
        server.trim_end_matches('/'),
        encode_path_segment(&topic),
        sequence_id(review_id)
    ));
    // Forward auth-style headers only; X-Actions/X-Title belong to
    // publishing, not to the clear call.
    for (name, value) in kv_pairs(profile, "headers") {
        if name.eq_ignore_ascii_case("Authorization") {
            if let Ok(value) = header_value(&value) {
                req = req.header(name.as_str(), value);
            }
        }
    }
    match req.send().await {
        Ok(resp) => resp.status().is_success(),
        Err(_) => false,
    }
}

async fn send_discord(
    profile: &Profile,
    message: &Message,
    rendered: &Rendered,
    opts: &SendOptions,
) -> Result<Option<String>, Failure> {
    let webhook = profile.get_str("webhook");
    if webhook.is_empty() {
        return Err(Failure::config("Discord webhook not configured"));
    }
    let client = client_for(profile, opts)?;
    let url = if webhook.contains("wait=") {
        webhook.clone()
    } else if webhook.contains('?') {
        format!("{webhook}&wait=true")
    } else {
        format!("{webhook}?wait=true")
    };
    let disable_embed = profile.get_bool("disable_embed", false);
    let snapshot = snapshot_bytes(profile, message);
    let payload = if disable_embed {
        json!({"content": truncate_chars(&format!("**{}**\n{}", rendered.title, rendered.body), 2000)})
    } else {
        let mut embed = json!({
            "title": truncate_chars(&rendered.title, 256),
            "description": truncate_chars(&rendered.body, 4096),
            "color": 5793266,
        });
        if snapshot.is_some() {
            embed["image"] = json!({"url": "attachment://snapshot.jpg"});
        }
        json!({"embeds": [embed]})
    };
    let resp = if let Some(snapshot) = snapshot {
        let form = reqwest::multipart::Form::new()
            .text("payload_json", payload.to_string())
            .part(
                "files[0]",
                reqwest::multipart::Part::bytes(snapshot.to_vec())
                    .file_name("snapshot.jpg")
                    .mime_str("image/jpeg")
                    .map_err(|e| Failure::config(e.to_string()))?,
            );
        client
            .post(&url)
            .multipart(form)
            .send()
            .await
            .map_err(|e| http::classify_reqwest_error(&e))?
    } else {
        client
            .post(&url)
            .json(&payload)
            .send()
            .await
            .map_err(|e| http::classify_reqwest_error(&e))?
    };
    let (_, body) = check_response(resp).await?;
    expect_id("Discord", &body)
}

async fn send_webhook(
    profile: &Profile,
    message: &Message,
    rendered: &Rendered,
    opts: &SendOptions,
    template_failed: &mut bool,
) -> Result<Option<String>, Failure> {
    let server = profile.get_str("server");
    if server.is_empty() {
        return Err(Failure::config("Webhook server URL not configured"));
    }
    let method = {
        let m = profile.get_str("method");
        if m.is_empty() {
            "POST".into()
        } else {
            m.to_uppercase()
        }
    };
    let client = client_for(profile, opts)?;
    let http_method = match method.as_str() {
        "GET" => reqwest::Method::GET,
        "POST" => reqwest::Method::POST,
        "PUT" => reqwest::Method::PUT,
        "PATCH" => reqwest::Method::PATCH,
        "DELETE" => reqwest::Method::DELETE,
        other => {
            return Err(Failure::config(format!(
                "webhook method {other} is not supported (GET/POST/PUT/PATCH/DELETE)"
            )));
        }
    };
    let mut req = client.request(http_method, &server);
    for (name, value) in kv_pairs(profile, "headers") {
        let value = render_kv(&value, message, opts, template_failed);
        req = req.header(name.as_str(), header_value(&value)?);
    }
    let params: Vec<(String, String)> = kv_pairs(profile, "params")
        .into_iter()
        .map(|(k, v)| {
            let v = render_kv(&v, message, opts, template_failed);
            (k, v)
        })
        .collect();
    if !params.is_empty() {
        req = req.query(&params);
    }
    if method != "GET" {
        // Custom template (string or JSON structure) was already
        // rendered into `rendered.body`; without one, send the
        // default JSON body (AUDIT-GO §3.0 webhook shape).
        let has_custom = matches!(
            profile.fields.get("template"),
            Some(Json::String(s)) if !s.is_empty()
        ) || matches!(profile.fields.get("template"), Some(v) if !v.is_null() && !v.is_string());
        if has_custom {
            let parsed: Json = match serde_json::from_str(&rendered.body) {
                Ok(v) => v,
                Err(_) => {
                    // Rendered template is not valid JSON: flag it
                    // in the ledger instead of silently downgrading.
                    *template_failed = true;
                    json!(rendered.body)
                }
            };
            req = req.json(&parsed);
        } else if message.template_context.is_some() {
            let mut payload = json!({
                "title": rendered.title,
                "message": rendered.body,
                "id": message.event_id,
                "review_id": message.review_id,
                "camera": message.camera,
                "label": message.labels.first().cloned().unwrap_or_default(),
                "labels": message.labels,
                "links": {
                    "snapshot": message.snapshot_url,
                    "review": message.link_url,
                },
            });
            for (k, v) in &message.webhook_extra {
                payload[k] = v.clone();
            }
            req = req.json(&payload);
        } else {
            req = req.json(&json!({
                "title": rendered.title,
                "message": rendered.body,
                "test": message.is_test,
            }));
        }
    }
    let resp = req
        .send()
        .await
        .map_err(|e| http::classify_reqwest_error(&e))?;
    check_response(resp).await?;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_is_twelve_of_twelve() {
        // M3 channel mock-count gate, catalogue half: 12 providers,
        // all sendable (the send half lives in tests/mock_channels.rs).
        let cat = catalogue();
        assert_eq!(cat.len(), 12);
        assert_eq!(cat.iter().filter(|c| c.supported).count(), 12);
        assert_eq!(cat.iter().filter(|c| c.m1_supported).count(), 7);
    }

    #[tokio::test]
    async fn unknown_provider_never_fakes_send() {
        let profile = Profile {
            provider: "carrier_pigeon".into(),
            index: 0,
            enabled: true,
            fields: Map::new(),
        };
        let out = send_test(&profile, "zh", &SendOptions::default()).await;
        assert_eq!(out.status, DeliveryStatus::Failed);
        assert_eq!(out.failure.unwrap().code, "config");
    }

    #[tokio::test]
    async fn unconfigured_matrix_fails_explicitly() {
        // The five M3 channels attempt a real send; missing config
        // is an explicit failure, not "unsupported".
        let profile = Profile {
            provider: "matrix".into(),
            index: 0,
            enabled: true,
            fields: Map::new(),
        };
        let out = send_test(&profile, "zh", &SendOptions::default()).await;
        assert_eq!(out.status, DeliveryStatus::Failed);
        assert!(out.failure.unwrap().message.contains("Matrix"));
    }

    #[test]
    fn response_shape_validation_rejects_fake_success() {
        assert!(expect_telegram(&json!({"ok": true, "result": {"message_id": 1}})).is_ok());
        assert!(expect_telegram(&json!({"ok": false, "error_code": 401})).is_err());
        assert!(expect_telegram(&Json::Null).is_err());
        assert!(expect_bark(&json!({"code": 200})).is_ok());
        assert!(expect_bark(&json!({"message": "success"})).is_err());
        assert!(expect_bark(&Json::Null).is_err());
        assert!(expect_id("ntfy", &json!({"id": "x"})).is_ok());
        assert!(expect_id("Gotify", &json!({})).is_err());
        assert!(expect_id("Discord", &Json::Null).is_err());
        assert!(header_value("line1\nline2").is_err());
        assert_eq!(single_line("a\n b \n\nc"), "a b c");
        assert_eq!(encode_path_segment("a/b c"), "a%2Fb%20c");
        assert_eq!(escape_html("<a>&"), "&lt;a&gt;&amp;");
    }

    #[test]
    fn profile_filters_quiet_cross_night() {
        let filters = ProfileFilters {
            quiet_start: "23:00".into(),
            quiet_end: "07:00".into(),
            ..Default::default()
        };
        assert!(filters.exclusion("front", &[], 23 * 60 + 30).is_some());
        assert!(filters.exclusion("front", &[], 12 * 60).is_none());
        let detail = filters.exclusion("front", &[], 60).unwrap();
        assert!(detail.contains("quiet"));
    }
}
