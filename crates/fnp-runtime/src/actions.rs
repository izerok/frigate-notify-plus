//! M3 integration: notification action buttons runtime side.
//!
//! - `actions_secret` file (0600, hex, Go-compatible): loaded from
//!   the config directory or the data directory when present
//!   (a Go-era secret keeps old ntfy/Gotify tokens and fn1/fn2
//!   Telegram buttons valid), created lazily in the data
//!   directory on first use so a console that never enables
//!   buttons writes nothing. Never backed up or exported
//!   (SPEC §6.4): restoring a backup elsewhere invalidates
//!   previously issued buttons by design.
//! - [`ActionApplier`] over the timed-mute layer / ack state /
//!   feedback store / ledger (Go `ApplyAction` semantics).
//! - Telegram `getUpdates` long polling per unique bot token
//!   (Go `telegram_poll.go`): webhook precheck (never deleted
//!   unilaterally), chat-id whitelist, offset persistence in
//!   `telegram_state.json` next to the config, first-start
//!   backlog drop, 409/429 backoff, answer + keyboard edit.
//!   Polling is isolated from sending: a dead poller only means
//!   buttons stop answering.

use crate::engine::{Engine, lock, now_unix};
use fnp_api::Services as _;
use fnp_channels::actions::{
    Action, ActionApplier, ActionKind, ActionOutcome, format_actions_secret_file,
    parse_actions_secret_file,
};
use fnp_channels::telegram_buttons::{
    CallbackContext, TelegramButtonState, handle_callback, parse_callback,
};
use fnp_store::ledger::LedgerEntry;
use serde_json::{Value as JsonValue, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

fn hhmm_label(unix: i64) -> String {
    let minute = crate::engine::local_now(unix).minute_of_day;
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

/// Until the next local 07:00 (silence_morning), Go
/// `muteUntilMorning`.
pub(crate) fn silence_morning_until(now: i64) -> i64 {
    let local = crate::engine::local_now(now);
    let target = 7 * 60;
    let delta = if local.minute_of_day < target {
        (target - local.minute_of_day) * 60
    } else {
        (1440 - local.minute_of_day + target) * 60
    };
    now + delta
}

impl Engine {
    pub(crate) fn config_dir(&self) -> Option<PathBuf> {
        let config = lock(&self.config);
        config
            .path
            .as_ref()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
    }

    /// Load or lazily create the actions signing secret. Returns
    /// `None` only when creation/persistence fails (logged);
    /// Telegram buttons then fall back to unsigned fn1 and
    /// ntfy/Gotify buttons are not rendered — never a fake
    /// signature.
    pub fn actions_secret(&self) -> Option<Vec<u8>> {
        let mut slot = lock(&self.actions_secret);
        if let Some(secret) = slot.as_ref() {
            return Some(secret.clone());
        }
        // Existing secret: config directory first (Go legacy
        // layout), then the data directory.
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some(dir) = self.config_dir() {
            dirs.push(dir);
        }
        if !dirs.contains(&self.data_dir) {
            dirs.push(self.data_dir.clone());
        }
        for dir in &dirs {
            let path = dir.join("actions_secret");
            match std::fs::read_to_string(&path) {
                Ok(text) => match parse_actions_secret_file(&text) {
                    Some(secret) => {
                        // Tighten a legacy loose-permission file
                        // (e.g. Go-era 0644) to 0600 on load; a
                        // symlink is left alone (never chmod the
                        // target of a planted link).
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            let is_symlink = std::fs::symlink_metadata(&path)
                                .map(|m| m.file_type().is_symlink())
                                .unwrap_or(false);
                            if !is_symlink {
                                if let Err(e) = std::fs::set_permissions(
                                    &path,
                                    std::fs::Permissions::from_mode(0o600),
                                ) {
                                    tracing::warn!(
                                        error = %e,
                                        "cannot tighten actions_secret permissions to 0600"
                                    );
                                }
                            }
                        }
                        *slot = Some(secret.clone());
                        return Some(secret);
                    }
                    None => {
                        tracing::warn!(
                            "actions_secret is unreadable; issuing a new one (old buttons stop working)"
                        );
                    }
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    tracing::warn!(error = %e, "cannot read actions_secret; issuing a new one");
                }
            }
        }
        // Create in the data directory, 0600, Go file format.
        use std::io::Read;
        let mut secret = vec![0u8; 32];
        if let Err(e) =
            std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut secret))
        {
            tracing::error!(error = %e, "cannot generate actions secret; action buttons unsigned/disabled");
            return None;
        }
        let path = self.data_dir.join("actions_secret");
        if let Err(e) = std::fs::create_dir_all(&self.data_dir).and_then(|_| {
            fnp_store::atomic_write_0600(&path, format_actions_secret_file(&secret).as_bytes())
        }) {
            tracing::error!(error = %e, "cannot persist actions_secret; action buttons unsigned/disabled");
            return None;
        }
        tracing::info!("created actions_secret (0600; not part of backups/exports)");
        *slot = Some(secret.clone());
        Some(secret)
    }

    pub fn actions_secret_ready(&self) -> bool {
        self.actions_secret().is_some()
    }

    /// Current mute/ack/feedback state for keyboard rendering at
    /// send/edit time.
    pub(crate) fn button_state(&self, camera: &str, review_id: &str) -> TelegramButtonState {
        let now = now_unix();
        let (global_muted_until, camera_muted_until) = {
            let mute = lock(&self.mute);
            (
                if mute.global_active(now) {
                    Some(hhmm_label(mute.global_until))
                } else {
                    None
                },
                if !camera.is_empty() && mute.camera_active(camera, now) {
                    Some(hhmm_label(mute.camera_until(camera)))
                } else {
                    None
                },
            )
        };
        let acked =
            !review_id.is_empty() && lock(&self.judge_state).state.acked.contains_key(review_id);
        let feedback = if review_id.is_empty() {
            None
        } else {
            lock(&self.feedback)
                .verdict_for(review_id)
                .and_then(|v| ActionKind::parse(&v))
        };
        TelegramButtonState {
            global_muted_until,
            camera_muted_until,
            acked,
            feedback,
            feedback_enabled: self.typed().advanced.feedback_enabled,
        }
    }

    /// Import Go-era `ack.json` (review -> {at, via, camera},
    /// 7-day TTL) into the judge ack state at startup, and keep
    /// writing it on ack so a Go rollback still sees the acks.
    pub(crate) fn import_ack_json(&self) {
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some(dir) = self.config_dir() {
            dirs.push(dir);
        }
        if !dirs.contains(&self.data_dir) {
            dirs.push(self.data_dir.clone());
        }
        let cutoff = now_unix() - 7 * 86400;
        for dir in dirs {
            let Ok(text) = std::fs::read_to_string(dir.join("ack.json")) else {
                continue;
            };
            let Ok(stored) = serde_json::from_str::<JsonValue>(&text) else {
                tracing::warn!("cannot parse ack.json, starting with judge-state acks only");
                continue;
            };
            let Some(map) = stored.as_object() else {
                continue;
            };
            let mut imported = 0usize;
            {
                let mut store = lock(&self.judge_state);
                for (review_id, rec) in map {
                    // Go writes RFC3339 `at`; tolerate unix too.
                    let at = rec
                        .get("at")
                        .and_then(|v| {
                            v.as_i64()
                                .or_else(|| v.as_str().and_then(fnp_store::ledger::parse_rfc3339))
                        })
                        .unwrap_or(0);
                    if at > cutoff && !store.state.acked.contains_key(review_id) {
                        store.state.acked.insert(review_id.clone(), at);
                        imported += 1;
                    }
                }
                if imported > 0 {
                    if let Err(e) = store.save() {
                        tracing::error!(error = %e, "judge state save failed after ack.json import");
                    }
                }
            }
            if imported > 0 {
                tracing::info!(imported, "imported ack state from ack.json");
            }
            break;
        }
    }

    fn persist_ack_json(&self) {
        let acked = lock(&self.judge_state).state.acked.clone();
        let map: serde_json::Map<String, JsonValue> = acked
            .iter()
            .map(|(review_id, at)| {
                (
                    review_id.clone(),
                    json!({"at": fnp_store::rfc3339_of_unix(*at), "via": "rust"}),
                )
            })
            .collect();
        let path = self.data_dir.join("ack.json");
        let text = serde_json::to_string(&JsonValue::Object(map)).unwrap_or_default();
        if let Err(e) = fnp_store::atomic_write_0600(&path, text.as_bytes()) {
            tracing::warn!(error = %e, "cannot save ack.json (judge state still holds acks)");
        }
    }

    /// Reflect a fresh ack onto Bark/ntfy copies (best effort,
    /// synchronous for the caller so the callback answer means
    /// the sync was attempted — Go parity).
    pub(crate) async fn sync_ack_copies(&self, review_id: &str) {
        if review_id.is_empty() {
            return;
        }
        let opts = self.send_options();
        for profile in self.profiles() {
            let ok = match profile.provider.as_str() {
                "bark" => fnp_channels::sync_bark_ack(&profile, review_id, &opts).await,
                "ntfy" => fnp_channels::sync_ntfy_ack(&profile, review_id, &opts).await,
                _ => continue,
            };
            if !ok {
                tracing::debug!(
                    provider = %profile.provider,
                    index = profile.index,
                    "ack sync to channel copy did not succeed (best effort)"
                );
            }
        }
    }

    /// Apply one signed callback token once (ntfy/Gotify buttons,
    /// `POST /api/v1/actions/callback`). Replay returns the
    /// current state with `already=true` and changes nothing.
    pub async fn apply_signed_action_token(&self, token: &str) -> Result<ActionOutcome, String> {
        let secret = self
            .actions_secret()
            .ok_or_else(|| "actions secret unavailable".to_string())?;
        let now = now_unix();
        let outcome = {
            let mut nonces = lock(&self.action_nonces);
            nonces.retain(|_, exp| *exp > now);
            fnp_channels::actions::apply_signed_action(
                &secret,
                token,
                "callback",
                now,
                &mut *nonces,
                self,
            )
            .map_err(|e| e.to_string())?
        };
        if outcome.kind == ActionKind::Ack.as_str() && !outcome.already {
            self.sync_ack_copies(&outcome.review_id).await;
        }
        Ok(outcome)
    }

    /// Console action-button readiness (Go `GET
    /// /api/v1/actions/status` shape).
    pub fn actions_status_json(&self) -> JsonValue {
        let typed = self.typed();
        let base = typed.general.actions_callback_base_url.clone();
        let profiles = self.profiles();
        let count = |provider: &str, enabled: &dyn Fn(&fnp_channels::Profile) -> bool| {
            let rows: Vec<_> = profiles.iter().filter(|p| p.provider == provider).collect();
            let on = rows.iter().filter(|p| enabled(p)).count();
            (rows.len(), on)
        };
        let (tg_total, tg_on) = count("telegram", &|p| p.get_bool("buttons_enabled", false));
        let (ntfy_total, ntfy_on) = count("ntfy", &|p| p.get_bool("actions_enabled", false));
        let (gotify_total, gotify_on) = count("gotify", &|p| p.get_bool("actions_enabled", false));
        let (bark_total, bark_on) = count("bark", &|p| p.get_bool("update_in_place", true));
        json!({
            "callback_base_url": base,
            "callback_url": if base.is_empty() {
                String::new()
            } else {
                format!("{base}/api/v1/actions/callback")
            },
            "secret_ready": self.actions_secret_ready(),
            "channels": {
                "telegram": {
                    "profiles": tg_total,
                    "actions_enabled": tg_on,
                    "buttons_ready": tg_on > 0,
                    "pollers": self.telegram_button_statuses(),
                },
                "ntfy": {
                    "profiles": ntfy_total,
                    "actions_enabled": ntfy_on,
                    "buttons_ready": ntfy_on > 0 && !base.is_empty(),
                },
                "gotify": {
                    "profiles": gotify_total,
                    "actions_enabled": gotify_on,
                    "buttons_ready": gotify_on > 0 && !base.is_empty(),
                },
                "bark": {
                    "profiles": bark_total,
                    "actions_enabled": bark_on,
                    "buttons_ready": bark_on > 0,
                },
            },
        })
    }

    fn record_action_entry(&self, action: &Action, via: &str, outcome: &ActionOutcome) {
        let mut entry = LedgerEntry {
            ts: now_unix(),
            kind: "action".to_string(),
            decision: "sent".to_string(),
            camera: action.camera.clone(),
            review_id: action.review_id.clone(),
            title: format!("{} via {}", action.kind.as_str(), via),
            detail: format!("{} via {}", action.kind.as_str(), via),
            source: via.to_string(),
            ..LedgerEntry::default()
        };
        entry.extra.insert("detail_code".into(), json!("action"));
        entry.extra.insert(
            "detail_args".into(),
            json!({"action": action.kind.as_str(), "via": via}),
        );
        entry
            .extra
            .insert("action".into(), json!(action.kind.as_str()));
        entry.extra.insert("via".into(), json!(via));
        entry.extra.insert("state".into(), json!(outcome.state));
        if outcome.already {
            entry.extra.insert("already".into(), json!(true));
        }
        if let Some(until) = outcome.muted_until_unix {
            entry.extra.insert(
                "muted_until".into(),
                json!(fnp_store::rfc3339_of_unix(until)),
            );
        }
        self.record(entry);
    }
}

impl ActionApplier for Engine {
    fn apply(&self, action: &Action, via: &str) -> Result<ActionOutcome, String> {
        let now = now_unix();
        let mut outcome = ActionOutcome {
            kind: action.kind.as_str().to_string(),
            camera: action.camera.clone(),
            review_id: action.review_id.clone(),
            state: "ok".to_string(),
            ..Default::default()
        };
        match action.kind {
            ActionKind::Useful | ActionKind::FalseAlarm => {
                if action.review_id.is_empty() {
                    return Err("feedback requires a review id".to_string());
                }
                // Dimension snapshot from the ledger row when it
                // exists; a tap for an unknown review still marks
                // (Go MarkFeedback tolerates it the same way).
                let row = lock(&self.ledger).review_alert(&action.review_id).cloned();
                let field = |key: &str| {
                    row.as_ref()
                        .and_then(|r| r.get(key))
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string()
                };
                let camera = if action.camera.is_empty() {
                    field("camera")
                } else {
                    action.camera.clone()
                };
                let ledger_id = field("id");
                let zones: Vec<String> = row
                    .as_ref()
                    .and_then(|r| r.get("zones"))
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let verdict = action.kind.as_str();
                let already = lock(&self.feedback)
                    .verdict_for(&action.review_id)
                    .as_deref()
                    == Some(verdict);
                lock(&self.feedback)
                    .mark(
                        now,
                        &action.review_id,
                        &ledger_id,
                        verdict,
                        &camera,
                        &field("label"),
                        &zones,
                        via,
                    )
                    .map_err(|e| format!("feedback store: {e}"))?;
                if !ledger_id.is_empty() {
                    let mut fields = serde_json::Map::new();
                    fields.insert("feedback".into(), json!(verdict));
                    let _ = lock(&self.ledger).update_fields(&ledger_id, &fields);
                }
                outcome.camera = camera;
                outcome.feedback = verdict.to_string();
                outcome.state = verdict.to_string();
                outcome.already = already;
                self.record_action_entry(action, via, &outcome);
                return Ok(outcome);
            }
            ActionKind::Ack => {
                if action.review_id.is_empty() {
                    return Err("ack requires a review id".to_string());
                }
                let (already, cancelled_held) = {
                    let mut store = lock(&self.judge_state);
                    let already = store.state.acked.contains_key(&action.review_id);
                    if !already {
                        store.state.acked.insert(action.review_id.clone(), now);
                    }
                    let before = store.state.held.len();
                    store.state.held.retain(|h| h.review_id != action.review_id);
                    store
                        .state
                        .reremind
                        .retain(|c| c.review_id != action.review_id);
                    if let Err(e) = store.save() {
                        tracing::error!(error = %e, "judge state save failed");
                    }
                    (already, before - store.state.held.len())
                };
                if !already {
                    self.persist_ack_json();
                    // Write the ack back onto the alert row.
                    if let Some(row) = lock(&self.ledger).review_alert(&action.review_id).cloned() {
                        if let Some(id) = row.get("id").and_then(|v| v.as_str()) {
                            let mut fields = serde_json::Map::new();
                            fields.insert("acked".into(), json!(true));
                            fields.insert("acked_at".into(), json!(now));
                            fields.insert("acked_via".into(), json!(via));
                            let _ = lock(&self.ledger).update_fields(id, &fields);
                        }
                    }
                }
                if cancelled_held > 0 {
                    let mut entry = LedgerEntry {
                        ts: now,
                        kind: "action".to_string(),
                        decision: "suppressed".to_string(),
                        reason_code: Some("acked_suppressed".to_string()),
                        camera: action.camera.clone(),
                        review_id: action.review_id.clone(),
                        title: "held alert cancelled by ack".to_string(),
                        source: via.to_string(),
                        ..LedgerEntry::default()
                    };
                    entry.extra.insert("action".into(), json!("ack"));
                    entry
                        .extra
                        .insert("detail_code".into(), json!("ack_cancelled"));
                    self.record(entry);
                }
                outcome.acked = true;
                outcome.state = "acked".to_string();
                outcome.already = already;
            }
            ActionKind::Snooze | ActionKind::Silence | ActionKind::SilenceMorning => {
                if action.camera.is_empty() {
                    return Err(format!("{} requires a camera", action.kind.as_str()));
                }
                let until = match action.kind {
                    ActionKind::Snooze => now + 30 * 60,
                    ActionKind::Silence => now + 3600,
                    _ => silence_morning_until(now),
                };
                {
                    let mut mute = lock(&self.mute);
                    mute.set_camera(&action.camera, until, action.kind.as_str());
                    mute.save().map_err(|e| format!("mute store: {e}"))?;
                }
                // Silencing a camera stops its re-reminder chains.
                {
                    let mut store = lock(&self.judge_state);
                    store.state.reremind.retain(|c| c.camera != action.camera);
                    if let Err(e) = store.save() {
                        tracing::error!(error = %e, "judge state save failed");
                    }
                }
                outcome.muted_until_unix = Some(until);
                outcome.muted_until_label = Some(hhmm_label(until));
                outcome.state = "muted_camera".to_string();
            }
            ActionKind::SilenceAll => {
                let until = now + 3600;
                {
                    let mut mute = lock(&self.mute);
                    mute.set_global(until, "silence_all");
                    mute.save().map_err(|e| format!("mute store: {e}"))?;
                }
                {
                    let mut store = lock(&self.judge_state);
                    store.state.reremind.clear();
                    if let Err(e) = store.save() {
                        tracing::error!(error = %e, "judge state save failed");
                    }
                }
                outcome.muted_until_unix = Some(until);
                outcome.muted_until_label = Some(hhmm_label(until));
                outcome.state = "muted_global".to_string();
            }
            ActionKind::Restore => {
                {
                    let mut mute = lock(&self.mute);
                    if action.camera.is_empty() {
                        mute.clear_global();
                        outcome.state = "restored_global".to_string();
                    } else {
                        mute.clear_camera(&action.camera);
                        outcome.state = "restored_camera".to_string();
                    }
                    mute.save().map_err(|e| format!("mute store: {e}"))?;
                }
                // Restore may clear the last silence layer: flush
                // the recap bucket (async; best effort here).
                if let Some(engine) = lock(&self.self_ref)
                    .as_ref()
                    .and_then(|weak| weak.upgrade())
                {
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        handle.spawn(async move {
                            engine.tick_silence_recap(now_unix()).await;
                        });
                    }
                }
            }
        }
        self.record_action_entry(action, via, &outcome);
        tracing::info!(
            action = action.kind.as_str(),
            via,
            camera = %action.camera,
            review_id = %action.review_id,
            "notification action applied"
        );
        Ok(outcome)
    }

    fn current_state(&self, action: &Action) -> ActionOutcome {
        let now = now_unix();
        let mut outcome = ActionOutcome {
            kind: action.kind.as_str().to_string(),
            camera: action.camera.clone(),
            review_id: action.review_id.clone(),
            state: "ok".to_string(),
            ..Default::default()
        };
        if !action.review_id.is_empty()
            && lock(&self.judge_state)
                .state
                .acked
                .contains_key(&action.review_id)
        {
            outcome.acked = true;
            outcome.state = "acked".to_string();
        }
        if !action.review_id.is_empty() {
            if let Some(verdict) = lock(&self.feedback).verdict_for(&action.review_id) {
                if action.kind.is_feedback() {
                    outcome.state = verdict.clone();
                }
                outcome.feedback = verdict;
            }
        }
        let mute = lock(&self.mute);
        if mute.global_active(now) {
            outcome.muted_until_unix = Some(mute.global_until);
            outcome.muted_until_label = Some(hhmm_label(mute.global_until));
            outcome.state = "muted_global".to_string();
        } else if !action.camera.is_empty() && mute.camera_active(&action.camera, now) {
            let until = mute.camera_until(&action.camera);
            outcome.muted_until_unix = Some(until);
            outcome.muted_until_label = Some(hhmm_label(until));
            outcome.state = "muted_camera".to_string();
        }
        outcome
    }
}

// ----------------------------------------------------------------
// Telegram getUpdates pollers (one per unique bot token)
// ----------------------------------------------------------------

#[derive(Default)]
pub(crate) struct PollerState {
    pub state: String,
    pub last_error: String,
    pub last_ok: i64,
}

pub(crate) struct PollerEntry {
    pub identity: String,
    pub profiles: Vec<usize>,
    pub state: Arc<Mutex<PollerState>>,
    pub abort: tokio::task::AbortHandle,
}

fn telegram_token_key(token: &str) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(token.as_bytes());
    digest[..16].iter().map(|b| format!("{b:02x}")).collect()
}

fn telegram_state_path(engine: &Engine) -> PathBuf {
    engine
        .config_dir()
        .unwrap_or_else(|| engine.data_dir.clone())
        .join("telegram_state.json")
}

static TELEGRAM_STATE_LOCK: Mutex<()> = Mutex::new(());

fn load_telegram_offset(engine: &Engine, key: &str) -> Option<i64> {
    let _guard = lock(&TELEGRAM_STATE_LOCK);
    let text = std::fs::read_to_string(telegram_state_path(engine)).ok()?;
    let state: JsonValue = serde_json::from_str(&text).ok()?;
    state.get("offsets")?.get(key)?.as_i64()
}

fn save_telegram_offset(engine: &Engine, key: &str, offset: i64) {
    let _guard = lock(&TELEGRAM_STATE_LOCK);
    let path = telegram_state_path(engine);
    let mut state = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<JsonValue>(&text).ok())
        .unwrap_or_else(|| json!({"offsets": {}}));
    if state.get("offsets").and_then(|v| v.as_object()).is_none() {
        state["offsets"] = json!({});
    }
    state["offsets"][key] = json!(offset);
    let text = serde_json::to_string(&state).unwrap_or_default();
    // tmp+rename via atomic write: a lost offset replays up to
    // 24h of taps after restart.
    if let Err(e) = fnp_store::atomic_write_0600(&path, text.as_bytes()) {
        tracing::warn!(error = %e, "unable to save telegram poller state");
    }
}

struct TelegramApiError {
    code: i64,
    description: String,
    retry_after: i64,
}

impl std::fmt::Display for TelegramApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "telegram api {}: {}", self.code, self.description)
    }
}

struct PollerConfig {
    key: String,
    token: String,
    /// chat id -> that profile's configured action_buttons.
    chats: HashMap<i64, Vec<String>>,
    proxy: String,
    server: String,
    profiles: Vec<usize>,
}

/// Identity of a running poller: any change restarts it. Includes
/// each chat's action_buttons (configured order — keyboard layout
/// follows it), so editing only the button set takes effect on
/// reconcile instead of keeping the stale keyboard until restart.
fn poller_identity(cfg: &PollerConfig, global_proxy: &str) -> String {
    let mut chats: Vec<String> = cfg
        .chats
        .iter()
        .map(|(id, buttons)| format!("{id}=[{}]", buttons.join("+")))
        .collect();
    chats.sort();
    format!(
        "{}|{}|{}|{}",
        chats.join(","),
        cfg.proxy,
        cfg.server,
        global_proxy
    )
}

impl Engine {
    /// Align running pollers with live config (startup + every
    /// config change). One poller per unique token among
    /// buttons-enabled profiles; whitelist = those profiles'
    /// chat IDs. Old pollers are aborted before new ones start,
    /// so a reload never double-polls the same token.
    pub fn reconcile_telegram_pollers(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            tracing::warn!("telegram poller reconcile skipped outside async runtime");
            return;
        }
        let typed = self.typed();
        let global_proxy = typed.general.proxy_url.clone();
        let mut want: HashMap<String, PollerConfig> = HashMap::new();
        for profile in self.profiles() {
            if profile.provider != "telegram" || !profile.get_bool("buttons_enabled", false) {
                continue;
            }
            let token = profile.get_str("token");
            let chat_id = profile.get_i64("chatid", 0);
            if token.is_empty() || chat_id == 0 {
                continue;
            }
            let key = telegram_token_key(&token);
            let entry = want.entry(key.clone()).or_insert_with(|| PollerConfig {
                key,
                token: token.clone(),
                chats: HashMap::new(),
                proxy: profile.get_str("proxy"),
                server: profile.get_str("server"),
                profiles: Vec::new(),
            });
            entry
                .chats
                .insert(chat_id, profile.get_string_list("action_buttons"));
            entry.profiles.push(profile.index);
        }
        let identity_of = |cfg: &PollerConfig| poller_identity(cfg, &global_proxy);
        let mut running = lock(&self.telegram_pollers);
        let mut seen = lock(&self.telegram_seen);
        // Stop pollers no longer wanted or whose identity changed.
        let stale: Vec<String> = running
            .iter()
            .filter(|(key, entry)| match want.get(*key) {
                Some(cfg) => entry.identity != identity_of(cfg),
                None => true,
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in stale {
            if let Some(entry) = running.remove(&key) {
                entry.abort.abort();
                tracing::info!("telegram button poller stopped (config changed)");
            }
        }
        for (key, cfg) in want {
            if let Some(entry) = running.get_mut(&key) {
                entry.profiles = cfg.profiles.clone();
                continue;
            }
            // First start of this token in this process: taps
            // queued while the service was down must not execute
            // late. Later restarts execute normally.
            let drop_first = !seen.contains(&key);
            seen.insert(key.clone());
            let state = Arc::new(Mutex::new(PollerState {
                state: "starting".to_string(),
                ..Default::default()
            }));
            let identity = identity_of(&cfg);
            let profiles = cfg.profiles.clone();
            let engine = Arc::downgrade(self);
            let task_state = state.clone();
            let handle = tokio::spawn(async move {
                run_telegram_poller(engine, cfg, task_state, drop_first).await;
            });
            running.insert(
                key,
                PollerEntry {
                    identity,
                    profiles,
                    state,
                    abort: handle.abort_handle(),
                },
            );
            tracing::info!("telegram button poller starting");
        }
    }

    /// Per-profile button-path state for the console/status.
    pub fn telegram_button_statuses(&self) -> Vec<JsonValue> {
        let running = lock(&self.telegram_pollers);
        let mut by_profile: HashMap<usize, &PollerEntry> = HashMap::new();
        for entry in running.values() {
            for index in &entry.profiles {
                by_profile.insert(*index, entry);
            }
        }
        self.profiles()
            .iter()
            .filter(|p| p.provider == "telegram")
            .map(|profile| {
                let mut row = json!({
                    "profile": profile.index,
                    "state": "not_enabled",
                });
                if profile.get_bool("buttons_enabled", false) {
                    if profile.get_str("token").is_empty() || profile.get_i64("chatid", 0) == 0 {
                        row["state"] = json!("incomplete");
                    } else if let Some(entry) = by_profile.get(&profile.index) {
                        let state = lock(&entry.state);
                        row["state"] = json!(state.state);
                        if !state.last_error.is_empty() {
                            row["last_error"] = json!(state.last_error);
                        }
                        if state.last_ok > 0 {
                            row["last_poll_ok"] = json!(state.last_ok);
                        }
                    } else {
                        row["state"] = json!("starting");
                    }
                }
                row
            })
            .collect()
    }
}

fn set_poller_state(state: &Arc<Mutex<PollerState>>, name: &str, error: &str) {
    let mut slot = lock(state);
    slot.state = name.to_string();
    if !error.is_empty() {
        slot.last_error = error.to_string();
    }
    if name == "polling" {
        slot.last_ok = now_unix();
        slot.last_error.clear();
    }
}

async fn telegram_call(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    method: &str,
    payload: JsonValue,
) -> Result<JsonValue, TelegramApiError> {
    let sanitize = |text: String| text.replace(token, "***");
    let resp = client
        .post(format!("{base}/bot{token}/{method}"))
        .json(&payload)
        .send()
        .await
        .map_err(|e| TelegramApiError {
            code: 0,
            description: sanitize(e.to_string()),
            retry_after: 0,
        })?;
    let status = resp.status().as_u16();
    let body: JsonValue = resp.json().await.map_err(|_| TelegramApiError {
        code: 0,
        description: format!("telegram api: undecodable response (http {status})"),
        retry_after: 0,
    })?;
    if body.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        return Ok(body.get("result").cloned().unwrap_or(JsonValue::Null));
    }
    Err(TelegramApiError {
        code: body.get("error_code").and_then(|v| v.as_i64()).unwrap_or(0),
        description: sanitize(
            body.get("description")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
        ),
        retry_after: body
            .get("parameters")
            .and_then(|p| p.get("retry_after"))
            .and_then(|v| v.as_i64())
            .unwrap_or(0),
    })
}

async fn run_telegram_poller(
    engine: Weak<Engine>,
    cfg: PollerConfig,
    state: Arc<Mutex<PollerState>>,
    mut drop_first_batch: bool,
) {
    let Some(engine_ref) = engine.upgrade() else {
        return;
    };
    let poll_timeout = *lock(&engine_ref.telegram_poll_timeout);
    let conflict_backoff = *lock(&engine_ref.telegram_conflict_backoff);
    let base = if !cfg.server.is_empty() {
        cfg.server.clone()
    } else {
        lock(&engine_ref.telegram_api_base)
            .clone()
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| "https://api.telegram.org".to_string())
    }
    .trim_end_matches('/')
    .to_string();
    // Proxy: profile proxy wins, else the global proxy unless
    // the API host is in no_proxy (same rule as channel sends).
    let typed = engine_ref.typed();
    let api_host = base
        .split("://")
        .nth(1)
        .unwrap_or_default()
        .split('/')
        .next()
        .unwrap_or_default()
        .rsplit('@')
        .next()
        .unwrap_or_default()
        .split(':')
        .next()
        .unwrap_or_default()
        .to_string();
    let proxy = if !cfg.proxy.is_empty() {
        Some(cfg.proxy.as_str())
    } else if !typed.general.proxy_url.is_empty()
        && !crate::delivery::no_proxy_match(&api_host, &typed.general.proxy_no_proxy)
    {
        Some(typed.general.proxy_url.as_str())
    } else {
        None
    };
    let client = match crate::delivery::build_http_client(
        poll_timeout + Duration::from_secs(10),
        false,
        proxy,
        false,
    ) {
        Ok(client) => client,
        Err(f) => {
            set_poller_state(&state, "error", &f.message);
            return;
        }
    };
    let short_client =
        match crate::delivery::build_http_client(Duration::from_secs(10), false, proxy, false) {
            Ok(client) => client,
            Err(f) => {
                set_poller_state(&state, "error", &f.message);
                return;
            }
        };
    drop(engine_ref);

    let mut backoff = Duration::from_secs(2);
    // Webhook precheck: an active webhook means this bot is
    // consumed elsewhere. Never delete it unilaterally — report
    // and re-check so removing it recovers on its own.
    loop {
        match telegram_call(
            &short_client,
            &base,
            &cfg.token,
            "getWebhookInfo",
            json!({}),
        )
        .await
        {
            Ok(info) => {
                let url = info.get("url").and_then(|v| v.as_str()).unwrap_or_default();
                if url.is_empty() {
                    break;
                }
                set_poller_state(
                    &state,
                    "webhook_conflict",
                    "该 bot 已设置 webhook（在别处被使用），按钮未启用。请换专用 bot，或自行删除其 webhook。",
                );
                tracing::warn!(
                    "telegram button poller: bot has an active webhook; not polling (webhook left untouched)"
                );
                tokio::time::sleep(conflict_backoff).await;
            }
            Err(e) => {
                set_poller_state(&state, "error", &e.to_string());
                tracing::warn!(error = %e, "telegram button poller: webhook precheck failed");
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(60));
            }
        }
        if engine.upgrade().is_none() {
            return;
        }
    }
    backoff = Duration::from_secs(2);

    let Some(engine_ref) = engine.upgrade() else {
        return;
    };
    let mut offset = match load_telegram_offset(&engine_ref, &cfg.key) {
        Some(offset) => offset,
        None => {
            // First enable: drain the backlog so taps queued
            // before buttons existed never execute.
            let mut offset = 0;
            match telegram_call(
                &short_client,
                &base,
                &cfg.token,
                "getUpdates",
                json!({
                    "offset": -1,
                    "limit": 1,
                    "timeout": 0,
                    "allowed_updates": ["callback_query"],
                }),
            )
            .await
            {
                Ok(updates) => {
                    if let Some(last) = updates.as_array().and_then(|a| a.last()) {
                        offset = last.get("update_id").and_then(|v| v.as_i64()).unwrap_or(0) + 1;
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "telegram button poller: backlog drain failed, starting from live queue");
                }
            }
            save_telegram_offset(&engine_ref, &cfg.key, offset);
            drop_first_batch = false;
            offset
        }
    };
    drop(engine_ref);

    let mut first_batch = true;
    loop {
        if engine.upgrade().is_none() {
            return;
        }
        let updates = match telegram_call(
            &client,
            &base,
            &cfg.token,
            "getUpdates",
            json!({
                "offset": offset,
                "timeout": poll_timeout.as_secs(),
                "allowed_updates": ["callback_query"],
            }),
        )
        .await
        {
            Ok(updates) => updates,
            Err(e) => {
                match e.code {
                    409 => {
                        set_poller_state(
                            &state,
                            "conflict",
                            "同 token 在别处被轮询或已设 webhook（409）。请确认该 bot 只在这里启用按钮，或换专用 bot。",
                        );
                        tracing::warn!(error = %e, "telegram button poller: 409 conflict, backing off");
                        tokio::time::sleep(conflict_backoff).await;
                        continue;
                    }
                    429 => {
                        let wait = if e.retry_after > 0 && e.retry_after <= 120 {
                            Duration::from_secs(e.retry_after as u64)
                        } else {
                            Duration::from_secs(60)
                        };
                        set_poller_state(&state, "error", &e.to_string());
                        tokio::time::sleep(wait).await;
                        continue;
                    }
                    _ => {}
                }
                set_poller_state(&state, "error", &e.to_string());
                tracing::warn!(error = %e, "telegram button poller: getUpdates failed");
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(60));
                continue;
            }
        };
        backoff = Duration::from_secs(2);
        set_poller_state(&state, "polling", "");
        let updates = updates.as_array().cloned().unwrap_or_default();
        let drop_batch = first_batch && drop_first_batch;
        first_batch = false;
        for update in &updates {
            let update_id = update
                .get("update_id")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            if update_id >= offset {
                offset = update_id + 1;
            }
            let Some(callback) = update.get("callback_query") else {
                continue;
            };
            let query_id = callback
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            if drop_batch {
                answer_callback(
                    &short_client,
                    &base,
                    &cfg.token,
                    &query_id,
                    "服务重启期间的点击未执行，请重新点按",
                )
                .await;
                continue;
            }
            let Some(engine_ref) = engine.upgrade() else {
                return;
            };
            handle_telegram_callback(&engine_ref, &cfg, &short_client, &base, callback).await;
        }
        if !updates.is_empty() {
            if let Some(engine_ref) = engine.upgrade() {
                save_telegram_offset(&engine_ref, &cfg.key, offset);
            }
        }
    }
}

async fn answer_callback(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    query_id: &str,
    text: &str,
) {
    if let Err(e) = telegram_call(
        client,
        base,
        token,
        "answerCallbackQuery",
        json!({"callback_query_id": query_id, "text": text}),
    )
    .await
    {
        // "query is too old" and friends: the tap already
        // happened, retrying only reproduces the error.
        tracing::debug!(error = %e, "telegram answerCallbackQuery failed (ignored)");
    }
}

async fn handle_telegram_callback(
    engine: &Arc<Engine>,
    cfg: &PollerConfig,
    client: &reqwest::Client,
    base: &str,
    callback: &JsonValue,
) {
    let query_id = callback
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let data = callback
        .get("data")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let message = callback.get("message");
    let chat_id = message
        .and_then(|m| m.get("chat"))
        .and_then(|c| c.get("id"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let message_id = message
        .and_then(|m| m.get("message_id"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let Some(action_buttons) = cfg.chats.get(&chat_id) else {
        tracing::warn!(
            chat_id,
            "telegram button tap from unconfigured chat ignored"
        );
        answer_callback(client, base, &cfg.token, query_id, "此按钮不适用于当前聊天").await;
        return;
    };
    let secret = engine.actions_secret();
    // Pre-parse for the keyboard state snapshot + legacy flag;
    // handle_callback verifies again before applying.
    let parsed = match parse_callback(data, secret.as_deref()) {
        Ok(parsed) => parsed,
        Err(e) => {
            tracing::warn!(error = %e, "telegram button callback rejected");
            answer_callback(client, base, &cfg.token, query_id, "按钮已失效").await;
            return;
        }
    };
    let (camera, review_id) = parsed
        .action
        .as_ref()
        .map(|a| (a.camera.clone(), a.review_id.clone()))
        .unwrap_or_default();
    let ctx = CallbackContext {
        action_buttons: action_buttons.clone(),
        state_after: Some(engine.button_state(&camera, &review_id)),
    };
    let outcome = match handle_callback(data, secret.as_deref(), &ctx, engine.as_ref()) {
        Ok(outcome) => outcome,
        Err(e) => {
            tracing::warn!(error = %e, "telegram button callback rejected");
            answer_callback(client, base, &cfg.token, query_id, "按钮已失效").await;
            return;
        }
    };
    if outcome.callback.legacy_unsigned {
        // Go-era unsigned button: applied, but ledger-visible.
        engine.record_system(
            "telegram",
            "legacy unsigned telegram button tap applied (fn1)",
            vec!["actions.legacy_unsigned".to_string()],
        );
    }
    answer_callback(client, base, &cfg.token, query_id, &outcome.toast).await;
    if let Some(markup) = outcome.reply_markup {
        if let Err(e) = telegram_call(
            client,
            base,
            &cfg.token,
            "editMessageReplyMarkup",
            json!({
                "chat_id": chat_id,
                "message_id": message_id,
                "reply_markup": markup,
            }),
        )
        .await
        {
            tracing::debug!(error = %e, "telegram editMessageReplyMarkup failed (ignored)");
        }
    }
    if let Some(action) = &outcome.callback.action {
        if action.kind == ActionKind::Ack {
            engine.sync_ack_copies(&action.review_id).await;
        }
    }
}

#[cfg(test)]
mod poller_identity_tests {
    use super::*;

    fn cfg(chats: &[(i64, &[&str])]) -> PollerConfig {
        PollerConfig {
            key: "k".into(),
            token: "t".into(),
            chats: chats
                .iter()
                .map(|(id, buttons)| (*id, buttons.iter().map(|b| b.to_string()).collect()))
                .collect(),
            proxy: String::new(),
            server: String::new(),
            profiles: vec![0],
        }
    }

    #[test]
    fn button_set_change_changes_identity() {
        let a = cfg(&[(111, &["ack", "silence"])]);
        let b = cfg(&[(111, &["ack"])]);
        let reordered = cfg(&[(111, &["silence", "ack"])]);
        assert_ne!(poller_identity(&a, ""), poller_identity(&b, ""));
        // Keyboard layout follows configured order: reorder restarts.
        assert_ne!(poller_identity(&a, ""), poller_identity(&reordered, ""));
        // Same config, chat insertion order aside: stable identity.
        let two_a = cfg(&[(111, &["ack"]), (222, &["silence"])]);
        let two_b = cfg(&[(222, &["silence"]), (111, &["ack"])]);
        assert_eq!(poller_identity(&two_a, ""), poller_identity(&two_b, ""));
    }
}
