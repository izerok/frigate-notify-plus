//! Unified notification action model (Go `notifier/actions.go`,
//! SPEC §3.1): one action set behind every channel's buttons —
//! ack / snooze / silence / silence_morning / silence_all / restore /
//! useful / false_alarm. Telegram renders it as an inline keyboard
//! ([`crate::telegram_buttons`]); ntfy/Gotify render it as HTTP action
//! buttons carrying a signed token minted here.
//!
//! Signing secret semantics (SPEC §6.2/§6.4): the secret lives in the
//! `actions_secret` file (0600, hex, next to the config / in the data
//! directory), is deliberately **not** part of backups or the
//! encrypted export, and is never exported. Restoring a backup on
//! another machine therefore invalidates previously issued buttons —
//! by design. This crate only takes the secret bytes as a parameter;
//! loading/creating/persisting the file is the runtime's job (see
//! [`parse_actions_secret_file`] / [`format_actions_secret_file`] for
//! the Go-compatible on-disk format, so an existing Go
//! `actions_secret` keeps old buttons valid across the upgrade).
//!
//! Token wire format is byte-compatible with Go:
//! `base64url(json{"k","c","r","exp","n","v"}).base64url(HMAC-SHA256)`
//! with a 72h TTL and a per-button nonce. Replay handling (nonce
//! seen-set) belongs to the caller; [`apply_signed_action`] drives it
//! through a [`NonceStore`].

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::fmt;

type HmacSha256 = Hmac<Sha256>;

/// How long an issued action button stays tappable (Go
/// `actionTokenTTL`).
pub const ACTION_TOKEN_TTL_SECS: i64 = 72 * 3600;

/// One button action kind. String values are the config values
/// (`action_buttons[]` entries) and must never be renamed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    Ack,
    Snooze,
    Silence,
    SilenceMorning,
    SilenceAll,
    Restore,
    Useful,
    FalseAlarm,
}

impl ActionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ack => "ack",
            Self::Snooze => "snooze",
            Self::Silence => "silence",
            Self::SilenceMorning => "silence_morning",
            Self::SilenceAll => "silence_all",
            Self::Restore => "restore",
            Self::Useful => "useful",
            Self::FalseAlarm => "false_alarm",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "ack" => Self::Ack,
            "snooze" => Self::Snooze,
            "silence" => Self::Silence,
            "silence_morning" => Self::SilenceMorning,
            "silence_all" => Self::SilenceAll,
            "restore" => Self::Restore,
            "useful" => Self::Useful,
            "false_alarm" => Self::FalseAlarm,
            _ => return None,
        })
    }

    /// Button text (Go `actionLabel`; notification button text is
    /// Chinese today, the console settings around it are bilingual).
    pub fn label(self) -> &'static str {
        match self {
            Self::Ack => "✓ 确认",
            Self::Snooze => "稍后 30 分钟",
            Self::Silence => "静默 1 小时",
            Self::SilenceMorning => "静默到明早",
            Self::SilenceAll => "全部静默 1 小时",
            Self::Restore => "恢复通知",
            Self::Useful => "有用",
            Self::FalseAlarm => "误报",
        }
    }

    pub fn is_feedback(self) -> bool {
        matches!(self, Self::Useful | Self::FalseAlarm)
    }
}

/// Default ntfy/Gotify button set (ntfy hard-caps at 3).
pub const DEFAULT_ACTION_BUTTONS: [ActionKind; 3] = [
    ActionKind::Ack,
    ActionKind::Silence,
    ActionKind::SilenceMorning,
];

/// Default Telegram keyboard set (classic pre-WS-B set).
pub const DEFAULT_TELEGRAM_BUTTONS: [ActionKind; 3] = [
    ActionKind::Silence,
    ActionKind::SilenceMorning,
    ActionKind::SilenceAll,
];

/// Resolve a profile's configured button set: empty means the
/// provider default; unknown/duplicate entries drop; capped at
/// `max`. Feedback kinds drop while the feedback loop is disabled so
/// a profile that selected them stops rendering dead buttons.
pub fn action_buttons_for(
    configured: &[String],
    defaults: &[ActionKind],
    max: usize,
    feedback_enabled: bool,
) -> Vec<ActionKind> {
    let mut out: Vec<ActionKind> = Vec::new();
    if configured.is_empty() {
        out.extend_from_slice(defaults);
    } else {
        for name in configured {
            if let Some(kind) = ActionKind::parse(name) {
                if !out.contains(&kind) {
                    out.push(kind);
                }
            }
            if out.len() >= max {
                break;
            }
        }
    }
    out.truncate(max);
    if !feedback_enabled {
        out.retain(|k| !k.is_feedback());
    }
    out
}

/// One button tap, however it arrived.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Action {
    pub kind: ActionKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub camera: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub review_id: String,
    /// Rendering channel for signed tokens ("ntfy", "gotify",
    /// "telegram"); empty for direct calls, where the caller passes
    /// `via` separately.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub via: String,
}

impl Action {
    pub fn new(kind: ActionKind) -> Self {
        Self {
            kind,
            camera: String::new(),
            review_id: String::new(),
            via: String::new(),
        }
    }
}

/// State after an action was applied (or found already applied).
/// Mirrors Go `ActionResult`; `muted_until_label` is the local
/// `HH:MM` rendering the runtime formats for button labels (this
/// crate does not own timezone policy).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionOutcome {
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub camera: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub review_id: String,
    #[serde(default)]
    pub acked: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub feedback: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub muted_until_unix: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub muted_until_label: Option<String>,
    #[serde(default)]
    pub already: bool,
    pub state: String,
}

/// The runtime side of the action model. The runtime implements this
/// over its mute layer / ack store / feedback store / ledger (Go
/// `ApplyAction`); channels only mint buttons and verify taps.
///
/// Contract (Go semantics):
/// - ack is per review, idempotent (`already=true` on repeats), and
///   wins races against held/escalated sends;
/// - snooze = camera 30m, silence = camera 1h, silence_morning =
///   camera until next 07:00 local, silence_all = global 1h,
///   restore clears the timed mute (camera or global when
///   `camera` is empty) — all on the timed-mute layer, never the
///   HomeKit/MQTT control switches;
/// - useful/false_alarm record feedback only, never ack or mute;
/// - every applied action lands in the ledger (kind=action) with
///   `via` naming the channel.
pub trait ActionApplier {
    fn apply(&self, action: &Action, via: &str) -> Result<ActionOutcome, String>;

    /// Describe the current state an action refers to without
    /// changing anything (replay responses). Default: a bare `ok`
    /// outcome; runtimes should override with real ack/mute state.
    fn current_state(&self, action: &Action) -> ActionOutcome {
        ActionOutcome {
            kind: action.kind.as_str().to_string(),
            camera: action.camera.clone(),
            review_id: action.review_id.clone(),
            state: "ok".to_string(),
            ..Default::default()
        }
    }
}

/// Replay guard for signed tokens: `check_and_record` returns true
/// when the nonce was already seen (a replay — report current state,
/// change nothing; a second silence tap must not extend the mute).
pub trait NonceStore {
    fn check_and_record(&mut self, nonce: &str, expires_unix: i64) -> bool;
}

impl NonceStore for std::collections::HashMap<String, i64> {
    fn check_and_record(&mut self, nonce: &str, expires_unix: i64) -> bool {
        if self.contains_key(nonce) {
            true
        } else {
            self.insert(nonce.to_string(), expires_unix);
            false
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionError {
    MalformedToken,
    BadSignature,
    Expired,
    UnknownKind(String),
    /// Secret material unusable (too short / unreadable). Never
    /// carries secret bytes.
    BadSecret,
    RandomUnavailable,
    /// The runtime applier rejected/failed the action.
    ApplyFailed(String),
}

impl fmt::Display for ActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MalformedToken => write!(f, "malformed action token"),
            Self::BadSignature => write!(f, "invalid action token signature"),
            Self::Expired => write!(f, "action token expired"),
            Self::UnknownKind(k) => write!(f, "unknown action kind {k:?}"),
            Self::BadSecret => write!(f, "actions secret is missing or too short"),
            Self::RandomUnavailable => write!(f, "could not read random nonce bytes"),
            Self::ApplyFailed(e) => write!(f, "action failed: {e}"),
        }
    }
}

impl std::error::Error for ActionError {}

fn hmac_sha256(secret: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

/// Constant-time equality for MAC comparison.
pub(crate) fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[derive(Serialize, Deserialize)]
struct TokenPayload {
    k: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    c: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    r: String,
    exp: i64,
    n: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    v: String,
}

fn random_nonce_hex() -> Result<String, ActionError> {
    use std::io::Read;
    let mut buf = [0u8; 12];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .map_err(|_| ActionError::RandomUnavailable)?;
    Ok(hex_encode(&buf))
}

/// Mint one short-lived button token (Go `SignActionToken`). The
/// token is the whole credential for the callback endpoint — no
/// console password, no cookie — so it expires and each button
/// carries its own nonce.
pub fn sign_action_token(
    secret: &[u8],
    action: &Action,
    now_unix: i64,
) -> Result<String, ActionError> {
    sign_action_token_with_nonce(
        secret,
        action,
        now_unix,
        ACTION_TOKEN_TTL_SECS,
        &random_nonce_hex()?,
    )
}

/// Deterministic variant for tests / golden vectors.
pub fn sign_action_token_with_nonce(
    secret: &[u8],
    action: &Action,
    now_unix: i64,
    ttl_secs: i64,
    nonce_hex: &str,
) -> Result<String, ActionError> {
    if secret.len() < 32 {
        return Err(ActionError::BadSecret);
    }
    let payload = TokenPayload {
        k: action.kind.as_str().to_string(),
        c: action.camera.clone(),
        r: action.review_id.clone(),
        exp: now_unix + ttl_secs,
        n: nonce_hex.to_string(),
        v: action.via.clone(),
    };
    let payload_json = serde_json::to_vec(&payload).map_err(|_| ActionError::MalformedToken)?;
    let sig = hmac_sha256(secret, &payload_json);
    Ok(format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(&payload_json),
        URL_SAFE_NO_PAD.encode(&sig)
    ))
}

/// Verify signature and expiry; returns the action plus its nonce.
/// Does not consume the nonce — [`apply_signed_action`] does.
pub fn verify_action_token(
    secret: &[u8],
    token: &str,
    now_unix: i64,
) -> Result<(Action, String), ActionError> {
    if secret.len() < 32 {
        return Err(ActionError::BadSecret);
    }
    let (payload_b64, sig_b64) = token.split_once('.').ok_or(ActionError::MalformedToken)?;
    if sig_b64.contains('.') {
        return Err(ActionError::MalformedToken);
    }
    let payload = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|_| ActionError::MalformedToken)?;
    let sig = URL_SAFE_NO_PAD
        .decode(sig_b64)
        .map_err(|_| ActionError::MalformedToken)?;
    if !ct_eq(&sig, &hmac_sha256(secret, &payload)) {
        return Err(ActionError::BadSignature);
    }
    let p: TokenPayload =
        serde_json::from_slice(&payload).map_err(|_| ActionError::MalformedToken)?;
    let kind = ActionKind::parse(&p.k).ok_or_else(|| ActionError::UnknownKind(p.k.clone()))?;
    if now_unix > p.exp {
        return Err(ActionError::Expired);
    }
    Ok((
        Action {
            kind,
            camera: p.c,
            review_id: p.r,
            via: p.v,
        },
        p.n,
    ))
}

/// Verify a callback token and apply it once (Go
/// `ApplySignedAction`). Replaying the same token returns the
/// current state with `already=true` and changes nothing.
pub fn apply_signed_action(
    secret: &[u8],
    token: &str,
    via: &str,
    now_unix: i64,
    nonces: &mut dyn NonceStore,
    applier: &dyn ActionApplier,
) -> Result<ActionOutcome, ActionError> {
    let (action, nonce) = verify_action_token(secret, token, now_unix)?;
    if nonces.check_and_record(&nonce, now_unix + ACTION_TOKEN_TTL_SECS) {
        let mut res = applier.current_state(&action);
        res.already = true;
        return Ok(res);
    }
    let via = if action.via.is_empty() {
        via
    } else {
        &action.via
    };
    applier
        .apply(&action, via)
        .map_err(ActionError::ApplyFailed)
}

/// Stable per-review identifier ntfy (`X-Sequence-ID`) and Bark
/// (`id`) use to update/clear the same notification in place.
/// Byte-compatible with Go `reviewSequenceID`: a hash, because the
/// id travels to third-party push services and must not carry the
/// camera or event id in clear.
pub fn review_sequence_id(review_id: &str) -> String {
    use sha2::Digest;
    let digest = Sha256::digest(format!("frigate-notify-plus:{review_id}").as_bytes());
    format!("fn-{}", hex_encode(&digest[..8]))
}

/// Parse the Go `actions_secret` file format: hex-encoded secret
/// (>= 32 bytes) with optional surrounding whitespace/newline.
/// Returns `None` for unreadable content — the runtime then issues a
/// new secret and old buttons stop working (Go behaviour; log it,
/// never silently reuse a weak secret).
pub fn parse_actions_secret_file(contents: &str) -> Option<Vec<u8>> {
    let secret = hex_decode(contents.trim())?;
    if secret.len() >= 32 {
        Some(secret)
    } else {
        None
    }
}

/// Render the Go `actions_secret` file format (hex + newline). The
/// runtime writes it 0600 and never puts it in a backup/export.
pub fn format_actions_secret_file(secret: &[u8]) -> String {
    format!("{}\n", hex_encode(secret))
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret() -> Vec<u8> {
        (0u8..32).collect()
    }

    #[test]
    fn token_round_trip_and_tamper() {
        let action = Action {
            kind: ActionKind::Silence,
            camera: "front_door".into(),
            review_id: String::new(),
            via: "ntfy".into(),
        };
        let token =
            sign_action_token_with_nonce(&secret(), &action, 1_700_000_000, 3600, "abcd").unwrap();
        let (got, nonce) = verify_action_token(&secret(), &token, 1_700_000_100).unwrap();
        assert_eq!(got, action);
        assert_eq!(nonce, "abcd");
        // Expired.
        assert_eq!(
            verify_action_token(&secret(), &token, 1_700_000_000 + 3601),
            Err(ActionError::Expired)
        );
        // Tampered payload.
        let mut chars: Vec<char> = token.chars().collect();
        chars[3] = if chars[3] == 'A' { 'B' } else { 'A' };
        let tampered: String = chars.into_iter().collect();
        assert!(matches!(
            verify_action_token(&secret(), &tampered, 1_700_000_100),
            Err(ActionError::BadSignature) | Err(ActionError::MalformedToken)
        ));
        // Wrong secret.
        let other: Vec<u8> = (32u8..64).collect();
        assert_eq!(
            verify_action_token(&other, &token, 1_700_000_100),
            Err(ActionError::BadSignature)
        );
        // Short secret refused both ways.
        assert_eq!(
            sign_action_token_with_nonce(&[1u8; 8], &action, 0, 60, "x"),
            Err(ActionError::BadSecret)
        );
    }

    #[test]
    fn secret_file_format_round_trip() {
        let s = secret();
        let text = format_actions_secret_file(&s);
        assert_eq!(parse_actions_secret_file(&text), Some(s));
        assert_eq!(parse_actions_secret_file("not-hex"), None);
        assert_eq!(parse_actions_secret_file("abcd"), None); // too short
    }

    #[test]
    fn button_set_resolution() {
        let configured: Vec<String> = ["ack", "useful", "ack", "bogus", "silence", "restore"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            action_buttons_for(&configured, &DEFAULT_TELEGRAM_BUTTONS, 4, true),
            vec![
                ActionKind::Ack,
                ActionKind::Useful,
                ActionKind::Silence,
                ActionKind::Restore
            ]
        );
        // Feedback disabled drops feedback kinds.
        assert_eq!(
            action_buttons_for(&configured, &DEFAULT_TELEGRAM_BUTTONS, 4, false),
            vec![ActionKind::Ack, ActionKind::Silence, ActionKind::Restore]
        );
        assert_eq!(
            action_buttons_for(&[], &DEFAULT_TELEGRAM_BUTTONS, 4, true),
            DEFAULT_TELEGRAM_BUTTONS.to_vec()
        );
    }
}
