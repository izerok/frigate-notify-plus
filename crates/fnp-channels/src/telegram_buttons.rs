//! Telegram inline keyboard (Go `notifier/telegram_buttons.go`).
//!
//! Every notification from a buttons-enabled profile carries an
//! inline keyboard (default: [静默 1 小时] [静默到明早] /
//! [全部静默 1 小时]). The keyboard is always computed from the
//! *current* mute/ack/feedback state at send/edit time, never
//! remembered per message, so GenAI caption edits (which must
//! re-send `reply_markup` or Telegram silently deletes the keyboard)
//! render the correct state even if the user tapped mute in between.
//! The runtime supplies that state in
//! [`crate::Message::button_state`]; this module only renders and
//! parses.
//!
//! ## callback_data wire format
//!
//! Telegram hard-caps callback_data at 64 bytes. Two forms:
//!
//! - `fn1:<payload>` — the Go form, unsigned
//!   (`fn1:m:c:1h:<camera>`, `fn1:a:<review_id>`, `fn1:t:0`, …).
//!   Still parsed so buttons on messages sent by the Go build (or by
//!   this build before a secret was wired) keep working; flagged
//!   `legacy_unsigned` so the runtime can log/ledger it.
//! - `fn2:<payload>:<sig>` — signed form minted when the runtime
//!   supplies the actions secret: `sig` is base64url of the first
//!   12 bytes of `HMAC-SHA256(secret, "fn2:" + payload)` (16 chars).
//!   Payload grammar is identical to `fn1`'s. No expiry (Go fn1
//!   buttons work indefinitely and state is recomputed at tap time);
//!   rotating/replacing `actions_secret` invalidates fn2 buttons,
//!   which is exactly the not-in-backup semantics of SPEC §6.4.
//!
//! A camera name too long to fit degrades to no keyboard at all for
//! the classic set (buttons must never break the notification: an
//! over-long callback_data fails the whole send with
//! BUTTON_DATA_INVALID). Signing never silently falls back to
//! unsigned — if the signed form does not fit, the button drops.

use crate::actions::{
    Action, ActionApplier, ActionKind, DEFAULT_TELEGRAM_BUTTONS, action_buttons_for, ct_eq,
};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, Mac};
use serde_json::{Value as Json, json};
use sha2::Sha256;
use std::fmt;

pub const TELEGRAM_CALLBACK_MAX_BYTES: usize = 64;

/// Current mute/ack/feedback state for keyboard rendering, supplied
/// by the runtime at send/edit time. `*_muted_until` are local
/// `HH:MM` labels (runtime owns timezone formatting).
#[derive(Debug, Clone)]
pub struct TelegramButtonState {
    pub global_muted_until: Option<String>,
    pub camera_muted_until: Option<String>,
    pub acked: bool,
    /// Current feedback verdict for the review, if any.
    pub feedback: Option<ActionKind>,
    /// `alerts.feedback.enabled` (default true in Go).
    pub feedback_enabled: bool,
}

impl Default for TelegramButtonState {
    fn default() -> Self {
        Self {
            global_muted_until: None,
            camera_muted_until: None,
            acked: false,
            feedback: None,
            feedback_enabled: true,
        }
    }
}

fn sign_payload(secret: &[u8], payload: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(b"fn2:");
    mac.update(payload.as_bytes());
    let tag = mac.finalize().into_bytes();
    format!("fn2:{payload}:{}", URL_SAFE_NO_PAD.encode(&tag[..12]))
}

/// Encode one callback payload (`m:c:1h:front_door`) into
/// callback_data, signed when a secret is available. `None` when it
/// cannot fit Telegram's 64-byte cap.
pub fn encode_callback(payload: &str, secret: Option<&[u8]>) -> Option<String> {
    let data = match secret {
        Some(secret) if secret.len() >= 32 => sign_payload(secret, payload),
        _ => format!("fn1:{payload}"),
    };
    if data.len() > TELEGRAM_CALLBACK_MAX_BYTES {
        None
    } else {
        Some(data)
    }
}

fn button(text: &str, payload: &str, secret: Option<&[u8]>) -> Option<Json> {
    encode_callback(payload, secret).map(|data| json!({"text": text, "callback_data": data}))
}

fn markup(rows: Vec<Vec<Json>>) -> Option<Json> {
    if rows.iter().all(|r| r.is_empty()) {
        None
    } else {
        Some(json!({"inline_keyboard": rows}))
    }
}

/// Payload + label for one action kind, or `None` when the kind
/// cannot render for this event (ack/feedback without a review id).
fn action_button(
    kind: ActionKind,
    camera: &str,
    review_id: &str,
    state: &TelegramButtonState,
) -> Option<(String, String)> {
    let label = kind.label().to_string();
    Some(match kind {
        ActionKind::Ack => {
            if review_id.is_empty() {
                return None;
            }
            let text = if state.acked {
                "✓ 已确认".to_string()
            } else {
                label
            };
            (text, format!("a:{review_id}"))
        }
        ActionKind::Snooze => (label, format!("m:c:30m:{camera}")),
        ActionKind::Silence => (label, format!("m:c:1h:{camera}")),
        ActionKind::SilenceMorning => (label, format!("m:c:am:{camera}")),
        ActionKind::SilenceAll => (label, "m:g:1h".to_string()),
        ActionKind::Restore => (label, format!("r:c:{camera}")),
        ActionKind::Useful | ActionKind::FalseAlarm => {
            if review_id.is_empty() {
                return None;
            }
            let code = if kind == ActionKind::Useful { "u" } else { "f" };
            let text = if state.feedback == Some(kind) {
                format!("✓ {label}")
            } else {
                label
            };
            (text, format!("{code}:{review_id}"))
        }
    })
}

/// Build the inline keyboard for one notification, or `None` when
/// buttons are off for the profile, the event has no camera
/// (scheduled summaries), or the camera name cannot fit the
/// callback_data budget. Test notifications carry the single
/// path-check button (Go behaviour).
#[allow(clippy::too_many_arguments)]
pub fn inline_keyboard(
    buttons_enabled: bool,
    action_buttons: &[String],
    is_test: bool,
    camera: &str,
    review_id: &str,
    state: &TelegramButtonState,
    secret: Option<&[u8]>,
) -> Option<Json> {
    if !buttons_enabled {
        return None;
    }
    if is_test {
        return markup(vec![vec![button(
            "测试按钮 · 点此验证通路",
            "t:0",
            secret,
        )?]]);
    }
    if camera.is_empty() {
        return None;
    }
    if let Some(until) = &state.global_muted_until {
        return markup(vec![vec![button(
            &format!("🔇 全部已静默至 {until} · 点此恢复"),
            "r:g",
            secret,
        )?]]);
    }
    if let Some(until) = &state.camera_muted_until {
        return markup(vec![vec![button(
            &format!("🔇 已静默至 {until} · 点此恢复"),
            &format!("r:c:{camera}"),
            secret,
        )?]]);
    }
    let kinds = action_buttons_for(
        action_buttons,
        &DEFAULT_TELEGRAM_BUTTONS,
        4,
        state.feedback_enabled,
    );
    let custom = !action_buttons.is_empty();
    let mut buttons = Vec::new();
    for kind in kinds {
        let Some((text, payload)) = action_button(kind, camera, review_id, state) else {
            continue;
        };
        match button(&text, &payload, secret) {
            Some(btn) => buttons.push(btn),
            None => {
                if !custom {
                    // Classic set: over-long camera name degrades to
                    // no keyboard at all, as in Go.
                    return None;
                }
                continue;
            }
        }
    }
    if buttons.is_empty() {
        return None;
    }
    let rows: Vec<Vec<Json>> = buttons.chunks(2).map(|c| c.to_vec()).collect();
    markup(rows)
}

/// One parsed, validated button tap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramCallback {
    /// The action to apply; `None` for the test path-check button.
    pub action: Option<Action>,
    /// Test button only: the state it toggles to.
    pub test_to: Option<bool>,
    /// True when the callback carried a valid fn2 signature.
    pub signed: bool,
    /// True for unsigned fn1 callbacks (Go-era messages, or no
    /// secret wired yet). The runtime decides whether to accept
    /// these — parsing never rejects them silently.
    pub legacy_unsigned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallbackError {
    Unknown,
    Malformed(&'static str),
    BadSignature,
    /// fn2 callback but no secret configured to verify it: fail
    /// closed rather than applying an unverifiable tap.
    SecretUnavailable,
}

impl fmt::Display for CallbackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown => write!(f, "unknown callback"),
            Self::Malformed(why) => write!(f, "bad callback: {why}"),
            Self::BadSignature => write!(f, "invalid callback signature"),
            Self::SecretUnavailable => {
                write!(f, "signed callback but no actions secret configured")
            }
        }
    }
}

impl std::error::Error for CallbackError {}

fn parse_payload(payload: &str) -> Result<(Option<Action>, Option<bool>), CallbackError> {
    let parts: Vec<&str> = payload.split(':').collect();
    if parts.len() < 2 {
        return Err(CallbackError::Unknown);
    }
    let action = |kind: ActionKind, camera: &str, review_id: &str| {
        Some(Action {
            kind,
            camera: camera.to_string(),
            review_id: review_id.to_string(),
            via: "telegram".to_string(),
        })
    };
    match parts[0] {
        "u" | "f" | "a" => {
            // Review ids may contain ':'; everything after the code
            // segment is the id (Go join semantics).
            let review_id = parts[1..].join(":");
            if review_id.is_empty() {
                return Err(CallbackError::Malformed("empty review id"));
            }
            let kind = match parts[0] {
                "u" => ActionKind::Useful,
                "f" => ActionKind::FalseAlarm,
                _ => ActionKind::Ack,
            };
            Ok((action(kind, "", &review_id), None))
        }
        "t" => {
            if parts.len() != 2 || (parts[1] != "0" && parts[1] != "1") {
                return Err(CallbackError::Malformed("bad test callback"));
            }
            Ok((None, Some(parts[1] == "1")))
        }
        "m" => {
            if parts.len() == 3 && parts[1] == "g" && parts[2] == "1h" {
                return Ok((action(ActionKind::SilenceAll, "", ""), None));
            }
            if parts.len() >= 4 && parts[1] == "c" && matches!(parts[2], "30m" | "1h" | "am") {
                // Camera names may contain ':'.
                let camera = parts[3..].join(":");
                if camera.is_empty() {
                    return Err(CallbackError::Malformed("empty camera"));
                }
                let kind = match parts[2] {
                    "30m" => ActionKind::Snooze,
                    "am" => ActionKind::SilenceMorning,
                    _ => ActionKind::Silence,
                };
                return Ok((action(kind, &camera, ""), None));
            }
            Err(CallbackError::Malformed("bad mute callback"))
        }
        "r" => {
            if parts.len() == 2 && parts[1] == "g" {
                return Ok((action(ActionKind::Restore, "", ""), None));
            }
            if parts.len() >= 3 && parts[1] == "c" {
                let camera = parts[2..].join(":");
                if camera.is_empty() {
                    return Err(CallbackError::Malformed("empty camera"));
                }
                return Ok((action(ActionKind::Restore, &camera, ""), None));
            }
            Err(CallbackError::Malformed("bad restore callback"))
        }
        _ => Err(CallbackError::Unknown),
    }
}

/// Parse and validate one callback_data value. fn2 signatures are
/// verified against `secret`; fn1 is accepted and flagged legacy.
pub fn parse_callback(
    data: &str,
    secret: Option<&[u8]>,
) -> Result<TelegramCallback, CallbackError> {
    if let Some(payload) = data.strip_prefix("fn1:") {
        let (action, test_to) = parse_payload(payload)?;
        return Ok(TelegramCallback {
            action,
            test_to,
            signed: false,
            legacy_unsigned: true,
        });
    }
    if let Some(rest) = data.strip_prefix("fn2:") {
        let secret = secret
            .filter(|s| s.len() >= 32)
            .ok_or(CallbackError::SecretUnavailable)?;
        // Signature is the final ':' segment (16 base64url chars, no
        // ':' inside); the payload itself may contain ':'.
        let (payload, sig) = rest
            .rsplit_once(':')
            .ok_or(CallbackError::Malformed("missing signature"))?;
        let expected = sign_payload(secret, payload);
        let expected_sig = expected.rsplit(':').next().unwrap_or_default();
        if !ct_eq(sig.as_bytes(), expected_sig.as_bytes()) {
            return Err(CallbackError::BadSignature);
        }
        let (action, test_to) = parse_payload(payload)?;
        return Ok(TelegramCallback {
            action,
            test_to,
            signed: true,
            legacy_unsigned: false,
        });
    }
    Err(CallbackError::Unknown)
}

/// Result of handling one tap: toast text for
/// `answerCallbackQuery`, plus the keyboard the tapped message
/// should show afterwards (`None` = leave the keyboard as-is).
#[derive(Debug, Clone)]
pub struct CallbackOutcome {
    pub toast: String,
    pub reply_markup: Option<Json>,
    pub callback: TelegramCallback,
}

/// Context the runtime supplies for the post-tap keyboard swap.
#[derive(Debug, Clone, Default)]
pub struct CallbackContext {
    /// The profile's configured `action_buttons` (empty = classic
    /// set), used to re-render after a camera restore.
    pub action_buttons: Vec<String>,
    /// Mute/ack/feedback state *after* the action applied, when the
    /// runtime can supply it; improves label fidelity on re-render.
    pub state_after: Option<TelegramButtonState>,
}

/// Execute one validated tap through the runtime's
/// [`ActionApplier`] and compute the toast + keyboard swap (Go
/// `applyTelegramCallback`). The runtime owns getUpdates polling,
/// chat-id authorization, `answerCallbackQuery` and
/// `editMessageReplyMarkup` calls; this is the pure decision core.
pub fn handle_callback(
    data: &str,
    secret: Option<&[u8]>,
    ctx: &CallbackContext,
    applier: &dyn ActionApplier,
) -> Result<CallbackOutcome, CallbackError> {
    let callback = parse_callback(data, secret)?;
    let state_after = ctx.state_after.clone().unwrap_or_default();
    let outcome = |toast: String, reply_markup: Option<Json>| CallbackOutcome {
        toast,
        reply_markup,
        callback: callback.clone(),
    };

    if let Some(test_to) = callback.test_to {
        // Path check only: never mutes. The label alternates so the
        // editMessageReplyMarkup round trip is visible.
        let (next, label) = if test_to {
            ("0", "测试按钮 · 点此验证通路")
        } else {
            ("1", "✓ 按钮通路正常 · 再点一次")
        };
        let markup =
            button(label, &format!("t:{next}"), secret).and_then(|b| markup(vec![vec![b]]));
        return Ok(outcome(
            "测试通知：按钮通路正常（不会真的静默）".to_string(),
            markup,
        ));
    }

    let Some(action) = callback.action.clone() else {
        return Ok(outcome("未知操作".to_string(), None));
    };
    let res = match applier.apply(&action, "telegram") {
        Ok(res) => res,
        Err(e) => return Ok(outcome(format!("操作失败：{e}"), None)),
    };
    let until_label = res
        .muted_until_label
        .clone()
        .or_else(|| state_after.camera_muted_until.clone())
        .or_else(|| state_after.global_muted_until.clone());

    let (toast, reply_markup) = match action.kind {
        ActionKind::Useful | ActionKind::FalseAlarm => {
            // Swap to the two feedback buttons with the current
            // verdict checked, so a mis-tap can be corrected.
            let mut state = state_after.clone();
            state.feedback = Some(action.kind);
            let row: Vec<Json> = [ActionKind::Useful, ActionKind::FalseAlarm]
                .iter()
                .filter_map(|k| action_button(*k, &action.camera, &action.review_id, &state))
                .filter_map(|(text, payload)| button(&text, &payload, secret))
                .collect();
            let toast = if res.already {
                format!("已经标为{}了", action.kind.label())
            } else {
                format!("已标记为{}，计入噪音报告", action.kind.label())
            };
            (toast, markup(vec![row]))
        }
        ActionKind::Ack => {
            let markup = button("✓ 已确认", &format!("a:{}", action.review_id), secret)
                .and_then(|b| markup(vec![vec![b]]));
            let toast = if res.already {
                "已经确认过了".to_string()
            } else {
                "已确认，不再升级提醒".to_string()
            };
            (toast, markup)
        }
        ActionKind::SilenceAll => {
            let label = match &until_label {
                Some(until) => format!("🔇 全部已静默至 {until} · 点此恢复"),
                None => "🔇 全部已静默 · 点此恢复".to_string(),
            };
            let markup = button(&label, "r:g", secret).and_then(|b| markup(vec![vec![b]]));
            let toast = match &until_label {
                Some(until) => format!("全部通知已静默至 {until}"),
                None => "全部通知已静默".to_string(),
            };
            (toast, markup)
        }
        ActionKind::Snooze | ActionKind::Silence | ActionKind::SilenceMorning => {
            let label = match &until_label {
                Some(until) => format!("🔇 已静默至 {until} · 点此恢复"),
                None => "🔇 已静默 · 点此恢复".to_string(),
            };
            let markup = button(&label, &format!("r:c:{}", action.camera), secret)
                .and_then(|b| markup(vec![vec![b]]));
            let toast = match &until_label {
                Some(until) => format!("{} 已静默至 {until}", action.camera),
                None => format!("{} 已静默", action.camera),
            };
            (toast, markup)
        }
        ActionKind::Restore => {
            if action.camera.is_empty() {
                // The tapped message's camera is unknown here; render
                // a neutral state button. The next notification
                // carries the full action set again.
                let markup =
                    button("✓ 全部通知已恢复", "r:g", secret).and_then(|b| markup(vec![vec![b]]));
                ("全部通知已恢复".to_string(), markup)
            } else {
                let mut state = state_after.clone();
                state.camera_muted_until = None;
                let markup = inline_keyboard(
                    true,
                    &ctx.action_buttons,
                    false,
                    &action.camera,
                    &action.review_id,
                    &state,
                    secret,
                );
                (format!("{} 已恢复通知", action.camera), markup)
            }
        }
    };
    Ok(outcome(toast, reply_markup))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::ActionOutcome;

    fn secret() -> Vec<u8> {
        (0u8..32).collect()
    }

    fn callbacks(markup: &Json) -> Vec<String> {
        markup["inline_keyboard"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|row| row.as_array().unwrap().iter())
            .map(|b| b["callback_data"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn classic_keyboard_unsigned_matches_go() {
        let kb = inline_keyboard(
            true,
            &[],
            false,
            "front_door",
            "rev-1",
            &TelegramButtonState::default(),
            None,
        )
        .unwrap();
        assert_eq!(
            callbacks(&kb),
            vec![
                "fn1:m:c:1h:front_door",
                "fn1:m:c:am:front_door",
                "fn1:m:g:1h"
            ]
        );
        // Rows of two.
        assert_eq!(kb["inline_keyboard"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn signed_keyboard_round_trip_and_tamper() {
        let kb = inline_keyboard(
            true,
            &["ack".into(), "silence".into()],
            false,
            "front_door",
            "1700000000.123456-abcdef",
            &TelegramButtonState::default(),
            Some(&secret()),
        )
        .unwrap();
        let data = callbacks(&kb);
        assert!(data.iter().all(|d| d.starts_with("fn2:")));
        assert!(data.iter().all(|d| d.len() <= 64));
        let parsed = parse_callback(&data[0], Some(&secret())).unwrap();
        assert!(parsed.signed && !parsed.legacy_unsigned);
        assert_eq!(parsed.action.unwrap().kind, ActionKind::Ack);
        // Tampered payload fails verification.
        let tampered = data[1].replace("front_door", "back_door");
        assert_eq!(
            parse_callback(&tampered, Some(&secret())),
            Err(CallbackError::BadSignature)
        );
        // Signed callback without secret fails closed.
        assert_eq!(
            parse_callback(&data[0], None),
            Err(CallbackError::SecretUnavailable)
        );
        // Legacy fn1 still parses, flagged.
        let legacy = parse_callback("fn1:m:c:30m:front:door", Some(&secret())).unwrap();
        assert!(legacy.legacy_unsigned);
        let action = legacy.action.unwrap();
        assert_eq!(action.kind, ActionKind::Snooze);
        assert_eq!(action.camera, "front:door");
    }

    #[test]
    fn long_camera_degrades_to_no_keyboard() {
        let camera = "c".repeat(80);
        assert!(
            inline_keyboard(
                true,
                &[],
                false,
                &camera,
                "rev",
                &TelegramButtonState::default(),
                None
            )
            .is_none()
        );
        // Custom set drops only the buttons that do not fit.
        let kb = inline_keyboard(
            true,
            &["silence".into(), "silence_all".into()],
            false,
            &camera,
            "rev",
            &TelegramButtonState::default(),
            None,
        )
        .unwrap();
        assert_eq!(callbacks(&kb), vec!["fn1:m:g:1h"]);
        // Buttons off / camera-less / test forms.
        assert!(
            inline_keyboard(
                false,
                &[],
                false,
                "front",
                "r",
                &TelegramButtonState::default(),
                None
            )
            .is_none()
        );
        assert!(
            inline_keyboard(
                true,
                &[],
                false,
                "",
                "r",
                &TelegramButtonState::default(),
                None
            )
            .is_none()
        );
        let test_kb = inline_keyboard(
            true,
            &[],
            true,
            "",
            "",
            &TelegramButtonState::default(),
            None,
        )
        .unwrap();
        assert_eq!(callbacks(&test_kb), vec!["fn1:t:0"]);
    }

    #[test]
    fn muted_state_keyboard() {
        let state = TelegramButtonState {
            camera_muted_until: Some("08:30".into()),
            ..Default::default()
        };
        let kb = inline_keyboard(true, &[], false, "front", "r", &state, None).unwrap();
        assert_eq!(callbacks(&kb), vec!["fn1:r:c:front"]);
        assert!(
            kb["inline_keyboard"][0][0]["text"]
                .as_str()
                .unwrap()
                .contains("08:30")
        );
    }

    struct StubApplier;
    impl ActionApplier for StubApplier {
        fn apply(&self, action: &Action, _via: &str) -> Result<ActionOutcome, String> {
            Ok(ActionOutcome {
                kind: action.kind.as_str().to_string(),
                camera: action.camera.clone(),
                review_id: action.review_id.clone(),
                muted_until_label: Some("09:15".into()),
                state: "muted_camera".into(),
                ..Default::default()
            })
        }
    }

    #[test]
    fn handle_callback_swaps_keyboard() {
        let out = handle_callback(
            "fn1:m:c:1h:front_door",
            None,
            &CallbackContext::default(),
            &StubApplier,
        )
        .unwrap();
        assert_eq!(out.toast, "front_door 已静默至 09:15");
        assert_eq!(
            callbacks(&out.reply_markup.unwrap()),
            vec!["fn1:r:c:front_door"]
        );
        let test =
            handle_callback("fn1:t:0", None, &CallbackContext::default(), &StubApplier).unwrap();
        assert!(test.toast.contains("不会真的静默"));
        assert_eq!(callbacks(&test.reply_markup.unwrap()), vec!["fn1:t:1"]);
    }
}
