//! R2 engine: MQTT ingest -> minimal judgement -> 7 channels,
//! scheduled summaries, ledger, and the Services implementation
//! behind the API. Orchestration only (SPEC §4.1): judgement is
//! fnp-core, transport is fnp-frigate/fnp-channels.

use fnp_api::{ServiceError, Services};
use fnp_channels::{DeliveryOutcome, DeliveryStatus, Message as ChannelMessage, Profile};
use fnp_core::judge::{self, Decision, LocalNow, ReviewEvent};
use fnp_frigate::mqtt::{self, MqttConfig, MqttEvent, MqttHandle, MqttHealth};
use fnp_store::ledger::{Ledger, LedgerEntry, ScheduleState};
use serde_json::{Map, Value as JsonValue, json};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn eff_str(effective: &JsonValue, path: &[&str]) -> String {
    let mut cur = effective;
    for key in path {
        match cur.get(key) {
            Some(next) => cur = next,
            None => return String::new(),
        }
    }
    cur.as_str().unwrap_or_default().to_string()
}

/// (global, instant, camera_switch) from switch gates. Global is
/// AND over `all`-kind switches; camera None = no row = on.
fn switch_state(gates: &[fnp_core::SwitchGate], camera: &str) -> (bool, bool, Option<bool>) {
    let global = gates
        .iter()
        .filter(|g| g.kind == Some(fnp_core::TargetKind::All))
        .all(|g| g.enabled);
    let camera_switch = gates
        .iter()
        .filter(|g| g.kind == Some(fnp_core::TargetKind::Camera) && g.target_id == camera)
        .map(|g| g.enabled)
        .reduce(|a, b| a && b);
    (global, fnp_core::instant_enabled(gates), camera_switch)
}

fn representative_id(event: &ReviewEvent) -> String {
    event
        .representative()
        .map(|d| d.id.clone())
        .unwrap_or_default()
}

/// Public base URL for links sent to channels. The internal
/// Frigate server address must never leak to Bark/Gotify/webhook
/// receivers (R2 P1-8): without `public_url`, links are empty.
fn public_base(typed: &fnp_config::TypedConfig) -> String {
    typed.frigate.public_url.trim_end_matches('/').to_string()
}

fn public_review_url(event: &ReviewEvent, typed: &fnp_config::TypedConfig) -> String {
    let base = public_base(typed);
    if base.is_empty() {
        String::new()
    } else {
        format!(
            "{base}/review?id={}",
            fnp_frigate::encode_path_segment(&event.review_id)
        )
    }
}

fn public_snapshot_url(event_id: &str, typed: &fnp_config::TypedConfig) -> Option<String> {
    let base = public_base(typed);
    if base.is_empty() || event_id.is_empty() {
        None
    } else {
        Some(format!(
            "{base}/api/events/{}/snapshot.jpg",
            fnp_frigate::encode_path_segment(event_id)
        ))
    }
}

/// Non-reversible fingerprint component for secrets (in-memory
/// only; never logged). FNV-1a over salted bytes + length: enough
/// to detect a password change without storing the password.
fn secret_fingerprint(secret: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in b"fnp-mqtt-fp".iter().chain(secret.as_bytes()) {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}:{}", secret.len())
}

fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let hostport = rest.split('/').next().unwrap_or_default();
    let hostport = hostport.rsplit('@').next().unwrap_or_default();
    if let Some(rest) = hostport.strip_prefix('[') {
        return rest.split(']').next().unwrap_or_default().to_lowercase();
    }
    hostport
        .split(':')
        .next()
        .unwrap_or_default()
        .to_lowercase()
}

/// Whether stored MQTT credentials may be sent to a probe hint
/// host: only when it matches the configured MQTT host or the
/// Frigate host the user configured. A hint from a Frigate server
/// response must not redirect stored credentials to an arbitrary
/// internal host (R2 P1-7).
pub fn mqtt_credentials_allowed(
    hint_host: &str,
    configured_mqtt_host: &str,
    frigate_server: &str,
) -> bool {
    let hint = hint_host.trim().to_lowercase();
    if hint.is_empty() {
        return false;
    }
    (!configured_mqtt_host.is_empty() && hint == configured_mqtt_host.trim().to_lowercase())
        || hint == host_of(frigate_server)
}

pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Local wall clock for scheduling/quiet windows. `TZ` as an IANA
/// name wins; otherwise the host local zone.
/// Resolve TZ: IANA name, `:IANA` form, or POSIX fixed offset
/// (`CST-8` means UTC+8 in POSIX sign convention). Invalid TZ is
/// reported via `timezone_warning()` instead of silently falling
/// back to a possibly-UTC Local in scratch images (R2 P2).
enum TzChoice {
    Iana(chrono_tz::Tz),
    Fixed(chrono::FixedOffset),
    Local,
}

fn tz_choice() -> TzChoice {
    let Ok(raw) = std::env::var("TZ") else {
        return TzChoice::Local;
    };
    let name = raw.trim().trim_start_matches(':');
    if name.is_empty() {
        return TzChoice::Local;
    }
    if let Ok(tz) = name.parse::<chrono_tz::Tz>() {
        return TzChoice::Iana(tz);
    }
    // POSIX TZ: std offset, offset is added to local to get UTC,
    // so CST-8 = UTC+8, EST5 = UTC-5.
    let digits_start = name.find(|c: char| c.is_ascii_digit() || c == '-' || c == '+');
    if let Some(idx) = digits_start {
        let offset_str = &name[idx..];
        let offset_str = offset_str
            .split(|c: char| c.is_ascii_alphabetic() || c == ',')
            .next()
            .unwrap_or_default();
        let mut parts = offset_str.split(':');
        if let Some(hours) = parts.next().and_then(|h| h.parse::<i32>().ok()) {
            let minutes = parts
                .next()
                .and_then(|m| m.parse::<i32>().ok())
                .unwrap_or(0);
            let total = -(hours * 3600 + minutes * 60 * hours.signum());
            if let Some(fixed) = chrono::FixedOffset::east_opt(total) {
                return TzChoice::Fixed(fixed);
            }
        }
    }
    TzChoice::Local
}

pub fn timezone_warning() -> Option<String> {
    let raw = std::env::var("TZ").ok()?;
    let name = raw.trim().trim_start_matches(':');
    if name.is_empty() || name.parse::<chrono_tz::Tz>().is_ok() {
        return None;
    }
    match tz_choice() {
        TzChoice::Fixed(_) => None,
        _ => Some(format!(
            "TZ={raw:?} is not a recognised IANA/POSIX timezone; using host local time, scheduled summaries may be offset"
        )),
    }
}

/// Server timezone as the simple UI must name it (MAPPING §2.6:
/// scheduled times follow the server system timezone, not the
/// browser's). `label` is an IANA name when TZ provides one,
/// otherwise the current UTC offset of the host local zone.
pub fn server_timezone() -> JsonValue {
    let now = now_unix();
    let local = local_now(now);
    let _ = local;
    match tz_choice() {
        TzChoice::Iana(tz) => json!({"label": tz.name(), "source": "tz_env"}),
        TzChoice::Fixed(offset) => {
            json!({"label": format!("UTC{offset}"), "source": "tz_env"})
        }
        TzChoice::Local => {
            use chrono::Offset;
            let offset = chrono::Local::now().offset().fix();
            json!({"label": format!("UTC{offset}"), "source": "host_local"})
        }
    }
}

pub fn local_now(unix: i64) -> LocalNow {
    use chrono::{Datelike, TimeZone, Timelike};
    let dt = chrono::DateTime::from_timestamp(unix, 0).unwrap_or_else(chrono::Utc::now);
    let (date_days, weekday, minute) = match tz_choice() {
        TzChoice::Iana(tz) => {
            let local = tz.from_utc_datetime(&dt.naive_utc());
            (
                local.date_naive().num_days_from_ce() as i64,
                local.weekday().number_from_monday() as i64,
                (local.hour() * 60 + local.minute()) as i64,
            )
        }
        TzChoice::Fixed(offset) => {
            let local = dt.with_timezone(&offset);
            (
                local.date_naive().num_days_from_ce() as i64,
                local.weekday().number_from_monday() as i64,
                (local.hour() * 60 + local.minute()) as i64,
            )
        }
        TzChoice::Local => {
            let local = dt.with_timezone(&chrono::Local);
            (
                local.date_naive().num_days_from_ce() as i64,
                local.weekday().number_from_monday() as i64,
                (local.hour() * 60 + local.minute()) as i64,
            )
        }
    };
    LocalNow {
        date_days,
        weekday,
        minute_of_day: minute,
        unix,
    }
}

pub fn formatted_time(unix: i64) -> String {
    let dt = chrono::DateTime::from_timestamp(unix, 0).unwrap_or_else(chrono::Utc::now);
    match tz_choice() {
        TzChoice::Iana(tz) => dt
            .with_timezone(&tz)
            .format("%Y-%m-%d %H:%M:%S %z %Z")
            .to_string(),
        TzChoice::Fixed(offset) => dt
            .with_timezone(&offset)
            .format("%Y-%m-%d %H:%M:%S %z %Z")
            .to_string(),
        TzChoice::Local => dt
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M:%S %z %Z")
            .to_string(),
    }
}

#[derive(Default)]
struct ChannelHealth {
    last_status: String,
    last_at: i64,
    last_code: Option<String>,
    last_message: Option<String>,
    /// Auth circuit breaker (R2 P1-12): after an auth failure,
    /// the same unchanged profile is not retried on every event.
    auth_failed_at: i64,
    auth_profile_fingerprint: String,
}

struct MqttSlot {
    handle: Option<MqttHandle>,
    health: Arc<Mutex<MqttHealth>>,
    fingerprint: String,
}

pub struct Engine {
    pub config: Arc<Mutex<fnp_config::ConfigDoc>>,
    pub switches: Arc<Mutex<fnp_store::SwitchesDoc>>,
    pub ledger: Arc<Mutex<Ledger>>,
    schedule: Arc<Mutex<ScheduleState>>,
    #[allow(dead_code)] // kept for diagnostics; not exposed in status
    data_dir: PathBuf,
    started_at: i64,
    default_mode: &'static str,
    mqtt: Mutex<MqttSlot>,
    channel_health: Mutex<HashMap<String, ChannelHealth>>,
    cameras_cache: Mutex<Option<(i64, Vec<fnp_frigate::CameraInfo>)>>,
    signal_counts: Mutex<HashMap<String, u64>>,
    /// In-flight review/genai claim keys: atomic dedupe before any
    /// await (snapshot/dispatch), so concurrent new+update cannot
    /// double-send (R2 P0-3).
    in_flight: Mutex<HashSet<String>>,
    /// Bounded review processing concurrency (R2 P1-12).
    review_semaphore: Arc<tokio::sync::Semaphore>,
    frigate_major_version: Mutex<Option<i64>>,
    /// Test hooks (mock ports / fast snapshot retry).
    pub telegram_api_base: Mutex<Option<String>>,
    pub snapshot_retry_interval: Mutex<Duration>,
    self_ref: Mutex<Option<Weak<Engine>>>,
}

impl Engine {
    pub fn new(
        config: Arc<Mutex<fnp_config::ConfigDoc>>,
        switches: Arc<Mutex<fnp_store::SwitchesDoc>>,
        data_dir: PathBuf,
        default_mode: &'static str,
    ) -> Result<Arc<Self>, String> {
        let retention = lock(&config).typed().general.ledger_retention as usize;
        let ledger_path = data_dir.join("history.jsonl");
        let ledger = Ledger::load_file(ledger_path.clone(), retention)
            .map_err(|e| format!("loading ledger {}: {e}", ledger_path.display()))?;
        if ledger.skipped_lines > 0 {
            tracing::warn!(
                skipped = ledger.skipped_lines,
                "ledger has corrupt lines (kept, skipped on read)"
            );
        }
        let schedule_path = data_dir.join("scheduled_state.json");
        let schedule = ScheduleState::load_file(schedule_path.clone());
        Ok(Arc::new(Self {
            config,
            switches,
            ledger: Arc::new(Mutex::new(ledger)),
            schedule: Arc::new(Mutex::new(schedule)),
            data_dir,
            started_at: now_unix(),
            default_mode,
            mqtt: Mutex::new(MqttSlot {
                handle: None,
                health: Arc::new(Mutex::new(MqttHealth::default())),
                fingerprint: String::new(),
            }),
            channel_health: Mutex::new(HashMap::new()),
            cameras_cache: Mutex::new(None),
            signal_counts: Mutex::new(HashMap::new()),
            in_flight: Mutex::new(HashSet::new()),
            review_semaphore: Arc::new(tokio::sync::Semaphore::new(8)),
            frigate_major_version: Mutex::new(None),
            telegram_api_base: Mutex::new(None),
            snapshot_retry_interval: Mutex::new(Duration::from_secs(2)),
            self_ref: Mutex::new(None),
        }))
    }

    fn snapshot_interval(&self) -> Duration {
        *lock(&self.snapshot_retry_interval)
    }

    fn typed(&self) -> fnp_config::TypedConfig {
        lock(&self.config).typed()
    }

    fn effective(&self) -> JsonValue {
        lock(&self.config).effective.clone()
    }

    fn frigate_config(&self) -> fnp_frigate::FrigateConfig {
        let typed = self.typed();
        let effective = self.effective();
        fnp_frigate::FrigateConfig {
            server: typed.frigate.server.clone(),
            username: typed.frigate.username.clone(),
            password: eff_str(&effective, &["frigate", "password"]),
            ignoressl: typed.frigate.ignoressl,
            headers: typed.frigate.headers.clone(),
            timeout: Duration::from_secs(10),
        }
    }

    fn frigate_client(&self) -> Result<fnp_frigate::FrigateClient, fnp_core::failure::Failure> {
        fnp_frigate::FrigateClient::new(self.frigate_config())
    }

    fn mqtt_config(&self) -> Option<MqttConfig> {
        let typed = self.typed();
        if !typed.frigate.mqtt_enabled || typed.frigate.mqtt_server.is_empty() {
            return None;
        }
        Some(MqttConfig {
            host: typed.frigate.mqtt_server.clone(),
            port: typed.frigate.mqtt_port,
            username: typed.frigate.mqtt_username.clone(),
            password: eff_str(&self.effective(), &["frigate", "mqtt", "password"]),
            topic_prefix: typed.frigate.mqtt_topic_prefix.clone(),
            controls_prefix: typed.controls_topic_prefix.clone(),
            controls_enabled: typed.controls_mqtt_enabled,
            client_id: typed.frigate.mqtt_clientid.clone(),
            ..MqttConfig::default()
        })
    }

    fn retained_state(&self) -> Vec<(String, Vec<u8>)> {
        let typed = self.typed();
        if !typed.controls_mqtt_enabled {
            return Vec::new();
        }
        let prefix = typed.controls_topic_prefix.clone();
        let prefix = prefix.as_str();
        let mut out = vec![(format!("{prefix}/available"), b"online".to_vec())];
        let switches = lock(&self.switches);
        for row in switches.gates() {
            out.push((
                format!("{prefix}/switch/{}/state", row.slug),
                if row.enabled {
                    b"ON".to_vec()
                } else {
                    b"OFF".to_vec()
                },
            ));
        }
        let _ = typed;
        out
    }

    /// Start background work: MQTT adapter + event loop + scheduler.
    pub fn start(self: &Arc<Self>) {
        *lock(&self.self_ref) = Some(Arc::downgrade(self));
        self.restart_mqtt_if_needed(true);
        let engine = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(15));
            loop {
                ticker.tick().await;
                engine.restart_mqtt_if_needed(false);
                engine.scheduler_tick(now_unix()).await;
            }
        });
    }

    fn restart_mqtt_if_needed(self: &Arc<Self>, force: bool) {
        let config = self.mqtt_config();
        let fingerprint = match &config {
            // Password participates as a hash: changing a wrong
            // password to the right one must restart the adapter
            // (R2 P1-3). Controls/clientid/keepalive included too.
            Some(c) => format!(
                "{}:{}:{}:{}:{}:{}:{}:{}:{}",
                c.host,
                c.port,
                c.username,
                secret_fingerprint(&c.password),
                c.topic_prefix,
                c.client_id,
                c.controls_prefix,
                c.controls_enabled,
                c.keepalive_secs
            ),
            None => String::new(),
        };
        let mut slot = lock(&self.mqtt);
        if !force && slot.fingerprint == fingerprint && slot.handle.is_some() {
            return;
        }
        if let Some(handle) = slot.handle.take() {
            handle.abort();
        }
        slot.fingerprint = fingerprint;
        let Some(config) = config else {
            slot.health = Arc::new(Mutex::new(MqttHealth::default()));
            tracing::info!("MQTT not configured (enabled=false or no server); ingest idle");
            return;
        };
        let (tx, mut rx) = tokio::sync::mpsc::channel::<MqttEvent>(256);
        let handle = mqtt::spawn(config, self.retained_state(), tx);
        slot.health = handle.health.clone();
        slot.handle = Some(handle);
        drop(slot);
        let engine = self.clone();
        tokio::spawn(async move {
            while let Some(event) = rx.recv().await {
                engine.on_mqtt_event(event).await;
            }
        });
    }

    async fn on_mqtt_event(self: &Arc<Self>, event: MqttEvent) {
        match event {
            MqttEvent::Connected { reconnects } => {
                tracing::info!(reconnects, "MQTT connected, subscriptions restored");
            }
            MqttEvent::Disconnected { failure } => {
                tracing::warn!(code = %failure.code, message = %failure.message, "MQTT disconnected");
            }
            MqttEvent::AuthFailed { failure } => {
                tracing::error!(
                    code = %failure.code,
                    message = %failure.message,
                    "MQTT auth failed; retry stopped until config changes"
                );
            }
            MqttEvent::Message { topic, payload } => {
                let prefix = self
                    .mqtt_config()
                    .map(|c| c.topic_prefix)
                    .unwrap_or_else(|| "frigate".to_string());
                match fnp_frigate::reviews::classify_topic(&prefix, &topic, &payload) {
                    Ok(fnp_frigate::reviews::MqttMessage::Review(event)) => {
                        let engine = self.clone();
                        tokio::spawn(async move {
                            // Bounded concurrency; excess reviews
                            // queue here instead of unbounded
                            // snapshot/dispatch tasks (P1-12).
                            let _permit = engine.review_semaphore.clone().acquire_owned().await;
                            engine.handle_review(*event).await;
                        });
                    }
                    Ok(fnp_frigate::reviews::MqttMessage::Signal {
                        topic: signal_topic,
                        ..
                    }) => {
                        let mut counts = lock(&self.signal_counts);
                        *counts.entry(signal_topic).or_insert(0) += 1;
                    }
                    Ok(fnp_frigate::reviews::MqttMessage::Other { .. }) => {
                        let controls_prefix = self.typed().controls_topic_prefix;
                        if let Some(rest) = topic
                            .strip_prefix(&controls_prefix)
                            .and_then(|r| r.strip_prefix("/switch/"))
                        {
                            if let Some(slug) = rest.strip_suffix("/set") {
                                let enabled = matches!(
                                    String::from_utf8_lossy(&payload)
                                        .trim()
                                        .to_ascii_lowercase()
                                        .as_str(),
                                    "on" | "true" | "1"
                                );
                                self.apply_switch_from_mqtt(slug, enabled);
                            }
                        }
                    }
                    Err(failure) => {
                        tracing::warn!(
                            topic = %topic,
                            code = %failure.code,
                            message = %failure.message,
                            "MQTT payload parse failed (config class, connection kept)"
                        );
                        // Ledger-visible, but kind=system so it
                        // never pollutes summary counts (P1-11).
                        let mut entry = LedgerEntry {
                            ts: now_unix(),
                            kind: "system".to_string(),
                            decision: "suppressed".to_string(),
                            reason_code: Some("malformed_review".to_string()),
                            title: "malformed Frigate payload discarded".to_string(),
                            detail: failure.message.clone(),
                            source: "mqtt".to_string(),
                            ..LedgerEntry::default()
                        };
                        entry.extra.insert("malformed".into(), json!(true));
                        entry.extra.insert("topic".into(), json!(topic));
                        self.record(entry);
                    }
                }
            }
        }
    }

    fn apply_switch_from_mqtt(self: &Arc<Self>, slug: &str, enabled: bool) {
        let mut switches = lock(&self.switches);
        let mut work = switches.clone();
        match work.set_enabled(slug, enabled, &fnp_store::now_rfc3339()) {
            Ok(()) => {
                if let Err(e) = work.save() {
                    tracing::warn!(error = %e, "MQTT switch save failed");
                    return;
                }
                *switches = work;
                drop(switches);
                self.record_system(
                    "mqtt",
                    &format!(
                        "switch {slug} {}",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                    vec![format!("controls.switches.{slug}")],
                );
                self.switches_changed();
            }
            Err(e) => {
                tracing::warn!(slug, error = %e, "MQTT switch command rejected");
            }
        }
    }

    fn judge_config(&self, event: &ReviewEvent) -> judge::JudgeConfig {
        let typed = self.typed();
        let switches = lock(&self.switches);
        let gates = switches.gates();
        let (global, instant, camera) = switch_state(&gates, &event.camera);
        let global_off_detail = gates
            .iter()
            .find(|g| g.kind == Some(fnp_core::TargetKind::All) && !g.enabled)
            .map(|g| {
                if g.slug == "global" {
                    "global switch is off".to_string()
                } else {
                    format!("custom all-notifications switch {:?} is off", g.slug)
                }
            })
            .unwrap_or_default();
        judge::JudgeConfig {
            global_off_detail,
            cameras_exclude: typed.cameras_exclude.clone(),
            labels_allow: typed.labels_allow.clone(),
            labels_block: typed.labels_block.clone(),
            labels_min_score: typed.labels_min_score,
            nosnap_drop: typed.general.nosnap == "drop",
            audio_only_drop: typed.general.audio_only == "drop",
            notify_detections: typed.general.notify_detections,
            global_enabled: global,
            instant_enabled: instant,
            camera_switch_enabled: camera,
        }
    }

    fn profiles(&self) -> Vec<Profile> {
        fnp_channels::profiles_from_effective(&self.effective())
    }

    fn send_options(&self) -> fnp_channels::SendOptions {
        let typed = self.typed();
        fnp_channels::SendOptions {
            timeout: Duration::from_secs(10),
            delivery_retry_enabled: typed.general.delivery_retry_enabled,
            global_proxy: typed.general.proxy_url.clone(),
            global_no_proxy: typed.general.proxy_no_proxy.clone(),
            telegram_api_base: lock(&self.telegram_api_base).clone().unwrap_or_default(),
            ..fnp_channels::SendOptions::default()
        }
    }

    fn record(&self, entry: LedgerEntry) -> Option<String> {
        match lock(&self.ledger).append(entry) {
            Ok(id) => Some(id),
            Err(e) => {
                tracing::error!(error = %e, "ledger append failed");
                None
            }
        }
    }

    fn note_channel_health(&self, outcome: &DeliveryOutcome) {
        let mut map = lock(&self.channel_health);
        let entry = map
            .entry(format!("{}#{}", outcome.provider, outcome.index))
            .or_default();
        entry.last_status = match outcome.status {
            DeliveryStatus::Sent => "sent",
            DeliveryStatus::Failed => "failed",
            DeliveryStatus::Skipped => "skipped",
            DeliveryStatus::UnsupportedM1 => "unsupported_m1",
        }
        .to_string();
        entry.last_at = now_unix();
        entry.last_code = outcome.failure.as_ref().map(|f| f.code.clone());
        entry.last_message = outcome
            .failure
            .as_ref()
            .map(|f| f.message.clone())
            .or_else(|| {
                if outcome.detail.is_empty() {
                    None
                } else {
                    Some(outcome.detail.clone())
                }
            });
    }
}

/// Result of dispatching to all profiles, including WHY every
/// profile was skipped when none was eligible — so
/// why_not_pushed can distinguish per-profile quiet / channel
/// switch from "no channel available" (R2 P1-5).
pub struct DispatchOutcome {
    pub deliveries: Vec<JsonValue>,
    pub any_sent: bool,
    pub any_failed: bool,
    pub any_eligible: bool,
    pub template_failed: bool,
    /// (reason_code, detail) per skipped profile.
    pub skipped: Vec<(String, String)>,
    pub enabled_profiles: usize,
}

impl DispatchOutcome {
    pub fn decision(&self) -> &'static str {
        if self.any_sent && self.any_failed {
            "partial"
        } else if self.any_sent {
            "sent"
        } else if self.any_eligible {
            "failed"
        } else {
            "suppressed"
        }
    }
    pub fn reason_code(&self) -> Option<String> {
        match self.decision() {
            "failed" => Some("provider_failed".to_string()),
            "suppressed" => {
                // All skipped for the same class of reason: name
                // that source, not a generic no_eligible_provider.
                if !self.skipped.is_empty()
                    && self
                        .skipped
                        .iter()
                        .all(|(code, _)| code == "provider_filter")
                {
                    Some("provider_filter".to_string())
                } else if !self.skipped.is_empty()
                    && self
                        .skipped
                        .iter()
                        .all(|(code, _)| code == "channel_switch_off")
                {
                    Some("channel_switch_off".to_string())
                } else if let Some((code, _)) = self.skipped.first() {
                    Some(code.clone())
                } else {
                    Some("no_eligible_provider".to_string())
                }
            }
            _ => None,
        }
    }
    pub fn detail(&self) -> String {
        if self.decision() == "suppressed" {
            if self.skipped.is_empty() {
                return "no enabled eligible channel".to_string();
            }
            return self
                .skipped
                .iter()
                .map(|(_, d)| d.clone())
                .collect::<Vec<_>>()
                .join("; ");
        }
        String::new()
    }
}

impl Engine {
    /// Change notification full chain: dedupe -> judge -> snapshot
    /// (late-ready retry) -> eligible channels -> ledger.
    pub async fn handle_review(&self, mut event: ReviewEvent) {
        let now = now_unix();
        // Malformed direct calls (parse layer normally rejects):
        // config-class discard, system row, never counted.
        if event.review_id.is_empty()
            || event.camera.is_empty()
            || !matches!(event.severity.as_str(), "alert" | "detection")
        {
            let mut entry = LedgerEntry {
                ts: now,
                kind: "system".to_string(),
                decision: "suppressed".to_string(),
                reason_code: Some("malformed_review".to_string()),
                title: "malformed review discarded".to_string(),
                detail: format!(
                    "missing/invalid id/camera/severity (id={:?} camera={:?} severity={:?})",
                    event.review_id, event.camera, event.severity
                ),
                source: "mqtt".to_string(),
                ..LedgerEntry::default()
            };
            entry.extra.insert("malformed".into(), json!(true));
            self.record(entry);
            return;
        }
        if event.message_type == "genai" {
            self.handle_genai(&event, now).await;
            return;
        }
        // Atomic claim BEFORE any await: concurrent new+update /
        // QoS redelivery / retained replay for the same review
        // cannot both pass dedupe (R2 P0-3).
        let claim_key = format!("alert:{}", event.review_id);
        {
            let mut in_flight = lock(&self.in_flight);
            if !in_flight.insert(claim_key.clone()) {
                return;
            }
        }
        struct Claim<'a> {
            engine: &'a Engine,
            key: String,
        }
        impl Drop for Claim<'_> {
            fn drop(&mut self) {
                lock(&self.engine.in_flight).remove(&self.key);
            }
        }
        let _claim = Claim {
            engine: self,
            key: claim_key,
        };
        // Ledger dedupe: one alert per review, with two explicit
        // reprocess exceptions: detection->alert upgrade, and an
        // update that adds a label the suppressed original lacked
        // (R2 P1-11: first label-filtered, update adds person).
        {
            let prevs = lock(&self.ledger).review_alerts(&event.review_id);
            if let Some(prev) = prevs.last() {
                let prev_reason = prev.get("reason_code").and_then(|v| v.as_str());
                let prev_decision = prev.get("decision").and_then(|v| v.as_str());
                let upgrade = prev_reason == Some("detection_only") && event.severity == "alert";
                let prev_labels: Vec<String> = prev
                    .get("labels")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let new_label = event.labels().iter().any(|l| !prev_labels.contains(l));
                let reprocess = prev_decision == Some("suppressed")
                    && prev_reason != Some("detection_only")
                    && new_label
                    && matches!(event.message_type.as_str(), "update" | "end");
                if !upgrade && !reprocess {
                    return;
                }
            }
        }
        // Enrich score/media from Frigate API: real reviews
        // payloads carry only detection ids + objects (P0-2).
        let enrich_note = self.enrich_event(&mut event).await;
        let cfg = self.judge_config(&event);
        let decision = judge::judge_instant(&event, &cfg);
        let labels = event.labels();
        let mut entry = LedgerEntry {
            ts: now,
            kind: "alert".to_string(),
            camera: event.camera.clone(),
            label: labels
                .first()
                .cloned()
                .unwrap_or_else(|| event.audio.first().cloned().unwrap_or_default()),
            labels: labels.clone(),
            review_id: event.review_id.clone(),
            event_id: representative_id(&event),
            title: format!(
                "{} \u{b7} {}",
                event.camera,
                if labels.is_empty() {
                    event.audio.join(", ")
                } else {
                    labels.join(", ")
                }
            ),
            gates: serde_json::to_value(&decision.gates).unwrap_or_else(|_| json!([])),
            source: "mqtt".to_string(),
            ..LedgerEntry::default()
        };
        if let Some(note) = &enrich_note {
            entry.extra.insert("enrichment".into(), json!(note));
        }
        if !decision.send {
            entry.decision = "suppressed".to_string();
            entry.reason_code = decision.reason_code.clone();
            entry.detail = decision.detail.clone();
            self.record(entry);
            return;
        }
        // Ledger FIRST (held placeholder), then dispatch, then
        // finalize the same row. A crash mid-dispatch leaves a
        // held row (dedupe + counting survive) instead of a sent
        // alert with no ledger (R2 P1-9). If the placeholder
        // cannot be written, do not send unrecorded.
        entry.decision = "held".to_string();
        entry.detail = "dispatch in progress".to_string();
        let placeholder_id = match lock(&self.ledger).append(entry.clone()) {
            Ok(id) => id,
            Err(e) => {
                tracing::error!(error = %e, "ledger placeholder append failed; alert not sent unrecorded");
                return;
            }
        };
        entry.id = placeholder_id.clone();
        let typed = self.typed();
        let (snapshot, snapshot_url, snapshot_note) = if typed.general.attach_snapshot {
            self.fetch_snapshot(&event).await
        } else {
            (None, None, None)
        };
        let message = self.build_alert_message(&event, snapshot, snapshot_url);
        let outcome = self.dispatch(&message, &event.camera, &labels).await;
        entry.deliveries = json!(outcome.deliveries);
        entry.decision = outcome.decision().to_string();
        entry.reason_code = outcome.reason_code();
        entry.detail = outcome.detail();
        if outcome.template_failed {
            entry.extra.insert("template_failed".into(), json!(true));
            if matches!(entry.decision.as_str(), "sent" | "partial") {
                entry.reason_code = Some("template_render_failed".to_string());
            }
            entry.detail = if entry.detail.is_empty() {
                "message template render failed; fallback text sent".to_string()
            } else {
                format!(
                    "{}; template render failed, fallback text sent",
                    entry.detail
                )
            };
        }
        if let Some(note) = snapshot_note {
            entry.detail = if entry.detail.is_empty() {
                note
            } else {
                format!("{}; {note}", entry.detail)
            };
        }
        if let Err(e) = lock(&self.ledger).update(&placeholder_id, &entry) {
            tracing::error!(error = %e, "ledger finalize failed; held placeholder remains");
        }
    }

    /// Fill detection score/media via `/api/events/{id}` for
    /// detections the reviews payload left unknown. Returns a
    /// ledger note when enrichment was needed but unavailable;
    /// judgement then fails closed on min_score/nosnap instead of
    /// silently passing (P0-2).
    async fn enrich_event(&self, event: &mut ReviewEvent) -> Option<String> {
        let needs: Vec<usize> = event
            .detections
            .iter()
            .enumerate()
            .filter(|(_, d)| !d.id.is_empty() && (d.score.is_none() || !d.media_known))
            .map(|(i, _)| i)
            .take(8)
            .collect();
        if needs.is_empty() {
            return None;
        }
        if self.typed().frigate.server.is_empty() {
            return Some(
                "score/media unknown: no Frigate server configured for event enrichment"
                    .to_string(),
            );
        }
        let client = match self.frigate_client() {
            Ok(c) => c,
            Err(f) => {
                return Some(format!(
                    "score/media unknown: enrichment client error: {}",
                    f.message
                ));
            }
        };
        let mut failures: Vec<String> = Vec::new();
        for idx in needs {
            let id = event.detections[idx].id.clone();
            match client.event(&id).await {
                Ok(detail) => {
                    fnp_frigate::apply_event_detail(&mut event.detections[idx], &detail);
                }
                Err(f) => failures.push(format!("{id}: {}", f.code)),
            }
        }
        if failures.is_empty() {
            None
        } else {
            Some(format!(
                "score/media enrichment failed for {}",
                failures.join(", ")
            ))
        }
    }

    async fn fetch_snapshot(
        &self,
        event: &ReviewEvent,
    ) -> (Option<Vec<u8>>, Option<String>, Option<String>) {
        let event_id = representative_id(event);
        if event_id.is_empty() {
            return (None, None, Some("no detection id for snapshot".to_string()));
        };
        let typed = self.typed();
        let mut query_parts: Vec<&str> = Vec::new();
        if typed.general.snap_bbox {
            query_parts.push("bbox=1");
        }
        if typed.general.snap_timestamp {
            query_parts.push("timestamp=1");
        }
        if typed.general.snap_crop {
            query_parts.push("crop=1");
        }
        if typed.general.snap_hires {
            query_parts.push("hires=1");
        }
        let query = query_parts.join("&");
        // Only the public URL may leave the box; on fetch failure
        // no URL at all (a broken/internal image link is worse
        // than none) (R2 P1-8).
        let url = public_snapshot_url(&event_id, &typed);
        let retries = typed.general.max_snap_retry.clamp(0, 30) as u32;
        match self.frigate_client() {
            Ok(client) => {
                match client
                    .snapshot(&event_id, &query, retries, self.snapshot_interval())
                    .await
                {
                    Ok(bytes) => (Some(bytes), url, None),
                    Err(f) => (
                        None,
                        None,
                        Some(format!("snapshot unavailable ({}): {}", f.code, f.message)),
                    ),
                }
            }
            Err(f) => (
                None,
                None,
                Some(format!("snapshot client error: {}", f.message)),
            ),
        }
    }

    fn build_alert_message(
        &self,
        event: &ReviewEvent,
        snapshot: Option<Vec<u8>>,
        snapshot_url: Option<String>,
    ) -> ChannelMessage {
        let typed = self.typed();
        let labels = event.labels();
        let zh = typed.general.language.starts_with("zh");
        let body = if zh {
            format!(
                "{} 检测到 {}，{}",
                event.camera,
                labels.join("、"),
                formatted_time(event.start_time as i64)
            )
        } else {
            format!(
                "{} detected {} at {}",
                event.camera,
                labels.join(", "),
                formatted_time(event.start_time as i64)
            )
        };
        ChannelMessage {
            title: format!("{} · {}", event.camera, labels.join(", ")),
            body,
            snapshot,
            snapshot_url,
            link_url: public_review_url(event, &typed),
            review_id: event.review_id.clone(),
            event_id: representative_id(event),
            camera: event.camera.clone(),
            labels: labels.clone(),
            is_test: false,
            template_context: Some(template_context(
                event,
                &typed,
                *lock(&self.frigate_major_version),
            )),
            general_title: typed.general.title.clone(),
            language: typed.general.language.clone(),
            attach_snapshot: typed.general.attach_snapshot,
            priority: None,
            webhook_extra: json!({
                "severity": event.severity,
                "zones": event.zones,
                "start_time": event.start_time,
                "end_time": event.end_time,
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        }
    }

    /// Send to every enabled profile, applying channel switch,
    /// per-profile filters and the unsupported-channel rule.
    /// Returns (deliveries, any_sent, any_failed, any_eligible).
    async fn dispatch(
        &self,
        message: &ChannelMessage,
        camera: &str,
        labels: &[String],
    ) -> DispatchOutcome {
        let minute = local_now(now_unix()).minute_of_day;
        let gates = lock(&self.switches).gates().to_vec();
        let opts = self.send_options();
        let profiles: Vec<Profile> = self.profiles().into_iter().filter(|p| p.enabled).collect();
        let enabled_profiles = profiles.len();
        // Classify first, then send eligible profiles in parallel:
        // one slow channel (timeout x retries) must not block the
        // others or the ledger finalize (R2 P1-12).
        let mut slots: Vec<Option<DeliveryOutcome>> = Vec::new();
        let mut skipped: Vec<(String, String)> = Vec::new();
        let mut join_set = tokio::task::JoinSet::new();
        for (idx, profile) in profiles.iter().enumerate() {
            slots.push(None);
            if !fnp_core::channel_enabled(&gates, &profile.provider, profile.index) {
                let detail = "channel_switch_off: channel switch is off".to_string();
                skipped.push(("channel_switch_off".into(), detail.clone()));
                slots[idx] = Some(DeliveryOutcome::skipped(profile, detail));
                continue;
            }
            if let Some(detail) = profile.filters().exclusion(camera, labels, minute) {
                // Keep the quiet marker so reason_source can tell
                // per-profile quiet from other provider filters.
                let full = format!("provider_filter: {detail}");
                skipped.push(("provider_filter".into(), full.clone()));
                slots[idx] = Some(DeliveryOutcome::skipped(profile, full));
                continue;
            }
            // Auth circuit breaker: same unchanged profile that
            // just auth-failed is not retried every event.
            let fingerprint =
                secret_fingerprint(&serde_json::to_string(&profile.fields).unwrap_or_default());
            let circuit_open = {
                let map = lock(&self.channel_health);
                map.get(&profile.key()).is_some_and(|h| {
                    h.auth_failed_at > 0
                        && now_unix() - h.auth_failed_at < 600
                        && h.auth_profile_fingerprint == fingerprint
                })
            };
            if circuit_open {
                let detail = "provider_failed: auth circuit open (recent auth failure, profile unchanged; fix credentials or use channel test)".to_string();
                skipped.push(("provider_failed".into(), detail.clone()));
                slots[idx] = Some(DeliveryOutcome::skipped(profile, detail));
                continue;
            }
            let profile = profile.clone();
            let message = message.clone();
            let opts = opts.clone();
            join_set.spawn(async move {
                let outcome = fnp_channels::send(&profile, &message, &opts).await;
                (idx, outcome)
            });
        }
        while let Some(joined) = join_set.join_next().await {
            if let Ok((idx, outcome)) = joined {
                slots[idx] = Some(outcome);
            }
        }
        let mut outcome = DispatchOutcome {
            deliveries: Vec::new(),
            any_sent: false,
            any_failed: false,
            any_eligible: false,
            template_failed: false,
            skipped,
            enabled_profiles,
        };
        for (idx, slot) in slots.into_iter().enumerate() {
            let Some(delivery) = slot else { continue };
            match delivery.status {
                DeliveryStatus::Sent => {
                    outcome.any_sent = true;
                    outcome.any_eligible = true;
                }
                DeliveryStatus::Failed => {
                    outcome.any_failed = true;
                    outcome.any_eligible = true;
                }
                DeliveryStatus::UnsupportedM1 => {
                    outcome.any_eligible = true;
                }
                DeliveryStatus::Skipped => {}
            }
            if delivery.template_failed {
                outcome.template_failed = true;
            }
            self.note_channel_health(&delivery);
            // Record auth failures for the circuit breaker.
            if delivery.status == DeliveryStatus::Failed
                && delivery.failure.as_ref().is_some_and(|f| {
                    matches!(f.http_status, Some(401) | Some(403))
                        || f.code == "auth"
                        || f.code == "smtp_535"
                })
            {
                let profile = &profiles[idx];
                let mut map = lock(&self.channel_health);
                if let Some(h) = map.get_mut(&profile.key()) {
                    h.auth_failed_at = now_unix();
                    h.auth_profile_fingerprint = secret_fingerprint(
                        &serde_json::to_string(&profile.fields).unwrap_or_default(),
                    );
                }
            }
            outcome.deliveries.push(delivery.to_json());
        }
        outcome
    }

    async fn handle_genai(&self, event: &ReviewEvent, now: i64) {
        let genai = event.genai.clone().unwrap_or_default();
        let fingerprint = secret_fingerprint(&format!(
            "{}|{}|{}|{}",
            genai.title, genai.summary, genai.threat_level, genai.confidence
        ));
        // Dedupe: same review + same GenAI content sends once,
        // in-flight claim + ledger fingerprint (R2 P1-6).
        let claim_key = format!("genai:{}:{fingerprint}", event.review_id);
        {
            let mut in_flight = lock(&self.in_flight);
            if !in_flight.insert(claim_key.clone()) {
                return;
            }
        }
        struct Claim<'a> {
            engine: &'a Engine,
            key: String,
        }
        impl Drop for Claim<'_> {
            fn drop(&mut self) {
                lock(&self.engine.in_flight).remove(&self.key);
            }
        }
        let _claim = Claim {
            engine: self,
            key: claim_key,
        };
        if lock(&self.ledger)
            .genai_entry(&event.review_id, &fingerprint)
            .is_some()
        {
            return;
        }
        let parent = {
            let ledger = lock(&self.ledger);
            ledger.review_alert(&event.review_id).map(|e| {
                (
                    e.get("id")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    e.get("decision")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                )
            })
        };
        let labels = event.labels();
        let mut entry = LedgerEntry {
            ts: now,
            kind: "genai_update".to_string(),
            camera: event.camera.clone(),
            label: labels.first().cloned().unwrap_or_default(),
            labels: labels.clone(),
            review_id: event.review_id.clone(),
            event_id: representative_id(event),
            // Never write an empty-string parent link.
            parent_id: parent
                .as_ref()
                .map(|(id, _)| id.clone())
                .filter(|id| !id.is_empty()),
            title: genai.title.clone(),
            source: "mqtt".to_string(),
            ..LedgerEntry::default()
        };
        entry
            .extra
            .insert("genai_fingerprint".into(), json!(fingerprint));
        let suppress = |engine: &Self, mut entry: LedgerEntry, code: Option<&str>, detail: &str| {
            entry.decision = "suppressed".to_string();
            entry.reason_code = code.map(str::to_string);
            entry.detail = detail.to_string();
            engine.record(entry);
        };
        // Empty GenAI metadata: never push an empty title/body.
        if genai.title.trim().is_empty() && genai.summary.trim().is_empty() {
            suppress(self, entry, None, "GenAI metadata empty; update not pushed");
            return;
        }
        let parent_sent = matches!(
            parent.as_ref().map(|(_, d)| d.as_str()),
            Some("sent") | Some("partial")
        );
        if !parent_sent {
            suppress(
                self,
                entry,
                Some("no_eligible_provider"),
                "original alert was not sent; GenAI update not pushed",
            );
            return;
        }
        // Same switch/label gates as the original alert: turning
        // change notifications off must also stop GenAI updates.
        let typed = self.typed();
        if !typed.general.genai_enabled {
            suppress(
                self,
                entry,
                Some("provider_filter"),
                "GenAI disabled in config",
            );
            return;
        }
        let cfg = self.judge_config(event);
        let gate_reason = if !cfg.global_enabled {
            Some("global_switch_off")
        } else if cfg.camera_switch_enabled == Some(false) {
            Some("camera_switch_off")
        } else if !cfg.instant_enabled {
            Some("instant_switch_off")
        } else if labels
            .iter()
            .any(|l| cfg.labels_block.iter().any(|b| b == l))
        {
            Some("label_blocked")
        } else if !cfg.labels_allow.is_empty()
            && labels
                .iter()
                .any(|l| !cfg.labels_allow.iter().any(|a| a == l))
        {
            Some("label_not_allowed")
        } else {
            None
        };
        if let Some(code) = gate_reason {
            suppress(
                self,
                entry,
                Some(code),
                "GenAI update suppressed by the same switch/label gates as alerts",
            );
            return;
        }
        // Ledger-first placeholder, like alerts.
        entry.decision = "held".to_string();
        let placeholder_id = match lock(&self.ledger).append(entry.clone()) {
            Ok(id) => id,
            Err(e) => {
                tracing::error!(error = %e, "genai placeholder append failed; not sent unrecorded");
                return;
            }
        };
        entry.id = placeholder_id.clone();
        let message = ChannelMessage {
            title: if genai.title.is_empty() {
                format!("{} \u{b7} {}", event.camera, labels.join(", "))
            } else {
                genai.title.clone()
            },
            body: if genai.summary.is_empty() {
                genai.title.clone()
            } else {
                genai.summary.clone()
            },
            snapshot: None,
            snapshot_url: None,
            link_url: public_review_url(event, &typed),
            review_id: event.review_id.clone(),
            event_id: representative_id(event),
            camera: event.camera.clone(),
            labels: labels.clone(),
            is_test: false,
            template_context: Some(template_context(
                event,
                &typed,
                *lock(&self.frigate_major_version),
            )),
            general_title: typed.general.title.clone(),
            language: typed.general.language.clone(),
            attach_snapshot: false,
            priority: None,
            webhook_extra: json!({"genai": true, "threat_level": genai.threat_level})
                .as_object()
                .cloned()
                .unwrap_or_default(),
        };
        let outcome = self.dispatch(&message, &event.camera, &labels).await;
        entry.deliveries = json!(outcome.deliveries);
        entry.decision = outcome.decision().to_string();
        entry.reason_code = outcome.reason_code();
        entry.detail = outcome.detail();
        if outcome.template_failed {
            entry.extra.insert("template_failed".into(), json!(true));
        }
        if let Err(e) = lock(&self.ledger).update(&placeholder_id, &entry) {
            tracing::error!(error = %e, "genai ledger finalize failed");
        }
    }

    /// Scheduler tick: fire due summary slots once per local day.
    pub async fn scheduler_tick(&self, now: i64) {
        let typed = self.typed();
        if typed.general.scheduled_summaries.is_empty() {
            return;
        }
        let local = local_now(now);
        for task in &typed.general.scheduled_summaries {
            if !task.enabled {
                continue;
            }
            let summary_task = judge::SummaryTask {
                id: task.id.clone(),
                enabled: task.enabled,
                times: task.times.clone(),
                repeat_type: task.repeat_type.clone(),
                weekdays: task.weekdays.clone(),
                content_counts: task.content_counts,
                content_snapshots: task.content_snapshots,
                content_heartbeat: task.content_heartbeat,
                targets: task
                    .targets
                    .iter()
                    .map(|t| (t.provider.clone(), t.index))
                    .collect(),
                simple_managed: task.simple_managed,
            };
            let fired: Vec<String> = lock(&self.schedule)
                .fired_slots
                .get(&task.id)
                .cloned()
                .unwrap_or_default();
            // Multi-slot catch-up merges into ONE summary: mark
            // every due slot fired, send once for the latest.
            // Sending each slot back-to-back made the second a
            // heartbeat empty report (R2 P1-4).
            let due = judge::due_slots(&summary_task, &local, &fired);
            if let Some(latest) = due.last() {
                if due.len() > 1 {
                    let mut schedule = lock(&self.schedule);
                    for slot in &due {
                        schedule.mark_fired(&task.id, slot);
                    }
                    if let Err(e) = schedule.save() {
                        tracing::warn!(error = %e, "schedule state save failed");
                    }
                }
                self.run_summary_task(task, Some(latest), false).await;
            }
        }
    }

    /// One summary run (scheduled slot or manual 立即发一次).
    pub async fn run_summary_task(
        &self,
        task: &fnp_config::typed::ScheduledSummary,
        slot: Option<&str>,
        manual: bool,
    ) -> JsonValue {
        let now = now_unix();
        // Mark fired first: at-most-once per slot even if send fails.
        if let Some(slot) = slot {
            let mut schedule = lock(&self.schedule);
            schedule.mark_fired(&task.id, slot);
            if let Err(e) = schedule.save() {
                tracing::warn!(error = %e, "schedule state save failed");
            }
        }
        let typed = self.typed();
        let gates = lock(&self.switches).gates();
        let (global, _, _) = switch_state(&gates, "");
        let scheduled = fnp_core::scheduled_enabled(&gates);
        let gate_reason = judge::judge_scheduled(global, scheduled);
        let gate_decision = Decision {
            send: gate_reason.is_none(),
            reason_code: gate_reason.map(|r| r.to_string()),
            gates: vec![
                if global {
                    judge::GateOutcome::pass("global_switch")
                } else {
                    judge::GateOutcome::drop("global_switch", "global switch off")
                },
                if scheduled {
                    judge::GateOutcome::pass("scheduled_switch")
                } else {
                    judge::GateOutcome::drop("scheduled_switch", "scheduled switch off")
                },
            ],
            detail: gate_reason.unwrap_or_default().to_string(),
        };
        let window_start = lock(&self.schedule)
            .last_summary_at
            .get(&task.id)
            .copied()
            .unwrap_or(now - 86400);
        let counts = judge::summarize(
            &lock(&self.ledger).count_events(window_start, now + 1),
            window_start,
            now + 1,
        );
        let zh = typed.general.language.starts_with("zh");
        let mut entry = LedgerEntry {
            ts: now,
            kind: "summary".to_string(),
            title: task.id.clone(),
            source: if manual { "manual" } else { "schedule" }.to_string(),
            gates: serde_json::to_value(&gate_decision.gates).unwrap_or_else(|_| json!([])),
            ..LedgerEntry::default()
        };
        entry
            .extra
            .insert("total_events".into(), json!(counts.total_events));
        entry
            .extra
            .insert("window_start".into(), json!(window_start));
        entry.extra.insert("slot".into(), json!(slot));
        if !manual && !gate_decision.send {
            entry.decision = "suppressed".to_string();
            entry.reason_code = gate_decision.reason_code.clone();
            entry.detail = format!(
                "{}; slot consumed while scheduled summaries are off, will not catch up later today",
                gate_decision.detail
            );
            let id = self.record(entry);
            return json!({"status": "suppressed", "record_id": id, "total_events": counts.total_events});
        }
        if !manual && !judge::summary_should_send(counts.total_events, task.content_heartbeat) {
            entry.decision = "suppressed".to_string();
            entry.detail = "no events and heartbeat off".to_string();
            let id = self.record(entry);
            return json!({"status": "suppressed", "record_id": id, "total_events": 0});
        }
        let body = summary_text(&counts, zh, task.content_heartbeat);
        // Representative snapshot: most recent alert in the window.
        let (snapshot, snapshot_url) = if task.content_snapshots {
            self.representative_snapshot(window_start, now).await
        } else {
            (None, None)
        };
        let message = ChannelMessage {
            title: entry.title.clone(),
            body,
            snapshot,
            snapshot_url,
            link_url: String::new(),
            review_id: String::new(),
            event_id: String::new(),
            camera: String::new(),
            labels: vec![],
            is_test: false,
            template_context: None,
            general_title: typed.general.title.clone(),
            language: typed.general.language.clone(),
            attach_snapshot: task.content_snapshots,
            priority: None,
            webhook_extra: json!({"summary": true, "total_events": counts.total_events})
                .as_object()
                .cloned()
                .unwrap_or_default(),
        };
        let outcome = self.dispatch_summary(&message, &task.targets).await;
        entry.deliveries = json!(outcome.deliveries);
        entry.decision = outcome.decision().to_string();
        entry.reason_code = outcome.reason_code();
        entry.detail = outcome.detail();
        // Manual "send now" must not advance the counting window
        // for the next scheduled summary.
        if outcome.any_sent && !manual {
            let mut schedule = lock(&self.schedule);
            schedule.last_summary_at.insert(task.id.clone(), now);
            if let Err(e) = schedule.save() {
                tracing::warn!(error = %e, "schedule state save failed");
            }
        }
        let decision = entry.decision.clone();
        let id = self.record(entry);
        json!({
            "status": decision,
            "record_id": id,
            "total_events": counts.total_events,
            "window_start": window_start,
        })
    }

    async fn representative_snapshot(
        &self,
        window_start: i64,
        now: i64,
    ) -> (Option<Vec<u8>>, Option<String>) {
        let typed = self.typed();
        let event_id = {
            let ledger = lock(&self.ledger);
            ledger
                .recent_changes(50)
                .into_iter()
                .find(|e| {
                    // Only alerts that were actually pushed, from
                    // cameras not excluded: a blocked/excluded
                    // event's snapshot must not ride the summary.
                    e.get("kind").and_then(|v| v.as_str()) == Some("alert")
                        && matches!(
                            e.get("decision").and_then(|v| v.as_str()),
                            Some("sent") | Some("partial")
                        )
                        && e.get("camera")
                            .and_then(|v| v.as_str())
                            .is_some_and(|c| !typed.cameras_exclude.iter().any(|x| x == c))
                        && e.get("ts").and_then(|v| v.as_i64()).unwrap_or(0) > window_start
                        && e.get("ts").and_then(|v| v.as_i64()).unwrap_or(0) <= now
                })
                .and_then(|e| {
                    e.get("event_id")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string())
                })
        };
        let Some(event_id) = event_id else {
            return (None, None);
        };
        let url = public_snapshot_url(&event_id, &typed);
        match self.frigate_client() {
            Ok(client) => match client
                .snapshot(&event_id, "", 2, self.snapshot_interval())
                .await
            {
                Ok(bytes) => (Some(bytes), url),
                Err(_) => (None, None),
            },
            Err(_) => (None, None),
        }
    }

    async fn dispatch_summary(
        &self,
        message: &ChannelMessage,
        targets: &[fnp_config::typed::Target],
    ) -> DispatchOutcome {
        let gates = lock(&self.switches).gates().to_vec();
        let opts = self.send_options();
        // targets index=-1 means every profile of that provider
        // (SPEC §3.1; legacy stats_digest migrates with -1).
        let profiles: Vec<Profile> = self
            .profiles()
            .into_iter()
            .filter(|p| p.enabled)
            .filter(|p| {
                targets.is_empty()
                    || targets.iter().any(|t| {
                        t.provider == p.provider && (t.index == -1 || t.index == p.index as i64)
                    })
            })
            .collect();
        let enabled_profiles = profiles.len();
        let mut slots: Vec<Option<DeliveryOutcome>> = Vec::new();
        let mut skipped: Vec<(String, String)> = Vec::new();
        let mut join_set = tokio::task::JoinSet::new();
        for (idx, profile) in profiles.iter().enumerate() {
            slots.push(None);
            if !fnp_core::channel_enabled(&gates, &profile.provider, profile.index) {
                let detail = "channel_switch_off: channel switch is off".to_string();
                skipped.push(("channel_switch_off".into(), detail.clone()));
                slots[idx] = Some(DeliveryOutcome::skipped(profile, detail));
                continue;
            }
            let profile = profile.clone();
            let message = message.clone();
            let opts = opts.clone();
            join_set
                .spawn(async move { (idx, fnp_channels::send(&profile, &message, &opts).await) });
        }
        while let Some(joined) = join_set.join_next().await {
            if let Ok((idx, outcome)) = joined {
                slots[idx] = Some(outcome);
            }
        }
        let mut outcome = DispatchOutcome {
            deliveries: Vec::new(),
            any_sent: false,
            any_failed: false,
            any_eligible: false,
            template_failed: false,
            skipped,
            enabled_profiles,
        };
        for slot in slots.into_iter() {
            let Some(delivery) = slot else { continue };
            match delivery.status {
                DeliveryStatus::Sent => {
                    outcome.any_sent = true;
                    outcome.any_eligible = true;
                }
                DeliveryStatus::Failed => {
                    outcome.any_failed = true;
                    outcome.any_eligible = true;
                }
                DeliveryStatus::UnsupportedM1 => outcome.any_eligible = true,
                DeliveryStatus::Skipped => {}
            }
            if delivery.template_failed {
                outcome.template_failed = true;
            }
            self.note_channel_health(&delivery);
            outcome.deliveries.push(delivery.to_json());
        }
        outcome
    }
}

pub fn summary_text(counts: &judge::SummaryCounts, zh: bool, heartbeat: bool) -> String {
    if counts.total_events == 0 {
        return if zh {
            "过去一段时间没有检测到变动，一切正常。".to_string()
        } else {
            "No activity detected in the period. All quiet.".to_string()
        };
    }
    let mut lines = vec![if zh {
        format!("共 {} 次变动：", counts.total_events)
    } else {
        format!("{} events in total:", counts.total_events)
    }];
    for ((camera, label), count) in &counts.by_camera_label {
        lines.push(format!("· {camera} {label} ×{count}"));
    }
    let _ = heartbeat;
    lines.join("\n")
}

/// Template context mirroring the Go Event/Extra/Data shape for the
/// M1 template subset (fixtures/templates contexts).
pub fn template_context(
    event: &ReviewEvent,
    typed: &fnp_config::TypedConfig,
    frigate_major_version: Option<i64>,
) -> fnp_core::template::Value {
    use fnp_core::template::Value;
    // Full Go Event/Extra/Data field set (fixtures/templates
    // "full" context). Every field the built-in templates and
    // documented user templates reference must exist: struct
    // missing-field is an execution error, which is exactly how
    // every alert used to fall back (R2 P0-1). Legacy M1 fields
    // (Extra.Camera/Label/...) are kept alongside.
    let labels = event.labels();
    let first = event.representative();
    let score = first.and_then(|d| d.score).unwrap_or(0.0);
    let sub_labels: Vec<String> = {
        let mut out: Vec<String> = Vec::new();
        for d in &event.detections {
            if !d.sub_label.is_empty() && !out.contains(&d.sub_label) {
                out.push(d.sub_label.clone());
            }
        }
        out
    };
    let plates: Vec<String> = {
        let mut out: Vec<String> = Vec::new();
        for d in &event.detections {
            if !d.license_plate.is_empty() && !out.contains(&d.license_plate) {
                out.push(d.license_plate.clone());
            }
        }
        out
    };
    let plate_score = event
        .detections
        .iter()
        .filter_map(|d| d.license_plate_score)
        .next()
        .unwrap_or(0.0);
    let genai = event.genai.clone().unwrap_or_default();
    let public_url = public_base(typed);
    let review_link = public_review_url(event, typed);
    let event_link = if public_url.is_empty() || representative_id(event).is_empty() {
        String::new()
    } else {
        format!(
            "{public_url}/api/events/{}/clip.mp4",
            fnp_frigate::encode_path_segment(&representative_id(event))
        )
    };
    let str_list =
        |items: &[String]| Value::List(items.iter().map(|i| Value::Str(i.clone())).collect());
    let extra = Value::Struct(vec![
        // Go Extra field set (fixture "full").
        ("Audio".into(), Value::Str(event.audio.join(", "))),
        ("Backfill".into(), Value::Bool(false)),
        // Friendly camera name is not in the reviews payload;
        // the camera id is the honest value until config sync.
        ("CameraName".into(), Value::Str(event.camera.clone())),
        ("Description".into(), Value::Str(genai.summary.clone())),
        ("EventLink".into(), Value::Str(event_link)),
        (
            "FormattedTime".into(),
            Value::Str(formatted_time(event.start_time as i64)),
        ),
        (
            "FrigateMajorVersion".into(),
            Value::Int(frigate_major_version.unwrap_or(14)),
        ),
        ("GenAIConcerns".into(), Value::Str(genai.concerns.clone())),
        (
            "GenAIConfidence".into(),
            Value::Str(genai.confidence.clone()),
        ),
        ("GenAIObservations".into(), str_list(&genai.observations)),
        ("GenAIScene".into(), Value::Str(String::new())),
        ("GenAISummary".into(), Value::Str(genai.summary.clone())),
        (
            "GenAIThreatLevel".into(),
            Value::Str(genai.threat_level.clone()),
        ),
        ("GenAITitle".into(), Value::Str(genai.title.clone())),
        (
            "IsGenAIUpdate".into(),
            Value::Bool(event.message_type == "genai"),
        ),
        ("IsTest".into(), Value::Bool(false)),
        ("LabelList".into(), Value::Str(labels.join(", "))),
        ("LicensePlateList".into(), Value::Str(plates.join(", "))),
        (
            "LicensePlatePercent".into(),
            Value::Str(format!("{}%", (plate_score * 100.0).round() as i64)),
        ),
        (
            "LocalURL".into(),
            Value::Str(typed.frigate.server.trim_end_matches('/').to_string()),
        ),
        ("PublicURL".into(), Value::Str(public_url)),
        ("ReremindCount".into(), Value::Int(0)),
        ("ReremindMax".into(), Value::Int(0)),
        ("ReviewID".into(), Value::Str(event.review_id.clone())),
        ("ReviewLink".into(), Value::Str(review_link.clone())),
        ("SubLabelList".into(), Value::Str(sub_labels.join(", "))),
        (
            "TopScorePercent".into(),
            Value::Str(format!("{}%", (score * 100.0).round() as i64)),
        ),
        ("TriggerName".into(), Value::Str(String::new())),
        ("TriggerScore".into(), Value::Float(0.0)),
        ("UnixStartTime".into(), Value::Int(event.start_time as i64)),
        ("ZoneList".into(), Value::Str(event.zones.join(", "))),
        // Legacy M1 aliases (kept for templates written against R2).
        ("Camera".into(), Value::Str(event.camera.clone())),
        (
            "Label".into(),
            Value::Str(labels.first().cloned().unwrap_or_default()),
        ),
        ("Labels".into(), str_list(&labels)),
        ("Score".into(), Value::Float(score)),
        (
            "Area".into(),
            Value::Float(first.and_then(|d| d.area).unwrap_or(0.0)),
        ),
        ("EventID".into(), Value::Str(representative_id(event))),
        ("Severity".into(), Value::Str(event.severity.clone())),
        ("Zones".into(), str_list(&event.zones)),
        (
            "SnapshotURL".into(),
            Value::Str(public_snapshot_url(&representative_id(event), typed).unwrap_or_default()),
        ),
        ("ReviewURL".into(), Value::Str(review_link)),
    ]);
    let data = Value::Struct(vec![
        ("Attributes".into(), Value::List(vec![])),
        ("Box".into(), Value::List(vec![])),
        ("Description".into(), Value::Str(genai.summary.clone())),
        (
            "RecognizedLicensePlate".into(),
            Value::Str(plates.first().cloned().unwrap_or_default()),
        ),
        (
            "RecognizedLicensePlateScore".into(),
            Value::Float(plate_score),
        ),
        ("Region".into(), Value::List(vec![])),
        ("Score".into(), Value::Float(score)),
        ("TopScore".into(), Value::Float(score)),
        ("Type".into(), Value::Str("object".into())),
        // Legacy lowercase aliases.
        ("type".into(), Value::Str(event.message_type.clone())),
        (
            "detections".into(),
            Value::List(
                event
                    .detections
                    .iter()
                    .map(|d| Value::Str(d.id.clone()))
                    .collect(),
            ),
        ),
        ("objects".into(), str_list(&labels)),
        ("zones".into(), str_list(&event.zones)),
        ("start_time".into(), Value::Float(event.start_time)),
        (
            "end_time".into(),
            Value::Float(event.end_time.unwrap_or(0.0)),
        ),
        ("severity".into(), Value::Str(event.severity.clone())),
        ("thumb_path".into(), Value::Str(String::new())),
    ]);
    Value::Struct(vec![
        ("ID".into(), Value::Str(representative_id(event))),
        ("Camera".into(), Value::Str(event.camera.clone())),
        (
            "Label".into(),
            Value::Str(labels.first().cloned().unwrap_or_default()),
        ),
        (
            "SubLabel".into(),
            Value::Str(sub_labels.first().cloned().unwrap_or_default()),
        ),
        ("TopScore".into(), Value::Float(score)),
        ("FalsePositive".into(), Value::Null),
        ("StartTime".into(), Value::Float(event.start_time)),
        (
            "EndTime".into(),
            event.end_time.map(Value::Float).unwrap_or(Value::Null),
        ),
        ("HasClip".into(), Value::Bool(event.has_clip())),
        ("HasSnapshot".into(), Value::Bool(event.has_snapshot())),
        ("Thumbnail".into(), Value::Str(String::new())),
        ("Zones".into(), str_list(&event.zones)),
        ("CurrentZones".into(), str_list(&event.zones)),
        ("EnteredZones".into(), str_list(&event.zones)),
        ("Ratio".into(), Value::Null),
        ("PlusID".into(), Value::Null),
        ("RetainIndefinitely".into(), Value::Bool(false)),
        (
            "Area".into(),
            first
                .and_then(|d| d.area)
                .map(Value::Float)
                .unwrap_or(Value::Null),
        ),
        ("Box".into(), Value::Null),
        ("Region".into(), Value::Null),
        // Legacy aliases.
        ("Labels".into(), str_list(&labels)),
        ("Score".into(), Value::Float(score)),
        (
            "FormattedTime".into(),
            Value::Str(formatted_time(event.start_time as i64)),
        ),
        ("Extra".into(), extra),
        ("Data".into(), data),
    ])
}

/// One advanced-rule category with its count and member names, for
/// the simple banner + advanced placeholder (SPEC §5.4: category
/// counts and names, not just category labels). `names` are stable
/// identifiers (switch slugs, camera ids, provider#index); the UI
/// renders them next to the localised category name.
#[derive(Debug, Clone, PartialEq)]
pub struct AdvancedCategory {
    pub category: String,
    pub count: usize,
    pub names: Vec<String>,
}

fn push_cat(cats: &mut Vec<AdvancedCategory>, category: &str, names: Vec<String>) {
    if names.is_empty() {
        return;
    }
    if let Some(existing) = cats.iter_mut().find(|c| c.category == category) {
        for n in names {
            if !existing.names.contains(&n) {
                existing.names.push(n);
            }
        }
        existing.count = existing.names.len();
    } else {
        cats.push(AdvancedCategory {
            category: category.to_string(),
            count: names.len(),
            names,
        });
    }
}

/// Config-side advanced deviations (R3 P1-3): every advanced-only
/// setting that changes what simple mode would otherwise do counts,
/// including camera exclude, per-profile filters/backup channel,
/// GenAI scheduled summaries, extra/unsupported enabled profiles
/// and nosnap=drop — not only quiet/mute/routing/zones/labels.
fn advanced_inventory(
    effective: &JsonValue,
    typed: &fnp_config::TypedConfig,
    gates: &[fnp_core::SwitchGate],
) -> Vec<AdvancedCategory> {
    let mut cats: Vec<AdvancedCategory> = Vec::new();
    let get = |path: &[&str]| {
        let mut cur = effective;
        for key in path {
            match cur.get(key) {
                Some(next) => cur = next,
                None => return None,
            }
        }
        Some(cur)
    };
    let str_at = |path: &[&str]| {
        get(path)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let list = |path: &[&str]| -> Vec<JsonValue> {
        get(path)
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default()
    };
    let names_of = |items: &[JsonValue], key: &str| -> Vec<String> {
        items
            .iter()
            .filter_map(|x| x.get(key).and_then(|v| v.as_str()).map(str::to_string))
            .collect()
    };
    if !str_at(&["alerts", "quiet", "start"]).is_empty()
        && !str_at(&["alerts", "quiet", "end"]).is_empty()
    {
        push_cat(
            &mut cats,
            "quiet",
            vec![format!(
                "{}-{}",
                str_at(&["alerts", "quiet", "start"]),
                str_at(&["alerts", "quiet", "end"])
            )],
        );
    }
    // Per-profile quiet lives inside profile filters; name the profile.
    let mut quiet_profiles: Vec<String> = Vec::new();
    let mut filter_profiles: Vec<String> = Vec::new();
    let mut backup_profiles: Vec<String> = Vec::new();
    let mut extra_profiles: Vec<String> = Vec::new();
    let mut unsupported_enabled: Vec<String> = Vec::new();
    for p in &typed.profiles {
        let key = format!("{}#{}", p.provider, p.index);
        if p.has_filters {
            // Quiet inside filters is detected from the raw DOM below.
            filter_profiles.push(key.clone());
        }
        if p.fallback.is_some() {
            backup_profiles.push(key.clone());
        }
        if p.index > 0 && p.enabled {
            extra_profiles.push(key.clone());
        }
        if p.enabled && !p.m1_supported {
            unsupported_enabled.push(key);
        }
    }
    for provider in fnp_core::PROVIDERS {
        for (idx, prof) in list(&["alerts", provider]).iter().enumerate() {
            let has_quiet = prof
                .get("filters")
                .and_then(|f| f.get("quiet"))
                .map(|q| {
                    q.get("start")
                        .and_then(|v| v.as_str())
                        .is_some_and(|v| !v.is_empty())
                        && q.get("end")
                            .and_then(|v| v.as_str())
                            .is_some_and(|v| !v.is_empty())
                })
                .unwrap_or(false);
            if has_quiet {
                quiet_profiles.push(format!("{provider}#{idx}"));
            }
        }
    }
    push_cat(&mut cats, "quiet", quiet_profiles);
    if get(&["alerts", "mute", "enabled"]).and_then(|v| v.as_bool()) == Some(true)
        || !list(&["alerts", "mute", "cameras"]).is_empty()
    {
        let mut names: Vec<String> = list(&["alerts", "mute", "cameras"])
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        if names.is_empty() {
            names.push("all".to_string());
        }
        push_cat(&mut cats, "mute", names);
    }
    let schedules = list(&["alerts", "schedules"]);
    if !schedules.is_empty() {
        let mut names = names_of(&schedules, "name");
        if names.is_empty() {
            names = (0..schedules.len())
                .map(|i| format!("#{}", i + 1))
                .collect();
        }
        push_cat(&mut cats, "schedules", names);
    }
    let routing = list(&["alerts", "routing", "rules"]);
    if !routing.is_empty() {
        let mut names = names_of(&routing, "name");
        if names.is_empty() {
            names = (0..routing.len()).map(|i| format!("#{}", i + 1)).collect();
        }
        push_cat(&mut cats, "routing", names);
    }
    let mut zone_names: Vec<String> = Vec::new();
    for key in ["allow", "block"] {
        for v in list(&["alerts", "zones", key]) {
            if let Some(z) = v.as_str() {
                zone_names.push(z.to_string());
            }
        }
    }
    if get(&["alerts", "zones", "unzoned"])
        .and_then(|v| v.as_str())
        .is_some_and(|v| v == "drop")
    {
        zone_names.push("unzoned".to_string());
    }
    push_cat(&mut cats, "zones", zone_names);
    let mut label_names: Vec<String> = Vec::new();
    for v in list(&["alerts", "labels", "block"]) {
        if let Some(z) = v.as_str() {
            label_names.push(z.to_string());
        }
    }
    if get(&["alerts", "labels", "min_score"])
        .and_then(|v| v.as_f64())
        .is_some_and(|v| v > 0.0)
    {
        label_names.push("min_score".to_string());
    }
    for v in list(&["alerts", "sublabels", "block"]) {
        if let Some(z) = v.as_str() {
            label_names.push(z.to_string());
        }
    }
    push_cat(&mut cats, "labels", label_names);
    let mut rate_names = Vec::new();
    if get(&["alerts", "general", "cooldown"])
        .and_then(|v| v.as_i64())
        .is_some_and(|v| v > 0)
    {
        rate_names.push("cooldown".to_string());
    }
    if get(&["alerts", "general", "max_notifications_per_hour"])
        .and_then(|v| v.as_i64())
        .is_some_and(|v| v > 0)
    {
        rate_names.push("hourly_cap".to_string());
    }
    push_cat(&mut cats, "rate_limit", rate_names);
    // R3 P1-3 additions.
    push_cat(&mut cats, "exclude", typed.cameras_exclude.clone());
    if typed.general.nosnap == "drop" {
        push_cat(&mut cats, "nosnap", vec!["drop".to_string()]);
    }
    push_cat(&mut cats, "channels", filter_profiles);
    push_cat(&mut cats, "channels", backup_profiles);
    push_cat(&mut cats, "channels", extra_profiles);
    push_cat(&mut cats, "channels", unsupported_enabled);
    if typed.general.genai_schedules_enabled > 0 {
        let names = (0..typed.general.genai_schedules_enabled)
            .map(|i| format!("#{}", i + 1))
            .collect();
        push_cat(&mut cats, "genai", names);
    }
    // Switch-side: global off, and any non-canonical switch that is
    // off. The canonical instant entity and per-camera switches are
    // simple-mode controls, so their off state is not an advanced
    // rule; everything else (scheduled/channel/custom/all) is.
    let mut switch_names: Vec<String> = Vec::new();
    for g in gates {
        if g.enabled {
            continue;
        }
        let simple_owned =
            g.slug == fnp_core::INSTANT_NOTIFY_SLUG || g.kind == Some(fnp_core::TargetKind::Camera);
        if !simple_owned {
            switch_names.push(g.slug.clone());
        }
    }
    push_cat(&mut cats, "switches", switch_names);
    cats
}

#[cfg(test)]
fn advanced_rules_present(effective: &JsonValue) -> (bool, Vec<String>) {
    // Config-only view kept for unit tests; status uses the full
    // inventory (typed + gates) so banner and placeholder agree.
    let typed = fnp_config::typed::typed_from_effective(effective);
    let cats = advanced_inventory(effective, &typed, &[]);
    let names: Vec<String> = cats.iter().map(|c| c.category.clone()).collect();
    (!names.is_empty(), names)
}

fn record_view(row: &JsonValue) -> JsonValue {
    let mut value = row.clone();
    let decision = row.get("decision").and_then(|v| v.as_str()).unwrap_or("");
    if decision == "suppressed" || decision == "failed" {
        let code = row
            .get("reason_code")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let detail = row.get("detail").and_then(|v| v.as_str());
        let (zh, en) = judge::reason_text_for(&code, detail.unwrap_or(""));
        if let Some(obj) = value.as_object_mut() {
            obj.insert(
                "why_not_pushed".into(),
                json!({
                    "reason_code": code,
                    "source": judge::reason_source(&code, detail.unwrap_or("")),
                    "zh": zh,
                    "en": en,
                    "detail": detail,
                    "gates": row.get("gates").cloned().unwrap_or_else(|| json!([])),
                }),
            );
        }
    }
    value
}

impl Services for Engine {
    fn status(&self) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let typed = self.typed();
            let health = {
                let slot = lock(&self.mqtt);
                lock(&slot.health).snapshot_at(now_unix())
            };
            let mqtt_configured =
                typed.frigate.mqtt_enabled && !typed.frigate.mqtt_server.is_empty();
            let gates = lock(&self.switches).gates();
            let inventory = advanced_inventory(&self.effective(), &typed, &gates);
            let advanced = !inventory.is_empty();
            let categories: Vec<String> = inventory.iter().map(|c| c.category.clone()).collect();
            let advanced_details: Vec<JsonValue> = inventory
                .iter()
                .map(|c| json!({"category": c.category, "count": c.count, "names": c.names}))
                .collect();
            let profiles = self.profiles();
            let health_map = lock(&self.channel_health);
            let channels: Vec<JsonValue> = profiles
                .iter()
                .map(|p| {
                    let info = fnp_channels::catalogue()
                        .into_iter()
                        .find(|c| c.provider == p.provider);
                    let h = health_map.get(&p.key());
                    json!({
                        "provider": p.provider,
                        "index": p.index,
                        "enabled": p.enabled,
                        "supported_m1": info.as_ref().map(|i| i.m1_supported).unwrap_or(false),
                        "last_status": h.map(|h| h.last_status.clone()),
                        "last_at": h.map(|h| h.last_at),
                        "last_code": h.and_then(|h| h.last_code.clone()),
                        "last_message": h.and_then(|h| h.last_message.clone()),
                    })
                })
                .collect();
            let (global, instant, _) = switch_state(&gates, "");
            let (ledger_len, ledger_skipped, ledger_error, ledger_retention) = {
                let ledger = lock(&self.ledger);
                (
                    ledger.len(),
                    ledger.skipped_lines,
                    ledger.last_error.clone(),
                    ledger.retention(),
                )
            };
            Ok(json!({
                "version": fnp_core::VERSION,
                "default_mode": self.default_mode,
                "language": typed.general.language,
                "started_at": self.started_at,
                "timezone_warning": timezone_warning(),
                "server_timezone": server_timezone(),
                "connection": {
                    "frigate_server_configured": !typed.frigate.server.is_empty(),
                    "mqtt_configured": mqtt_configured,
                    "mqtt": serde_json::to_value(&health).unwrap_or(JsonValue::Null),
                    "healthy": health.healthy_at(now_unix()),
                    "signal_counts": lock(&self.signal_counts).clone(),
                },
                "channels": channels,
                "channel_catalogue": fnp_channels::catalogue().iter().map(|c| json!({
                    "provider": c.provider, "supported_m1": c.m1_supported
                })).collect::<Vec<_>>(),
                "switches": {
                    "global": global,
                    "instant": instant,
                    "scheduled": fnp_core::scheduled_enabled(&gates),
                    "rows": gates.iter().map(|g| json!({
                        "slug": g.slug, "kind": g.kind.map(|k| k.as_str()), "target_id": g.target_id, "enabled": g.enabled
                    })).collect::<Vec<_>>(),
                },
                "advanced_rules_present": advanced,
                "advanced_categories": categories,
                "advanced_details": advanced_details,
                "ledger_entries": ledger_len,
                "ledger": {
                    "entries": ledger_len,
                    "skipped_lines": ledger_skipped,
                    "last_error": ledger_error,
                    "retention_effective": ledger_retention,
                    "retention_configured": typed.general.ledger_retention,
                    "healthy": ledger_error.is_none(),
                },
                "homekit": {"status": "not_started_m1"},
            }))
        })
    }

    fn connection_test(&self, body: JsonValue) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let typed = self.typed();
            let get_str = |key: &str| {
                body.get(key)
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
            };
            // Credential exfiltration guard (R2 P1-7): stored
            // Frigate credentials/headers/ignoressl are only used
            // when the target is the configured server. Pointing
            // the test at another server requires explicitly
            // supplied credentials for that server.
            let requested_server = get_str("server");
            let same_server = requested_server.as_ref().is_none_or(|srv| {
                srv.trim_end_matches('/') == typed.frigate.server.trim_end_matches('/')
            });
            let cfg = fnp_frigate::FrigateConfig {
                server: requested_server
                    .clone()
                    .unwrap_or_else(|| typed.frigate.server.clone()),
                username: get_str("username").unwrap_or_else(|| {
                    if same_server {
                        typed.frigate.username.clone()
                    } else {
                        String::new()
                    }
                }),
                password: get_str("password").unwrap_or_else(|| {
                    if same_server {
                        eff_str(&self.effective(), &["frigate", "password"])
                    } else {
                        String::new()
                    }
                }),
                ignoressl: body.get("ignoressl").and_then(|v| v.as_bool()).unwrap_or(
                    if same_server {
                        typed.frigate.ignoressl
                    } else {
                        false
                    },
                ),
                headers: if same_server {
                    typed.frigate.headers.clone()
                } else {
                    Vec::new()
                },
                timeout: Duration::from_secs(10),
            };
            if cfg.server.is_empty() {
                return Err(ServiceError::bad_request(
                    "请先填写 Frigate 地址 (server is required)",
                ));
            }
            let effective = self.effective();
            let mqtt_obj = effective
                .pointer("/frigate/mqtt")
                .and_then(|v| v.as_object())
                .cloned()
                .unwrap_or_default();
            let present: Vec<String> = ["enabled", "server", "port", "topic_prefix"]
                .iter()
                .filter(|k| {
                    mqtt_obj
                        .get(**k)
                        .map(|v| !v.is_null() && v.as_str().map(|s| !s.is_empty()).unwrap_or(true))
                        .unwrap_or(false)
                })
                .map(|k| format!("frigate.mqtt.{k}"))
                .collect();
            // Fill is bound to the config state at probe time: the
            // UI must only apply fill if this token still matches
            // a fresh status/config read, so it cannot overwrite
            // values the user just changed (R2 P1-7).
            let fill_token =
                secret_fingerprint(&serde_json::to_string(&mqtt_obj).unwrap_or_default());
            let mqtt_user = typed.frigate.mqtt_username.clone();
            let mqtt_pass = eff_str(&effective, &["frigate", "mqtt", "password"]);
            let configured_mqtt_host = typed.frigate.mqtt_server.clone();
            let frigate_server = cfg.server.clone();
            let credentials_sent = std::sync::Arc::new(Mutex::new(false));
            let credentials_sent_flag = credentials_sent.clone();
            let mut result = fnp_frigate::probe(cfg, &present, move |host, port| {
                let allowed =
                    mqtt_credentials_allowed(&host, &configured_mqtt_host, &frigate_server);
                let (user, pass) = if allowed {
                    *lock(&credentials_sent_flag) = true;
                    (mqtt_user.clone(), mqtt_pass.clone())
                } else {
                    (String::new(), String::new())
                };
                async move {
                    mqtt::trial_connect(&host, port, &user, &pass, Duration::from_secs(6)).await
                }
            })
            .await;
            result.mqtt_credentials_sent = *lock(&credentials_sent);
            if !result.cameras.is_empty() {
                *lock(&self.cameras_cache) = Some((now_unix(), result.cameras.clone()));
            }
            if let Some(version) = &result.version {
                if let Some(major) = version
                    .split('.')
                    .nth(1)
                    .and_then(|m| m.parse::<i64>().ok())
                {
                    // Frigate 0.16 -> template major 16? Go maps
                    // >=14 to the new review URL shape; keep the
                    // minor as the major-version gate value.
                    let _ = major;
                    *lock(&self.frigate_major_version) = Some(14);
                }
            }
            let mut value = serde_json::to_value(&result).unwrap_or(JsonValue::Null);
            if let Some(obj) = value.as_object_mut() {
                obj.insert("fill_token".into(), json!(fill_token));
                obj.insert(
                    "fill_apply_rule".into(),
                    json!("only apply fill when fill_token still matches current frigate.mqtt config state"),
                );
            }
            Ok(value)
        })
    }

    fn channel_test(
        &self,
        provider: String,
        body: JsonValue,
    ) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            if !fnp_core::PROVIDERS.contains(&provider.as_str()) {
                return Err(ServiceError::bad_request(format!(
                    "unknown channel provider {provider:?}"
                )));
            }
            let index = body.get("index").and_then(|v| v.as_i64()).unwrap_or(0) as usize;
            let mut profile = self
                .profiles()
                .into_iter()
                .find(|p| p.provider == provider && p.index == index)
                .unwrap_or(Profile {
                    provider: provider.clone(),
                    index,
                    enabled: true,
                    fields: Map::new(),
                });
            if let Some(fields) = body.get("fields").and_then(|v| v.as_object()) {
                for (k, v) in fields {
                    if !v.is_null() {
                        profile.fields.insert(k.clone(), v.clone());
                    }
                }
            }
            profile.enabled = true;
            let typed = self.typed();
            let opts = self.send_options();
            // Channel switch still applies to test sends (unless
            // explicitly forced): a switched-off channel must not
            // be test-sent past its switch (R2 P1-8).
            let gates = lock(&self.switches).gates();
            let force = body.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
            let outcome = if !force && !fnp_core::channel_enabled(&gates, &provider, index) {
                DeliveryOutcome::skipped(
                    &profile,
                    "channel_switch_off: channel switch is off (test not sent; pass force=true to override)",
                )
            } else {
                fnp_channels::send_test(&profile, &typed.general.language, &opts).await
            };
            self.note_channel_health(&outcome);
            let mut entry = LedgerEntry {
                ts: now_unix(),
                kind: "test".to_string(),
                title: format!("test {provider}#{index}"),
                source: "api".to_string(),
                deliveries: json!([outcome.to_json()]),
                ..LedgerEntry::default()
            };
            entry.decision = match outcome.status {
                DeliveryStatus::Sent => "sent",
                DeliveryStatus::Failed => "failed",
                DeliveryStatus::UnsupportedM1 => "suppressed",
                DeliveryStatus::Skipped => "suppressed",
            }
            .to_string();
            if outcome.status == DeliveryStatus::Failed {
                entry.reason_code = Some("provider_failed".to_string());
            }
            if outcome.status == DeliveryStatus::UnsupportedM1 {
                entry.detail = outcome.detail.clone();
            }
            let record_id = self.record(entry);
            Ok(json!({
                "status": match outcome.status {
                    DeliveryStatus::Sent => "sent",
                    DeliveryStatus::Failed => "failed",
                    DeliveryStatus::UnsupportedM1 => "unsupported_m1",
                    DeliveryStatus::Skipped => "skipped",
                },
                "outcome": outcome.to_json(),
                "record_id": record_id,
            }))
        })
    }

    fn records(&self, query: JsonValue) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let get_str = |key: &str| query.get(key).and_then(|v| v.as_str());
            let limit = query.get("limit").and_then(|v| v.as_u64()).unwrap_or(50) as usize;
            let offset = query.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let ledger = lock(&self.ledger);
            let (page, total) = ledger.list(
                get_str("kind"),
                get_str("decision"),
                get_str("camera"),
                get_str("q"),
                limit.min(500),
                offset,
            );
            Ok(json!({
                "total": total,
                "records": page.iter().map(record_view).collect::<Vec<_>>(),
            }))
        })
    }

    fn record_detail(&self, id: String) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let ledger = lock(&self.ledger);
            match ledger.get(&id) {
                Some(entry) => Ok(json!({"record": record_view(entry)})),
                None => Err(ServiceError::not_found("记录不存在 (record not found)")),
            }
        })
    }

    fn recent(&self, limit: usize) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let ledger = lock(&self.ledger);
            let recent: Vec<JsonValue> = ledger
                .recent_changes(limit)
                .into_iter()
                .map(|entry| {
                    let mut view = record_view(&entry);
                    let id = entry.get("id").and_then(|v| v.as_str()).unwrap_or_default();
                    let has_event = entry
                        .get("event_id")
                        .and_then(|v| v.as_str())
                        .map(|s| !s.is_empty())
                        .unwrap_or(false);
                    if let Some(obj) = view.as_object_mut() {
                        obj.insert(
                            "thumbnail_url".into(),
                            json!(format!("/api/v1/recent/{id}/thumbnail")),
                        );
                        obj.insert("thumbnail_available".into(), json!(has_event));
                    }
                    view
                })
                .collect();
            Ok(json!({"recent": recent}))
        })
    }

    fn thumbnail(&self, record_id: String) -> fnp_api::services::ThumbnailFuture<'_> {
        Box::pin(async move {
            let event_id = {
                let ledger = lock(&self.ledger);
                ledger.get(&record_id).and_then(|e| {
                    e.get("event_id")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string())
                })
            };
            let Some(event_id) = event_id else {
                return Err(ServiceError::not_found(
                    "这条记录没有截图 (no snapshot for this record)",
                ));
            };
            let client = self
                .frigate_client()
                .map_err(|f| ServiceError::new(502, &f.code, f.message))?;
            match client
                .snapshot(&event_id, "", 2, self.snapshot_interval())
                .await
            {
                Ok(bytes) => Ok(("image/jpeg".to_string(), bytes)),
                Err(f) => Err(ServiceError::new(
                    if f.http_status == Some(404) { 404 } else { 502 },
                    &f.code,
                    format!("截图加载失败：{}", f.message),
                )),
            }
        })
    }

    fn cameras(&self) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let typed = self.typed();
            let (cameras, source, stale, cached_at) = match self.frigate_client() {
                Ok(client) => match client.cameras_and_hint().await {
                    Ok((cameras, _)) => {
                        *lock(&self.cameras_cache) = Some((now_unix(), cameras.clone()));
                        (cameras, "frigate", false, Some(now_unix()))
                    }
                    Err(_) => match lock(&self.cameras_cache).clone() {
                        Some((at, cameras)) => (cameras, "cache", true, Some(at)),
                        None => (vec![], "unavailable", true, None),
                    },
                },
                Err(_) => (vec![], "unavailable", true, None),
            };
            let gates = lock(&self.switches).gates();
            let rows: Vec<JsonValue> = cameras
                .iter()
                .map(|cam| {
                    let (_, _, camera_enabled) = switch_state(&gates, &cam.id);
                    json!({
                        "id": cam.id,
                        "enabled_in_frigate": cam.enabled,
                        "track_labels": cam.track_labels,
                        "excluded": typed.cameras_exclude.contains(&cam.id),
                        "switch_enabled": camera_enabled.unwrap_or(true),
                        "switch_slug": format!("camera_{}", cam.id),
                    })
                })
                .collect();
            Ok(json!({"cameras": rows, "source": source, "stale": stale, "cached_at": cached_at}))
        })
    }

    fn reconcile_cameras(&self) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            // Server-side list is the only authority (R1 debt).
            let client = self
                .frigate_client()
                .map_err(|f| ServiceError::new(502, &f.code, f.message))?;
            let (cameras, _) = client.cameras_and_hint().await.map_err(|f| {
                ServiceError::new(
                    502,
                    &f.code,
                    format!("无法从 Frigate 获取相机列表，未做任何变更：{}", f.message),
                )
            })?;
            *lock(&self.cameras_cache) = Some((now_unix(), cameras.clone()));
            let ids: Vec<String> = cameras.iter().map(|c| c.id.clone()).collect();
            let created = {
                let mut switches = lock(&self.switches);
                let mut work = switches.clone();
                let created = work
                    .reconcile_cameras(&ids, &fnp_store::now_rfc3339())
                    .map_err(|e| ServiceError::new(400, "switch_error", e.to_string()))?;
                if !created.is_empty() {
                    work.save()
                        .map_err(|e| ServiceError::new(500, "switch_error", e.to_string()))?;
                    *switches = work;
                }
                created
            };
            if !created.is_empty() {
                self.record_system(
                    "reconcile",
                    &format!("camera switches created: {}", created.join(", ")),
                    created
                        .iter()
                        .map(|slug| format!("controls.switches.{slug}"))
                        .collect(),
                );
                self.switches_changed();
            }
            Ok(json!({
                "status": "ok",
                "source": "frigate",
                "cameras": ids,
                "created": created,
            }))
        })
    }

    fn run_summary(
        &self,
        task_id: String,
        body: JsonValue,
    ) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let typed = self.typed();
            let mut task = typed
                .general
                .scheduled_summaries
                .iter()
                .find(|t| t.id == task_id)
                .cloned();
            if task.is_none() {
                // No simple task yet: the simple page may send one
                // summary from its current form without saving a
                // task first (MAPPING §2.6 dirty-only; no hidden
                // create-on-send side effect).
                if let Some(eph) = body.get("ephemeral") {
                    let content = eph.get("content");
                    let flag = |key: &str, default: bool| {
                        content
                            .and_then(|c| c.get(key))
                            .and_then(|v| v.as_bool())
                            .unwrap_or(default)
                    };
                    task = Some(fnp_config::typed::ScheduledSummary {
                        id: task_id.clone(),
                        enabled: true,
                        times: vec![],
                        repeat_type: "daily".to_string(),
                        weekdays: vec![],
                        content_counts: flag("counts", true),
                        content_snapshots: flag("snapshots", false),
                        content_heartbeat: flag("heartbeat", true),
                        targets: vec![],
                        simple_managed: true,
                        legacy_derived: false,
                    });
                }
            }
            let mut task =
                task.ok_or_else(|| ServiceError::not_found("定时汇总不存在 (summary not found)"))?;
            // Form-current content wins for a manual send; the saved
            // task and its last-fired window are untouched.
            if let Some(content) = body.get("content") {
                if let Some(v) = content.get("counts").and_then(|v| v.as_bool()) {
                    task.content_counts = v;
                }
                if let Some(v) = content.get("snapshots").and_then(|v| v.as_bool()) {
                    task.content_snapshots = v;
                }
                if let Some(v) = content.get("heartbeat").and_then(|v| v.as_bool()) {
                    task.content_heartbeat = v;
                }
            }
            Ok(self.run_summary_task(&task, None, true).await)
        })
    }

    fn summaries(&self) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let typed = self.typed();
            let schedule = lock(&self.schedule);
            let rows: Vec<JsonValue> = typed
                .general
                .scheduled_summaries
                .iter()
                .map(|task| {
                    json!({
                        "id": task.id,
                        "enabled": task.enabled,
                        "repeat_type": task.repeat_type,
                        "times": task.times,
                        "weekdays": task.weekdays,
                        "heartbeat": task.content_heartbeat,
                        "content_snapshots": task.content_snapshots,
                        "legacy_derived": task.legacy_derived,
                        "last_summary_at": schedule.last_summary_at.get(&task.id),
                        "fired_slots": schedule.fired_slots.get(&task.id).cloned().unwrap_or_default(),
                    })
                })
                .collect();
            Ok(json!({"summaries": rows}))
        })
    }

    fn record_system(&self, source: &str, detail: &str, changed_paths: Vec<String>) {
        let mut entry = LedgerEntry {
            ts: now_unix(),
            kind: "system".to_string(),
            decision: "sent".to_string(),
            title: detail.to_string(),
            detail: detail.to_string(),
            source: source.to_string(),
            ..LedgerEntry::default()
        };
        entry
            .extra
            .insert("changed_paths".into(), json!(changed_paths));
        self.record(entry);
    }

    fn config_changed(&self) {
        if let Some(engine) = lock(&self.self_ref).as_ref().and_then(|w| w.upgrade()) {
            engine.restart_mqtt_if_needed(false);
        }
    }

    fn switches_changed(&self) {
        let retained = self.retained_state();
        let slot = lock(&self.mqtt);
        if let Some(handle) = &slot.handle {
            let _ = handle
                .commands
                .try_send(mqtt::MqttCommand::SetRetained(retained));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fnp_core::judge::{Detection, GenAiMeta};

    fn typed() -> fnp_config::TypedConfig {
        fnp_config::typed::typed_from_effective(&json!({
            "frigate": {"server": "http://192.168.1.10:5000", "public_url": "https://frigate.example.com"},
            "alerts": {"general": {"language": "zh"}}
        }))
    }

    fn event() -> ReviewEvent {
        ReviewEvent {
            review_id: "rev-1".into(),
            camera: "front_door".into(),
            severity: "alert".into(),
            message_type: "new".into(),
            detections: vec![Detection {
                id: "ev1".into(),
                label: "person".into(),
                sub_label: "Alice".into(),
                score: Some(0.91),
                zones: vec!["porch".into()],
                has_snapshot: true,
                has_clip: true,
                media_known: true,
                ..Default::default()
            }],
            zones: vec!["porch".into()],
            audio: vec!["speech".into()],
            start_time: 1_735_689_600.0,
            thumb_path: "/thumb.webp".into(),
            genai: Some(GenAiMeta {
                title: "有人在门口".into(),
                summary: "A person at the door".into(),
                threat_level: "Suspicious".into(),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn engine_context_renders_all_builtin_templates() {
        // R2 P0-1 regression: engine context x 3 built-in templates.
        let ctx = template_context(&event(), &typed(), Some(14));
        for format in ["plaintext", "markdown", "html"] {
            let out =
                fnp_core::template::render(fnp_core::template::builtin_template(format), &ctx)
                    .unwrap_or_else(|e| panic!("{format} template failed: {e:?}"));
            assert!(out.contains("front_door"), "{format}: {out}");
            assert!(out.contains("person"), "{format}: {out}");
            assert!(
                !out.contains("192.168.1.10"),
                "{format} leaks internal URL: {out}"
            );
        }
        // Documented user-template fields must also resolve.
        let out = fnp_core::template::render(
            "{{ .Extra.CameraName }} {{ .Extra.LabelList }} {{ .Extra.SubLabelList }} {{ .Zones }} {{ .HasClip }} {{ .HasSnapshot }} {{ .Extra.ReviewLink }}",
            &ctx,
        )
        .unwrap();
        assert!(out.contains("Alice") && out.contains("true"), "{out}");
    }

    #[test]
    fn password_change_changes_fingerprint() {
        assert_ne!(secret_fingerprint("wrong"), secret_fingerprint("right"));
        assert_eq!(secret_fingerprint("right"), secret_fingerprint("right"));
    }

    #[test]
    fn mqtt_credentials_only_to_known_hosts() {
        assert!(mqtt_credentials_allowed(
            "mosquitto",
            "mosquitto",
            "http://frigate:5000"
        ));
        assert!(mqtt_credentials_allowed(
            "frigate",
            "",
            "http://frigate:5000"
        ));
        assert!(!mqtt_credentials_allowed(
            "evil.internal",
            "mosquitto",
            "http://frigate:5000"
        ));
        assert!(!mqtt_credentials_allowed(
            "",
            "mosquitto",
            "http://frigate:5000"
        ));
    }

    #[test]
    fn advanced_rules_not_lit_by_simple_config() {
        let simple = json!({"alerts": {
            "labels": {"allow": ["person", "car"]},
            "routing": {"no_match": "all"},
            "quiet": {}, "zones": {}
        }});
        assert_eq!(advanced_rules_present(&simple), (false, vec![]));
        let advanced = json!({"alerts": {"labels": {"block": ["cat"], "min_score": 0.9}}});
        assert!(advanced_rules_present(&advanced).0);
        // R3 P1-3: each previously-missed class lights the banner
        // on its own, with names for the placeholder list.
        for (cfg, cat) in [
            (
                json!({"frigate": {"cameras": {"exclude": ["living"]}}}),
                "exclude",
            ),
            (json!({"alerts": {"general": {"nosnap": "drop"}}}), "nosnap"),
            (
                json!({"alerts": {"telegram": [
                    {"enabled": true}, {"enabled": true}
                ]}}),
                "channels",
            ),
            (
                json!({"alerts": {"matrix": [{"enabled": true}]}}),
                "channels",
            ),
            (
                json!({"alerts": {"bark": [{"enabled": true,
                    "fallback": {"provider": "ntfy", "index": 0}}]}}),
                "channels",
            ),
            (
                json!({"alerts": {"general": {"genai": {"schedules": [
                    {"enabled": true}
                ]}}}}),
                "genai",
            ),
        ] {
            let typed = fnp_config::typed::typed_from_effective(&cfg);
            let inv = advanced_inventory(&cfg, &typed, &[]);
            assert!(
                inv.iter()
                    .any(|c| c.category == cat && c.count >= 1 && !c.names.is_empty()),
                "{cat} missing in {inv:?} for {cfg}"
            );
        }
        // Switch-side: global off counts; canonical instant off and
        // a camera switch off are simple-owned and do not.
        let gate = |slug: &str, kind: fnp_core::TargetKind, enabled: bool| fnp_core::SwitchGate {
            slug: slug.to_string(),
            kind: Some(kind),
            target_id: String::new(),
            enabled,
        };
        let typed = fnp_config::typed::typed_from_effective(&json!({}));
        let inv = advanced_inventory(
            &json!({}),
            &typed,
            &[
                gate("global", fnp_core::TargetKind::All, false),
                gate("instant_notify", fnp_core::TargetKind::Instant, false),
                gate("camera_front", fnp_core::TargetKind::Camera, false),
            ],
        );
        assert_eq!(inv.len(), 1, "{inv:?}");
        assert_eq!(inv[0].category, "switches");
        assert_eq!(inv[0].names, vec!["global".to_string()]);
        let inv = advanced_inventory(
            &json!({}),
            &typed,
            &[gate("instant_notify", fnp_core::TargetKind::Instant, false)],
        );
        assert!(inv.is_empty(), "{inv:?}");
    }

    #[test]
    fn why_source_distinguishes_quiet_and_switch() {
        let quiet = DispatchOutcome {
            deliveries: vec![],
            any_sent: false,
            any_failed: false,
            any_eligible: false,
            template_failed: false,
            skipped: vec![(
                "provider_filter".into(),
                "provider_filter: profile filter: quiet hours 23:00-07:00".into(),
            )],
            enabled_profiles: 1,
        };
        assert_eq!(quiet.reason_code().as_deref(), Some("provider_filter"));
        assert_eq!(
            judge::reason_source("provider_filter", &quiet.detail()),
            "per_profile_quiet"
        );
        let switch = DispatchOutcome {
            skipped: vec![(
                "channel_switch_off".into(),
                "channel_switch_off: channel switch is off".into(),
            )],
            ..DispatchOutcome {
                deliveries: vec![],
                any_sent: false,
                any_failed: false,
                any_eligible: false,
                template_failed: false,
                skipped: vec![],
                enabled_profiles: 1,
            }
        };
        assert_eq!(switch.reason_code().as_deref(), Some("channel_switch_off"));
        assert_eq!(
            judge::reason_source("channel_switch_off", &switch.detail()),
            "switch"
        );
    }
}
