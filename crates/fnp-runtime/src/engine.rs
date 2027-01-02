//! R2 engine: MQTT ingest -> minimal judgement -> 7 channels,
//! scheduled summaries, ledger, and the Services implementation
//! behind the API. Orchestration only (SPEC §4.1): judgement is
//! fnp-core, transport is fnp-frigate/fnp-channels.

use fnp_api::{ServiceError, Services};
use fnp_channels::{DeliveryOutcome, DeliveryStatus, Message as ChannelMessage, Profile};
use fnp_core::judge::{self, Decision, LocalNow, ReviewEvent};
use fnp_frigate::mqtt::{self, MqttConfig, MqttEvent, MqttHandle, MqttHealth};
use fnp_store::ledger::{JudgeStateStore, Ledger, LedgerEntry, LedgerQuery, ScheduleState};
use serde_json::{Map, Value as JsonValue, json};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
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
pub(crate) fn switch_state(
    gates: &[fnp_core::SwitchGate],
    camera: &str,
) -> (bool, bool, Option<bool>) {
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

pub(crate) struct MqttSlot {
    handle: Option<MqttHandle>,
    pub(crate) health: Arc<Mutex<MqttHealth>>,
    fingerprint: String,
}

pub struct Engine {
    pub config: Arc<Mutex<fnp_config::ConfigDoc>>,
    pub switches: Arc<Mutex<fnp_store::SwitchesDoc>>,
    pub ledger: Arc<Mutex<Ledger>>,
    schedule: Arc<Mutex<ScheduleState>>,
    pub(crate) mute: Arc<Mutex<fnp_store::MuteStore>>,
    pub(crate) feedback: Arc<Mutex<fnp_store::FeedbackStore>>,
    pub(crate) judge_state: Arc<Mutex<JudgeStateStore>>,
    /// camera -> (motion on, since unix)
    pub(crate) motion: Mutex<std::collections::BTreeMap<String, (bool, i64)>>,
    // ---- M4 HomeKit bridge (homekit.rs) ----
    pub(crate) homekit: Mutex<crate::homekit::HomeKitSlot>,
    /// Serialises snapshot diffs into the bridge.
    pub(crate) homekit_sync: Mutex<()>,
    pub(crate) data_dir: PathBuf,
    pub(crate) started_at: i64,
    default_mode: &'static str,
    pub(crate) mqtt: Mutex<MqttSlot>,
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
    pub(crate) self_ref: Mutex<Option<Weak<Engine>>>,
    // ---- M3-B delivery infrastructure (delivery.rs) ----
    pub(crate) delivery_queue: Arc<Mutex<fnp_store::DeliveryQueue>>,
    pub(crate) delivery_wake: Arc<tokio::sync::Notify>,
    pub(crate) backfill: Arc<Mutex<fnp_store::BackfillStore>>,
    pub(crate) backfill_runtime: Mutex<crate::delivery::BackfillRuntime>,
    pub(crate) disconnect: Arc<Mutex<fnp_store::DisconnectStore>>,
    pub(crate) sentinel: Mutex<Vec<JsonValue>>,
    pub(crate) monitor: Mutex<crate::delivery::MonitorRuntime>,
    // ---- M3 integration: action buttons (actions.rs) ----
    pub(crate) actions_secret: Mutex<Option<Vec<u8>>>,
    pub(crate) action_nonces: Mutex<HashMap<String, i64>>,
    pub(crate) telegram_pollers: Mutex<HashMap<String, crate::actions::PollerEntry>>,
    pub(crate) telegram_seen: Mutex<HashSet<String>>,
    /// Test hooks (mock Bot API): long-poll + conflict backoff.
    pub telegram_poll_timeout: Mutex<Duration>,
    pub telegram_conflict_backoff: Mutex<Duration>,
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
        let mute = fnp_store::MuteStore::load_file(data_dir.join("mute.json"))
            .map_err(|e| format!("loading mute.json: {e}"))?;
        let feedback = fnp_store::FeedbackStore::load_file(data_dir.join("feedback.jsonl"))
            .map_err(|e| format!("loading feedback.jsonl: {e}"))?;
        let judge_state = JudgeStateStore::load_file(data_dir.join("judge_state.json"));
        if let Some(error) = &judge_state.load_error {
            tracing::warn!(error = %error, "judgement state reset");
        }
        // M3-B delivery infrastructure state. Loading never sends:
        // queued redeliveries resume only while delivery_retry is
        // on; backfill/disconnect state files are only written
        // while their toggles are on.
        let delivery_queue =
            fnp_store::DeliveryQueue::load_file(data_dir.join("delivery_queue.json"));
        if !delivery_queue.is_empty() {
            tracing::info!(
                pending = delivery_queue.len(),
                "loaded pending redeliveries from delivery queue"
            );
        }
        if delivery_queue.dropped_on_load > 0 {
            tracing::warn!(
                dropped = delivery_queue.dropped_on_load,
                "delivery queue entries could not be imported and were dropped (migration count)"
            );
        }
        if let Some(error) = &delivery_queue.last_error {
            tracing::warn!(error = %error, "delivery queue load problem");
        }
        let backfill = fnp_store::BackfillStore::load_file(data_dir.join("mqtt_backfill.json"));
        let disconnect =
            fnp_store::DisconnectStore::load_file(data_dir.join("disconnect_state.json"));
        if !disconnect.states.is_empty() {
            tracing::info!(
                sources = disconnect.states.len(),
                "restored disconnect outage state"
            );
        }
        Ok(Arc::new(Self {
            config,
            switches,
            ledger: Arc::new(Mutex::new(ledger)),
            schedule: Arc::new(Mutex::new(schedule)),
            mute: Arc::new(Mutex::new(mute)),
            feedback: Arc::new(Mutex::new(feedback)),
            judge_state: Arc::new(Mutex::new(judge_state)),
            motion: Mutex::new(std::collections::BTreeMap::new()),
            homekit: Mutex::new(crate::homekit::HomeKitSlot::new(&data_dir)),
            homekit_sync: Mutex::new(()),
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
            delivery_queue: Arc::new(Mutex::new(delivery_queue)),
            delivery_wake: Arc::new(tokio::sync::Notify::new()),
            backfill: Arc::new(Mutex::new(backfill)),
            backfill_runtime: Mutex::new(crate::delivery::BackfillRuntime::default()),
            disconnect: Arc::new(Mutex::new(disconnect)),
            sentinel: Mutex::new(Vec::new()),
            monitor: Mutex::new(crate::delivery::MonitorRuntime::default()),
            actions_secret: Mutex::new(None),
            action_nonces: Mutex::new(HashMap::new()),
            telegram_pollers: Mutex::new(HashMap::new()),
            telegram_seen: Mutex::new(HashSet::new()),
            telegram_poll_timeout: Mutex::new(Duration::from_secs(50)),
            telegram_conflict_backoff: Mutex::new(Duration::from_secs(300)),
        }))
        .inspect(|engine| engine.import_ack_json())
    }

    fn snapshot_interval(&self) -> Duration {
        *lock(&self.snapshot_retry_interval)
    }

    pub(crate) fn typed(&self) -> fnp_config::TypedConfig {
        lock(&self.config).typed()
    }

    pub(crate) fn effective(&self) -> JsonValue {
        lock(&self.config).effective.clone()
    }

    pub(crate) fn frigate_config(&self) -> fnp_frigate::FrigateConfig {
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
        let switches = lock(&self.switches);
        let motion: std::collections::BTreeMap<String, bool> = lock(&self.motion)
            .iter()
            .map(|(camera, (on, _))| (camera.clone(), *on))
            .collect();
        let mut out = fnp_store::retained_messages(&switches, &prefix, &motion);
        out.extend(fnp_store::ha_discovery_messages(&switches, &prefix));
        out
    }

    fn publish_mqtt(&self, topic: String, payload: Vec<u8>, retain: bool) -> bool {
        let slot = lock(&self.mqtt);
        if let Some(handle) = &slot.handle {
            return handle
                .commands
                .try_send(mqtt::MqttCommand::Publish {
                    topic,
                    payload,
                    qos: mqtt::qos_at_least_once(),
                    retain,
                })
                .is_ok();
        }
        false
    }

    /// Start background work: MQTT adapter, event loop, scheduler
    /// and the M3-B delivery workers (redelivery queue 5s,
    /// disconnect sentinel 30s, external heartbeat 1s).
    ///
    /// Each worker re-reads
    /// live config, so console toggles take effect without restart
    /// and default-off features stay idle.
    pub fn start(self: &Arc<Self>) {
        *lock(&self.self_ref) = Some(Arc::downgrade(self));
        self.restart_mqtt_if_needed(true);
        self.reconcile_homekit(true);
        self.reconcile_telegram_pollers();
        let engine = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(15));
            loop {
                ticker.tick().await;
                engine.restart_mqtt_if_needed(false);
                // Throttled inside: retries a failed bridge start
                // at most once a minute, no-op when healthy.
                engine.reconcile_homekit(false);
                engine.scheduler_tick(now_unix()).await;
            }
        });
        let engine = self.clone();
        tokio::spawn(async move {
            loop {
                engine.process_delivery_queue(now_unix());
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                    _ = engine.delivery_wake.notified() => {}
                }
            }
        });
        let engine = self.clone();
        tokio::spawn(async move {
            loop {
                engine.disconnect_tick(now_unix()).await;
                tokio::time::sleep(Duration::from_secs(
                    fnp_core::delivery::DISCONNECT_TICK_SECS as u64,
                ))
                .await;
            }
        });
        let engine = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(1));
            loop {
                ticker.tick().await;
                engine.monitor_tick(now_unix()).await;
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
                // Backfill the outage gap (opt-in; first connect
                // covers process startup). Spawned so a slow
                // Frigate fetch never blocks the MQTT event loop.
                let engine = self.clone();
                tokio::spawn(async move {
                    engine.maybe_backfill().await;
                });
            }
            MqttEvent::Disconnected { failure } => {
                tracing::warn!(code = %failure.code, message = %failure.message, "MQTT disconnected");
                self.note_mqtt_down();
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
                        self.note_review_seen(event.start_time);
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
                        payload: signal_payload,
                    }) => {
                        {
                            let mut counts = lock(&self.signal_counts);
                            *counts.entry(signal_topic.clone()).or_insert(0) += 1;
                        }
                        let engine = self.clone();
                        tokio::spawn(async move {
                            engine
                                .handle_signal(&prefix, &signal_topic, &signal_payload)
                                .await;
                        });
                    }
                    Ok(fnp_frigate::reviews::MqttMessage::Other { .. }) => {
                        let controls_prefix = self.typed().controls_topic_prefix;
                        match fnp_store::parse_controls_command(&controls_prefix, &topic, &payload)
                        {
                            Some(fnp_store::ControlsCommand::Switch { slug, enabled }) => {
                                self.apply_switch_from_mqtt(&slug, enabled);
                            }
                            Some(fnp_store::ControlsCommand::Scene { slug, on }) => {
                                self.apply_scene_from_mqtt(&slug, on);
                            }
                            None => {}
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

    fn apply_scene_from_mqtt(self: &Arc<Self>, slug: &str, on: bool) {
        let mut switches = lock(&self.switches);
        let mut work = switches.clone();
        match work.activate_scene(slug, on, &fnp_store::now_rfc3339()) {
            Ok((changed, profile)) => {
                if let Err(e) = work.save() {
                    tracing::warn!(error = %e, "MQTT scene save failed");
                    return;
                }
                *switches = work;
                drop(switches);
                self.record_system(
                    "mqtt",
                    &format!(
                        "scene {slug} {} (changed {changed:?})",
                        if on { "activated" } else { "off" }
                    ),
                    vec![format!("controls.scenes.{slug}")],
                );
                self.switches_changed();
                if on {
                    self.scene_activated(slug, profile);
                }
            }
            Err(e) => tracing::warn!(slug, error = %e, "MQTT scene command rejected"),
        }
    }

    /// Dispatch a signal/trigger decision and ledger it.
    #[allow(clippy::too_many_arguments)]
    async fn dispatch_signal(
        &self,
        kind: &str,
        camera: &str,
        label: &str,
        title: &str,
        body: &str,
        targets: &[String],
        detail: &str,
        review_id: &str,
    ) {
        let typed = self.typed();
        let event = ReviewEvent {
            review_id: review_id.to_string(),
            camera: camera.to_string(),
            severity: "alert".into(),
            message_type: "new".into(),
            detections: vec![],
            zones: vec![],
            audio: vec![],
            start_time: now_unix() as f64,
            end_time: None,
            thumb_path: String::new(),
            genai: None,
        };
        let message = ChannelMessage {
            title: title.to_string(),
            body: body.to_string(),
            camera: camera.to_string(),
            labels: vec![label.to_string()],
            review_id: review_id.to_string(),
            general_title: typed.general.title.clone(),
            language: typed.general.language.clone(),
            webhook_extra: json!({"signal_kind": kind, "detail": detail})
                .as_object()
                .cloned()
                .unwrap_or_default(),
            ..ChannelMessage::default()
        };
        // Global switch governs signals/triggers too.
        let gates = lock(&self.switches).gates();
        let (global, _, _) = switch_state(&gates, camera);
        let mut entry = LedgerEntry {
            ts: now_unix(),
            kind: kind.to_string(),
            camera: camera.to_string(),
            label: label.to_string(),
            labels: vec![label.to_string()],
            review_id: review_id.to_string(),
            title: title.to_string(),
            detail: detail.to_string(),
            source: "mqtt".to_string(),
            ..LedgerEntry::default()
        };
        if !global {
            entry.decision = "suppressed".to_string();
            entry.reason_code = Some("global_switch_off".to_string());
            self.record(entry);
            return;
        }
        let outcome = self.dispatch_targets(&message, &event, Some(targets)).await;
        entry.deliveries = json!(outcome.deliveries);
        entry.decision = outcome.decision().to_string();
        entry.reason_code = outcome.reason_code();
        if entry.detail.is_empty() {
            entry.detail = outcome.detail();
        }
        self.record(entry);
    }

    /// Frigate signal topics: classification / audio / profile /
    /// triggers / tracked_object_update (AUDIT-GO §1.2/§1.4).
    async fn handle_signal(&self, prefix: &str, topic: &str, payload: &str) {
        let typed = self.typed();
        let now = now_unix();
        let suffix = topic
            .strip_prefix(prefix)
            .and_then(|r| r.strip_prefix('/'))
            .unwrap_or(topic);
        if suffix == "profile/state" {
            let profile = payload.trim().to_string();
            let changed = {
                let mut store = lock(&self.judge_state);
                let changed = store.state.frigate_profile != profile;
                store.state.frigate_profile = profile.clone();
                if changed {
                    if let Err(e) = store.save() {
                        tracing::error!(error = %e, "judge state save failed");
                    }
                }
                changed
            };
            if changed {
                self.record_system(
                    "mqtt",
                    &format!("frigate profile: {profile}"),
                    vec!["frigate.profile".to_string()],
                );
            }
            return;
        }
        if suffix == "triggers" {
            self.handle_trigger(payload, now).await;
            return;
        }
        if suffix == "tracked_object_update" {
            self.handle_tracked_update(payload, now).await;
            return;
        }
        let parts: Vec<&str> = suffix.split('/').collect();
        if parts.len() == 3 && parts[1] == "classification" {
            let (camera, model) = (parts[0], parts[2]);
            let decision = {
                let mut store = lock(&self.judge_state);
                let decision = fnp_core::advanced::judge_classification(
                    camera,
                    model,
                    payload.trim(),
                    &typed.advanced.classification_rules,
                    &self.profile_cfgs(),
                    &mut store.state,
                    now,
                );
                if let Err(e) = store.save() {
                    tracing::error!(error = %e, "judge state save failed");
                }
                decision
            };
            if decision.fire {
                self.dispatch_signal(
                    "signal",
                    camera,
                    model,
                    &format!("{camera} · {model}"),
                    &decision.detail,
                    &decision.targets,
                    &decision.detail,
                    "",
                )
                .await;
            } else if decision.reason_code.is_some() {
                let mut entry = LedgerEntry {
                    ts: now,
                    kind: "signal".to_string(),
                    decision: "suppressed".to_string(),
                    reason_code: decision.reason_code.clone(),
                    camera: camera.to_string(),
                    label: model.to_string(),
                    title: format!("{camera} · {model}"),
                    detail: decision.detail.clone(),
                    source: "mqtt".to_string(),
                    ..LedgerEntry::default()
                };
                entry.extra.insert("rule".into(), json!(decision.rule_key));
                self.record(entry);
            }
            return;
        }
        if parts.len() == 3 && parts[1] == "audio" {
            let (camera, audio_type) = (parts[0], parts[2]);
            // Transcription stream: capture text for digest prompts.
            if audio_type == "transcription" {
                let text = payload.trim().to_string();
                if !text.is_empty() {
                    let mut store = lock(&self.judge_state);
                    store.state.transcriptions.push(text);
                    if store.state.transcriptions.len() > 50 {
                        let excess = store.state.transcriptions.len() - 50;
                        store.state.transcriptions.drain(..excess);
                    }
                    if let Err(e) = store.save() {
                        tracing::error!(error = %e, "judge state save failed");
                    }
                }
                return;
            }
            let on = matches!(
                payload.trim().to_ascii_lowercase().as_str(),
                "on" | "true" | "1"
            );
            let decision = {
                let mut store = lock(&self.judge_state);
                let decision = fnp_core::advanced::judge_audio(
                    camera,
                    audio_type,
                    on,
                    &typed.advanced.audio_rules,
                    &self.profile_cfgs(),
                    &mut store.state,
                    now,
                );
                if let Err(e) = store.save() {
                    tracing::error!(error = %e, "judge state save failed");
                }
                decision
            };
            if decision.fire {
                self.dispatch_signal(
                    "signal",
                    camera,
                    audio_type,
                    &format!("{camera} · {audio_type}"),
                    &decision.detail,
                    &decision.targets,
                    &decision.detail,
                    "",
                )
                .await;
            } else if decision.reason_code.is_some() {
                let mut entry = LedgerEntry {
                    ts: now,
                    kind: "signal".to_string(),
                    decision: "suppressed".to_string(),
                    reason_code: decision.reason_code.clone(),
                    camera: camera.to_string(),
                    label: audio_type.to_string(),
                    title: format!("{camera} · {audio_type}"),
                    detail: decision.detail.clone(),
                    source: "mqtt".to_string(),
                    ..LedgerEntry::default()
                };
                entry.extra.insert("rule".into(), json!(decision.rule_key));
                self.record(entry);
            }
        }
    }

    /// Semantic trigger: dedupe claim, fetch event, route by trigger
    /// rule; no rule = nowhere (`trigger_no_rule`), missing event =
    /// `trigger_event_missing`, repeat = `trigger_duplicate`.
    async fn handle_trigger(&self, payload: &str, now: i64) {
        let typed = self.typed();
        let root: JsonValue = serde_json::from_str(payload).unwrap_or(JsonValue::Null);
        let name = root
            .get("name")
            .or_else(|| root.get("trigger"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let event_id = root
            .get("event_id")
            .or_else(|| root.get("id"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let score = root.get("score").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let mut entry = LedgerEntry {
            ts: now,
            kind: "trigger".to_string(),
            title: format!("trigger {name}"),
            detail: format!("trigger {name} event {event_id} score {score:.2}"),
            source: "mqtt".to_string(),
            event_id: event_id.clone(),
            ..LedgerEntry::default()
        };
        if !typed.advanced.semantic_triggers_enabled {
            entry.decision = "suppressed".to_string();
            entry.reason_code = Some("trigger_no_rule".to_string());
            entry.detail = "semantic triggers disabled in config".to_string();
            self.record(entry);
            return;
        }
        let claim_key = format!("trigger:{name}:{event_id}");
        {
            let mut in_flight = lock(&self.in_flight);
            if !in_flight.insert(claim_key.clone()) {
                entry.decision = "suppressed".to_string();
                entry.reason_code = Some("trigger_duplicate".to_string());
                self.record(entry);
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
        // Ledger-level duplicate (restart-safe within retention).
        let duplicate = lock(&self.ledger).entries().iter().any(|row| {
            row.get("kind").and_then(|v| v.as_str()) == Some("trigger")
                && row.get("event_id").and_then(|v| v.as_str()) == Some(event_id.as_str())
                && row.get("decision").and_then(|v| v.as_str()) != Some("suppressed")
        });
        if duplicate && !event_id.is_empty() {
            entry.decision = "suppressed".to_string();
            entry.reason_code = Some("trigger_duplicate".to_string());
            self.record(entry);
            return;
        }
        // Fetch the event to judge/route it.
        let detail = match self.frigate_client() {
            Ok(client) if !event_id.is_empty() => client.event(&event_id).await.ok(),
            _ => None,
        };
        let Some(detail) = detail else {
            entry.decision = "suppressed".to_string();
            entry.reason_code = Some("trigger_event_missing".to_string());
            entry.detail = format!("trigger event {event_id} not found via Frigate API");
            self.record(entry);
            return;
        };
        let camera = detail
            .get("camera")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let label = detail
            .get("label")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let mut detection = judge::Detection {
            id: event_id.clone(),
            label: label.clone(),
            has_snapshot: true,
            media_known: true,
            ..Default::default()
        };
        fnp_frigate::apply_event_detail(&mut detection, &detail);
        let event = ReviewEvent {
            review_id: event_id.clone(),
            camera: camera.clone(),
            severity: "alert".into(),
            message_type: "new".into(),
            detections: vec![detection],
            zones: vec![],
            audio: vec![],
            start_time: now as f64,
            end_time: None,
            thumb_path: String::new(),
            genai: None,
        };
        let cfg = self.judge_config_at(&event, now, &name, score);
        let decision = {
            let mut store = lock(&self.judge_state);
            let decision = fnp_core::advanced::judge_full(&event, &cfg, &mut store.state);
            if let Err(e) = store.save() {
                tracing::error!(error = %e, "judge state save failed");
            }
            decision
        };
        entry.camera = camera.clone();
        entry.label = label.clone();
        entry.labels = vec![label.clone()];
        entry.review_id = event_id.clone();
        entry.gates = serde_json::to_value(&decision.gates).unwrap_or_else(|_| json!([]));
        entry
            .extra
            .insert("matched_rules".into(), json!(decision.matched_rules));
        if !decision.send {
            entry.decision = "suppressed".to_string();
            entry.reason_code = decision.reason_code.clone();
            entry.detail = decision.detail.clone();
            self.record(entry);
            return;
        }
        let message = self.build_alert_message(&event, None, None);
        let outcome = self
            .dispatch_targets(&message, &event, Some(&decision.targets))
            .await;
        entry.deliveries = json!(outcome.deliveries);
        entry.decision = outcome.decision().to_string();
        entry.reason_code = outcome.reason_code();
        self.record(entry);
    }

    /// tracked_object_update: write classification/face/plate back
    /// to the ledger row; a sublabel hitting a routing rule fires a
    /// signal alert.
    async fn handle_tracked_update(&self, payload: &str, now: i64) {
        let root: JsonValue = serde_json::from_str(payload).unwrap_or(JsonValue::Null);
        let event_id = root
            .get("id")
            .or_else(|| root.get("event_id"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        if event_id.is_empty() {
            return;
        }
        let sublabel = root
            .get("sub_label")
            .or_else(|| root.get("classification"))
            .or_else(|| root.get("face"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let plate = root
            .get("recognized_license_plate")
            .or_else(|| root.get("license_plate"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let row = {
            let ledger = lock(&self.ledger);
            ledger
                .entries()
                .iter()
                .rev()
                .find(|r| r.get("event_id").and_then(|v| v.as_str()) == Some(event_id.as_str()))
                .cloned()
        };
        if let Some(row) = &row {
            if let Some(id) = row.get("id").and_then(|v| v.as_str()) {
                let mut fields = Map::new();
                if !sublabel.is_empty() {
                    fields.insert("tracked_sublabel".into(), json!(sublabel));
                }
                if !plate.is_empty() {
                    fields.insert("tracked_license_plate".into(), json!(plate));
                }
                if !fields.is_empty() {
                    let _ = lock(&self.ledger).update_fields(id, &fields);
                }
            }
        }
        if sublabel.is_empty() {
            return;
        }
        let typed = self.typed();
        let camera = row
            .as_ref()
            .and_then(|r| r.get("camera"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let label = row
            .as_ref()
            .and_then(|r| r.get("label"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        for rule in &typed.advanced.routing_rules {
            if rule.enabled && rule.sublabels.iter().any(|s| s == &sublabel) {
                let eligible: Vec<fnp_core::advanced::ProfileCfg> = self
                    .profile_cfgs()
                    .into_iter()
                    .filter(|p| p.enabled)
                    .collect();
                let eligible_refs: Vec<&fnp_core::advanced::ProfileCfg> = eligible.iter().collect();
                let mut targets: Vec<String> = Vec::new();
                for (provider, index) in &rule.targets {
                    for profile in &eligible_refs {
                        if &profile.provider == provider
                            && (*index < 0 || profile.index as i64 == *index)
                            && !targets.contains(&profile.key())
                        {
                            targets.push(profile.key());
                        }
                    }
                }
                if !targets.is_empty() {
                    let _ = now;
                    self.dispatch_signal(
                        "signal",
                        &camera,
                        &label,
                        &format!("{camera} · {sublabel}"),
                        &format!("sublabel {sublabel} matched routing rule {}", rule.name),
                        &targets,
                        &format!("tracked_object_update sublabel {sublabel}"),
                        &event_id,
                    )
                    .await;
                }
                break;
            }
        }
    }

    /// Profile snapshots for the funnel (filters/fallback/hold).
    pub(crate) fn profile_cfgs(&self) -> Vec<fnp_core::advanced::ProfileCfg> {
        self.profile_cfgs_from(&self.effective())
    }

    fn profile_cfgs_from(&self, effective: &JsonValue) -> Vec<fnp_core::advanced::ProfileCfg> {
        let gates = lock(&self.switches).gates();
        fnp_channels::profiles_from_effective(effective)
            .iter()
            .map(|profile| {
                let filters = profile.fields.get("filters");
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
                let quiet = filters.and_then(|f| f.get("quiet"));
                let hhmm = |key: &str| {
                    quiet
                        .and_then(|q| q.get(key))
                        .and_then(|v| v.as_str())
                        .and_then(judge::parse_hhmm)
                };
                fnp_core::advanced::ProfileCfg {
                    provider: profile.provider.clone(),
                    index: profile.index,
                    enabled: profile.enabled,
                    channel_enabled: fnp_core::channel_enabled(
                        &gates,
                        &profile.provider,
                        profile.index,
                    ),
                    filter_cameras: list("cameras"),
                    filter_zones: list("zones"),
                    filter_labels: list("labels"),
                    filter_sublabels: list("sublabels"),
                    filter_min_score: filters
                        .and_then(|f| f.get("min_score"))
                        .and_then(|v| v.as_object())
                        .map(|m| {
                            m.iter()
                                .filter_map(|(k, v)| v.as_f64().map(|n| (k.clone(), n)))
                                .collect()
                        })
                        .unwrap_or_default(),
                    filter_quiet: fnp_core::advanced::QuietWindow::new(hhmm("start"), hhmm("end")),
                    send_after_genai: profile.get_bool("send_after_genai", false),
                    fallback: profile
                        .fields
                        .get("fallback")
                        .filter(|f| f.is_object())
                        .map(|f| {
                            (
                                f.get("provider")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or_default()
                                    .to_string(),
                                f.get("index").and_then(|v| v.as_i64()).unwrap_or(0),
                            )
                        }),
                }
            })
            .collect()
    }

    fn judge_config(&self, event: &ReviewEvent) -> judge::JudgeConfig {
        self.judge_config_at(event, now_unix(), "", 0.0)
    }

    fn judge_config_at(
        &self,
        event: &ReviewEvent,
        now: i64,
        trigger_name: &str,
        trigger_score: f64,
    ) -> judge::JudgeConfig {
        let typed = self.typed();
        self.judge_config_from(
            &typed,
            &self.effective(),
            event,
            now,
            trigger_name,
            trigger_score,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn judge_config_from(
        &self,
        typed: &fnp_config::TypedConfig,
        effective: &JsonValue,
        event: &ReviewEvent,
        now: i64,
        trigger_name: &str,
        trigger_score: f64,
    ) -> judge::JudgeConfig {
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
        drop(switches);
        let mute = lock(&self.mute);
        let adv = &typed.advanced;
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
            now_unix: now,
            minute_of_day: local_now(now).minute_of_day,
            quiet_global: fnp_core::advanced::QuietWindow::new(
                judge::parse_hhmm(&typed.quiet_start),
                judge::parse_hhmm(&typed.quiet_end),
            ),
            zones_allow: adv.zones_allow.clone(),
            zones_block: adv.zones_block.clone(),
            zones_unzoned_drop: adv.zones_unzoned == "drop",
            sublabels_allow: adv.sublabels_allow.clone(),
            sublabels_block: adv.sublabels_block.clone(),
            sublabels_min_score: adv.sublabels_min_score,
            plate_enabled: adv.plate_enabled,
            plate_allow: adv.plate_allow.clone(),
            plate_block: adv.plate_block.clone(),
            notify_once: typed.general.notify_once,
            profiles: self.profile_cfgs_from(effective),
            routing_rules: adv.routing_rules.clone(),
            routing_no_match: typed.routing_no_match.clone(),
            trigger_name: trigger_name.to_string(),
            trigger_score,
            mute_global_until: mute.global_until,
            mute_global_reason: mute.global_reason.clone(),
            mute_camera_until: mute.camera_until(&event.camera),
            mute_camera_reason: mute.camera_reason(&event.camera),
            mute_config_global: adv.mute_enabled,
            mute_config_camera: adv.mute_cameras.iter().any(|c| c == &event.camera),
            cooldown_secs: typed.general.cooldown,
            camera_cooldown: adv.camera_cooldown.clone(),
            visit_merge: typed.general.visit_merge.clone(),
            incident_enabled: adv.incident_enabled,
            incident_window_seconds: adv.incident_window_seconds,
            incident_labels: adv.incident_labels.clone(),
            hourly_cap: typed.general.max_notifications_per_hour,
            genai_enabled: typed.general.genai_enabled,
            genai_wait_timeout_seconds: adv.genai_wait_timeout_seconds,
            silence_recap_enabled: adv.silence_recap_enabled,
            ..judge::JudgeConfig::default()
        }
    }

    pub(crate) fn profiles(&self) -> Vec<Profile> {
        fnp_channels::profiles_from_effective(&self.effective())
    }

    pub(crate) fn send_options(&self) -> fnp_channels::SendOptions {
        let typed = self.typed();
        fnp_channels::SendOptions {
            timeout: Duration::from_secs(10),
            delivery_retry_enabled: typed.general.delivery_retry_enabled,
            global_proxy: typed.general.proxy_url.clone(),
            global_no_proxy: typed.general.proxy_no_proxy.clone(),
            telegram_api_base: lock(&self.telegram_api_base).clone().unwrap_or_default(),
            actions_secret: self.actions_secret(),
            callback_base_url: typed.general.actions_callback_base_url.clone(),
            ..fnp_channels::SendOptions::default()
        }
    }

    pub(crate) fn record(&self, entry: LedgerEntry) -> Option<String> {
        match lock(&self.ledger).append(entry) {
            Ok(id) => Some(id),
            Err(e) => {
                tracing::error!(error = %e, "ledger append failed");
                None
            }
        }
    }

    pub(crate) fn note_channel_health(&self, outcome: &DeliveryOutcome) {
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
    pub async fn handle_review(&self, event: ReviewEvent) {
        self.handle_review_from(event, false).await;
    }

    /// Same chain for a review recovered by MQTT backfill: the
    /// ledger row and template context say it was not live.
    pub(crate) async fn handle_review_from(&self, mut event: ReviewEvent, backfill: bool) {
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
                let prev_zones: Vec<String> = prev
                    .get("zones")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let new_zone = fnp_core::advanced::event_zones(&event)
                    .iter()
                    .any(|z| !prev_zones.contains(z));
                let reprocess = prev_decision == Some("suppressed")
                    && prev_reason != Some("detection_only")
                    && (new_label || new_zone)
                    && matches!(event.message_type.as_str(), "update" | "end");
                if !upgrade && !reprocess {
                    return;
                }
            }
        }
        // Enrich score/media from Frigate API: real reviews
        // payloads carry only detection ids + objects (P0-2).
        // Motion sensor: any detection triggers, reset by tick.
        if !event.detections.is_empty() {
            lock(&self.motion).insert(event.camera.clone(), (true, now));
            self.switches_changed();
        }
        let enrich_note = self.enrich_event(&mut event).await;
        let cfg = self.judge_config(&event);
        let decision = {
            let mut store = lock(&self.judge_state);
            let decision = fnp_core::advanced::judge_full(&event, &cfg, &mut store.state);
            if let Err(e) = store.save() {
                tracing::error!(error = %e, "judge state save failed");
            }
            decision
        };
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
        // Replay dimensions + routing explain (M2 ledger spine):
        // stored so改参预演 can re-judge without guessing; absent
        // dimensions on old rows are reported unknown there.
        entry.extra.insert(
            "zones".into(),
            json!(fnp_core::advanced::event_zones(&event)),
        );
        entry.extra.insert(
            "sublabels".into(),
            json!(
                event
                    .detections
                    .iter()
                    .map(|d| d.sub_label.clone())
                    .collect::<Vec<_>>()
            ),
        );
        entry.extra.insert(
            "scores".into(),
            json!(event.detections.iter().map(|d| d.score).collect::<Vec<_>>()),
        );
        entry.extra.insert(
            "license_plates".into(),
            json!(
                event
                    .detections
                    .iter()
                    .map(|d| d.license_plate.clone())
                    .collect::<Vec<_>>()
            ),
        );
        entry
            .extra
            .insert("has_snapshot".into(), json!(event.has_snapshot()));
        entry
            .extra
            .insert("has_clip".into(), json!(event.has_clip()));
        entry.extra.insert("severity".into(), json!(event.severity));
        entry.extra.insert("audio".into(), json!(event.audio));
        entry
            .extra
            .insert("matched_rules".into(), json!(decision.matched_rules));
        if backfill {
            entry.extra.insert("backfill".into(), json!(true));
            entry.source = "backfill".to_string();
        }
        entry.extra.insert(
            "routing".into(),
            json!({
                "matched_rules": decision.matched_rules,
                "targets": decision.targets,
                "held_targets": decision.held_targets,
                "threat": decision.threat,
                "threat_known": decision.threat_known,
            }),
        );
        if let Some(genai) = &event.genai {
            entry.extra.insert(
                "genai".into(),
                json!({
                    "title": genai.title, "summary": genai.summary,
                    "threat_level": genai.threat_level,
                    "confidence": genai.confidence,
                }),
            );
        }
        if !decision.send && !decision.held {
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
        entry.detail = if decision.held && !decision.send {
            format!("held for GenAI description: {:?}", decision.held_targets)
        } else {
            "dispatch in progress".to_string()
        };
        let placeholder_id = match lock(&self.ledger).append(entry.clone()) {
            Ok(id) => id,
            Err(e) => {
                tracing::error!(error = %e, "ledger placeholder append failed; alert not sent unrecorded");
                return;
            }
        };
        entry.id = placeholder_id.clone();
        // Bind held entries to their ledger row for the chain.
        if decision.held {
            let mut store = lock(&self.judge_state);
            for held in store
                .state
                .held
                .iter_mut()
                .filter(|h| h.review_id == event.review_id)
            {
                held.parent_ledger_id = placeholder_id.clone();
            }
            if let Err(e) = store.save() {
                tracing::error!(error = %e, "judge state save failed");
            }
        }
        // Merged visit/incident summaries from expired buckets.
        for flush in &decision.flushes {
            self.dispatch_flush(flush, Some(&placeholder_id)).await;
        }
        if decision.held && !decision.send {
            return;
        }
        let typed = self.typed();
        let (snapshot, snapshot_url, snapshot_note) = if typed.general.attach_snapshot {
            self.fetch_snapshot(&event).await
        } else {
            (None, None, None)
        };
        let message = self.build_alert_message_from(&event, snapshot, snapshot_url, backfill);
        let outcome = self
            .deliver_and_queue(
                &message,
                &event,
                Some(&decision.targets),
                &crate::delivery::QueueCtx::alert(&placeholder_id, backfill),
            )
            .await;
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
        // Reremind: Critical + sent + enabled arms a chain; ack or
        // silence stops it (tick enforces interval/max/global cap).
        let typed = self.typed();
        if typed.advanced.reremind_enabled
            && decision.threat == Some(2)
            && matches!(entry.decision.as_str(), "sent" | "partial")
        {
            let mut store = lock(&self.judge_state);
            if !store.state.acked.contains_key(&event.review_id)
                && store.state.reremind.len() < 8
                && !store
                    .state
                    .reremind
                    .iter()
                    .any(|c| c.review_id == event.review_id)
            {
                store
                    .state
                    .reremind
                    .push(fnp_core::advanced::ReremindChain {
                        review_id: event.review_id.clone(),
                        camera: event.camera.clone(),
                        label: labels.first().cloned().unwrap_or_default(),
                        title: entry.title.clone(),
                        targets: decision.targets.clone(),
                        started_ts: now,
                        last_ts: now,
                        sent: 0,
                    });
                if let Err(e) = store.save() {
                    tracing::error!(error = %e, "judge state save failed");
                }
            }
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

    pub(crate) async fn fetch_snapshot(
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

    pub(crate) fn build_alert_message(
        &self,
        event: &ReviewEvent,
        snapshot: Option<Vec<u8>>,
        snapshot_url: Option<String>,
    ) -> ChannelMessage {
        self.build_alert_message_from(event, snapshot, snapshot_url, false)
    }

    pub(crate) fn build_alert_message_from(
        &self,
        event: &ReviewEvent,
        snapshot: Option<Vec<u8>>,
        snapshot_url: Option<String>,
        backfill: bool,
    ) -> ChannelMessage {
        let typed = self.typed();
        let labels = event.labels();
        let zh = typed.general.language.starts_with("zh");
        let mut body = if zh {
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
        // GenAI description rides the first alert when already present.
        if let Some(genai) = &event.genai {
            if !genai.summary.trim().is_empty() {
                body = format!("{body}\n{}", genai.summary.trim());
            }
            if !genai.threat_level.trim().is_empty() {
                body = format!("{body}\n[{}]", genai.threat_level.trim());
            }
        }
        let threat = fnp_core::advanced::threat_of(event);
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
                false,
                backfill,
            )),
            general_title: typed.general.title.clone(),
            language: typed.general.language.clone(),
            attach_snapshot: typed.general.attach_snapshot,
            priority: None,
            silent: typed.advanced.threat_priority.telegram_silent(threat),
            edit_message_id: None,
            webhook_extra: json!({
                "severity": event.severity,
                "zones": fnp_core::advanced::event_zones(event),
                "sublabels": event.detections.iter().map(|d| d.sub_label.clone()).collect::<Vec<_>>(),
                "license_plates": event.detections.iter().map(|d| d.license_plate.clone()).collect::<Vec<_>>(),
                "genai": event.genai.as_ref().map(|g| json!({
                    "title": g.title, "summary": g.summary,
                    "threat_level": g.threat_level, "confidence": g.confidence,
                })),
                "start_time": event.start_time,
                "end_time": event.end_time,
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            ..ChannelMessage::default()
        }
    }

    /// Send to the routed target profiles (None = every enabled),
    /// applying channel switch, per-profile filters (camera/zone/
    /// label/sublabel/min-score/quiet) and threat priority mapping.
    pub(crate) async fn dispatch_targets(
        &self,
        message: &ChannelMessage,
        event: &ReviewEvent,
        targets: Option<&[String]>,
    ) -> DispatchOutcome {
        self.dispatch_targets_inner(message, event, targets, false)
            .await
    }

    /// System-alert delivery face (disconnect/recovery): the only
    /// gates are the global switch (checked by the caller), the
    /// profile being enabled, and the configured target selection.
    /// Channel switch, per-profile camera/label/zone/sublabel/
    /// min-score/quiet filters and the auth circuit breaker do NOT
    /// gate it — a disconnect alert must not be silently swallowed
    /// by ordinary alert filtering (its event has no labels/zones).
    pub(crate) async fn dispatch_system_targets(
        &self,
        message: &ChannelMessage,
        event: &ReviewEvent,
        targets: Option<&[String]>,
    ) -> DispatchOutcome {
        self.dispatch_targets_inner(message, event, targets, true)
            .await
    }

    async fn dispatch_targets_inner(
        &self,
        message: &ChannelMessage,
        event: &ReviewEvent,
        targets: Option<&[String]>,
        system_bypass: bool,
    ) -> DispatchOutcome {
        let minute = local_now(now_unix()).minute_of_day;
        let typed = self.typed();
        let threat = fnp_core::advanced::threat_of(event);
        let cfgs = self.profile_cfgs();
        let opts = self.send_options();
        let profiles: Vec<Profile> = self
            .profiles()
            .into_iter()
            .filter(|p| p.enabled)
            .filter(|p| targets.is_none_or(|t| t.contains(&p.key())))
            .collect();
        let enabled_profiles = profiles.len();
        let mut slots: Vec<Option<DeliveryOutcome>> = Vec::new();
        let mut skipped: Vec<(String, String)> = Vec::new();
        let mut join_set = tokio::task::JoinSet::new();
        for (idx, profile) in profiles.iter().enumerate() {
            slots.push(None);
            if !system_bypass {
                if let Some(cfg) = cfgs
                    .iter()
                    .find(|c| c.provider == profile.provider && c.index == profile.index)
                {
                    if let Some((code, detail)) = cfg.exclusion(event, minute) {
                        let full = format!("{code}: {detail}");
                        skipped.push((code.into(), full.clone()));
                        slots[idx] = Some(DeliveryOutcome::skipped(profile, full));
                        continue;
                    }
                }
            }
            let fingerprint =
                secret_fingerprint(&serde_json::to_string(&profile.fields).unwrap_or_default());
            let circuit_open = !system_bypass && {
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
            let mut message = message.clone();
            // Threat-tier priority per provider (ntfy/gotify/pushover).
            if let Some(priority) = typed
                .advanced
                .threat_priority
                .priority_for(&profile.provider, threat)
            {
                message.priority = Some(priority);
            }
            if profile.provider == "telegram" {
                message.silent = typed.advanced.threat_priority.telegram_silent(threat);
            }
            // Action-button state at send/edit time + Pushover
            // threat priority (profile priority wins in sender).
            message.button_state = self.button_state(&message.camera, &message.review_id);
            if profile.provider == "pushover" {
                message.pushover_priority = typed
                    .advanced
                    .threat_priority
                    .priority_for("pushover", threat);
            }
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

    /// Send a merged visit/incident/recap summary to all enabled
    /// profiles and ledger it (kind summary / silence_recap).
    async fn dispatch_flush(
        &self,
        flush: &fnp_core::advanced::SummaryFlush,
        parent_id: Option<&str>,
    ) {
        let typed = self.typed();
        let zh = typed.general.language.starts_with("zh");
        let (kind, title, body) = match flush.kind.as_str() {
            "incident" => (
                "summary",
                format!("{} · {}", flush.cameras.join(" → "), flush.label),
                if zh {
                    format!(
                        "{} 在 {} 个摄像头上连续出现（共 {} 次）：{}",
                        flush.label,
                        flush.cameras.len(),
                        flush.count,
                        flush.cameras.join(" → ")
                    )
                } else {
                    format!(
                        "{} moved across {} cameras ({} events): {}",
                        flush.label,
                        flush.cameras.len(),
                        flush.count,
                        flush.cameras.join(" -> ")
                    )
                },
            ),
            "silence_recap" => (
                "silence_recap",
                if zh {
                    "静默期间汇总".to_string()
                } else {
                    "Silence recap".to_string()
                },
                if zh {
                    format!(
                        "静默期间共 {} 次变动，摄像头 {}，对象 {}",
                        flush.count,
                        flush.cameras.join("、"),
                        flush.labels.join("、")
                    )
                } else {
                    format!(
                        "{} events while silenced; cameras {}; objects {}",
                        flush.count,
                        flush.cameras.join(", "),
                        flush.labels.join(", ")
                    )
                },
            ),
            _ => (
                "summary",
                format!("{} · {}", flush.camera, flush.label),
                if zh {
                    format!(
                        "{} 的 {} 共出现 {} 次，已合并为一条汇总",
                        flush.camera, flush.label, flush.count
                    )
                } else {
                    format!(
                        "{} on {} appeared {} times, merged into one summary",
                        flush.label, flush.camera, flush.count
                    )
                },
            ),
        };
        let event = ReviewEvent {
            review_id: flush.review_ids.first().cloned().unwrap_or_default(),
            camera: flush.camera.clone(),
            severity: "alert".into(),
            message_type: "new".into(),
            detections: vec![],
            zones: vec![],
            audio: vec![],
            start_time: flush.first_ts as f64,
            end_time: Some(flush.last_ts as f64),
            thumb_path: String::new(),
            genai: None,
        };
        let message = ChannelMessage {
            title: title.clone(),
            body,
            camera: flush.camera.clone(),
            labels: flush.labels.clone(),
            review_id: event.review_id.clone(),
            general_title: typed.general.title.clone(),
            language: typed.general.language.clone(),
            attach_snapshot: false,
            webhook_extra: json!({
                "flush_kind": flush.kind, "count": flush.count,
                "cameras": flush.cameras, "review_ids": flush.review_ids,
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            ..ChannelMessage::default()
        };
        // Unified summary silence gate (Go summarySilenceGate):
        // a silence turned on after the first ring holds the
        // merged summary back. silence_recap is gated in
        // tick_silence_recap before its bucket is taken, so its
        // counts are never lost to a drop here.
        let gate_cameras: Vec<String> = if flush.cameras.is_empty() {
            vec![flush.camera.clone()]
        } else {
            flush.cameras.clone()
        };
        let silence_drop = if kind == "summary" {
            self.summary_silence_reason(&gate_cameras, now_unix())
        } else {
            None
        };
        let outcome = if silence_drop.is_none() {
            Some(self.dispatch_targets(&message, &event, None).await)
        } else {
            None
        };
        let mut entry = LedgerEntry {
            ts: now_unix(),
            kind: kind.to_string(),
            camera: flush.camera.clone(),
            label: flush.label.clone(),
            labels: flush.labels.clone(),
            review_id: event.review_id.clone(),
            parent_id: parent_id.map(str::to_string),
            title,
            source: "merge".to_string(),
            deliveries: json!(
                outcome
                    .as_ref()
                    .map(|o| o.deliveries.clone())
                    .unwrap_or_default()
            ),
            ..LedgerEntry::default()
        };
        match (&outcome, silence_drop) {
            (Some(outcome), _) => {
                entry.decision = outcome.decision().to_string();
                entry.reason_code = outcome.reason_code();
                entry.detail = outcome.detail();
            }
            (None, Some(reason)) => {
                entry.decision = "suppressed".to_string();
                entry.reason_code = Some(reason.to_string());
                entry.detail = format!("summary held by silence gate: {reason}");
                entry.extra.insert("drop_reason".into(), json!(reason));
            }
            (None, None) => unreachable!(),
        }
        entry.extra.insert("flush_kind".into(), json!(flush.kind));
        entry.extra.insert("count".into(), json!(flush.count));
        entry.extra.insert("cameras".into(), json!(flush.cameras));
        entry
            .extra
            .insert("review_ids".into(), json!(flush.review_ids));
        self.record(entry);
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
        // Held release: profiles waiting on GenAI get it now.
        let held_entry = {
            let mut store = lock(&self.judge_state);
            let pos = store
                .state
                .held
                .iter()
                .position(|h| h.review_id == event.review_id);
            let held = pos.map(|i| store.state.held.remove(i));
            if held.is_some() {
                if let Err(e) = store.save() {
                    tracing::error!(error = %e, "judge state save failed");
                }
            }
            held
        };
        let parent_sent = matches!(
            parent.as_ref().map(|(_, d)| d.as_str()),
            Some("sent") | Some("partial") | Some("held")
        ) || held_entry.is_some();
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
        if lock(&self.judge_state)
            .state
            .acked
            .contains_key(&event.review_id)
        {
            suppress(
                self,
                entry,
                Some("acked_suppressed"),
                "already acknowledged; GenAI update not pushed",
            );
            return;
        }
        if !typed.general.genai_enabled || !typed.advanced.genai_update_notif {
            suppress(
                self,
                entry,
                Some("provider_filter"),
                "GenAI disabled in config",
            );
            return;
        }
        // Full funnel re-check (switches/mute/routing by threat),
        // without occupying cooldown/visit again.
        let mut cfg = self.judge_config(event);
        cfg.is_genai_update = true;
        let decision = {
            let mut store = lock(&self.judge_state);
            let decision = fnp_core::advanced::judge_full(event, &cfg, &mut store.state);
            if let Err(e) = store.save() {
                tracing::error!(error = %e, "judge state save failed");
            }
            decision
        };
        entry.gates = serde_json::to_value(&decision.gates).unwrap_or_else(|_| json!([]));
        entry
            .extra
            .insert("matched_rules".into(), json!(decision.matched_rules));
        if !decision.send && held_entry.is_none() {
            suppress(
                self,
                entry,
                decision.reason_code.as_deref(),
                &decision.detail,
            );
            return;
        }
        let genai_targets: Vec<String> = match &held_entry {
            Some(held) => held.targets.clone(),
            None => decision.targets.clone(),
        };
        if held_entry.is_some() {
            entry.extra.insert("held_release".into(), json!(true));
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
                true,
                false,
            )),
            general_title: typed.general.title.clone(),
            language: typed.general.language.clone(),
            attach_snapshot: false,
            priority: None,
            silent: false,
            edit_message_id: {
                // Telegram edits the original message in place;
                // Bark/ntfy update via sequence id in the sender.
                let ledger = lock(&self.ledger);
                ledger.review_alert(&event.review_id).and_then(|row| {
                    row.get("deliveries")
                        .and_then(|v| v.as_array())
                        .and_then(|arr| {
                            arr.iter()
                                .find(|d| {
                                    d.get("provider").and_then(|v| v.as_str()) == Some("telegram")
                                })
                                .and_then(|d| d.get("message_id"))
                                .and_then(|v| v.as_str())
                                .map(str::to_string)
                        })
                })
            },
            webhook_extra: json!({"genai": true, "threat_level": genai.threat_level})
                .as_object()
                .cloned()
                .unwrap_or_default(),
            ..ChannelMessage::default()
        };
        let outcome = self
            .dispatch_targets(&message, event, Some(&genai_targets))
            .await;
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
        // Escalation: threat threshold reached -> fresh alert to the
        // escalation targets, once per (review, rule).
        let escalation = {
            let mut store = lock(&self.judge_state);
            let decision = fnp_core::advanced::judge_escalation(
                &event.review_id,
                fnp_core::advanced::threat_of(event),
                &typed.advanced.escalation_rules,
                &self.profile_cfgs(),
                &mut store.state,
            );
            if let Err(e) = store.save() {
                tracing::error!(error = %e, "judge state save failed");
            }
            decision
        };
        if escalation.fire && !escalation.targets.is_empty() {
            let outcome = self
                .dispatch_targets(&message, event, Some(&escalation.targets))
                .await;
            let mut esc_entry = LedgerEntry {
                ts: now,
                kind: "escalation".to_string(),
                camera: event.camera.clone(),
                label: labels.first().cloned().unwrap_or_default(),
                labels: labels.clone(),
                review_id: event.review_id.clone(),
                event_id: representative_id(event),
                parent_id: Some(placeholder_id.clone()),
                title: genai.title.clone(),
                detail: escalation.detail.clone(),
                source: "genai".to_string(),
                deliveries: json!(outcome.deliveries),
                ..LedgerEntry::default()
            };
            esc_entry.decision = outcome.decision().to_string();
            esc_entry.reason_code = outcome.reason_code();
            self.record(esc_entry);
        }
    }

    /// Per-switch timed plans: catch up the latest due slot per
    /// switch, never overriding a newer manual flip.
    fn tick_switch_schedules(&self, now: i64) {
        let local = local_now(now);
        let date_days = local.date_days;
        let flips =
            lock(&self.switches).due_schedule_flips(local.weekday, local.minute_of_day, date_days);
        for (slug, enabled, slot) in flips {
            let mut switches = lock(&self.switches);
            let mut work = switches.clone();
            if work
                .set_enabled(&slug, enabled, &fnp_store::now_rfc3339())
                .is_ok()
            {
                work.mark_schedule_applied(&slug, &slot);
                if let Err(e) = work.save() {
                    tracing::warn!(error = %e, "schedule switch save failed");
                    continue;
                }
                *switches = work;
                drop(switches);
                self.record_system(
                    "schedule",
                    &format!(
                        "switch {slug} {} by timed plan",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                    vec![format!("controls.switches.{slug}.schedule")],
                );
                self.switches_changed();
            }
        }
    }

    fn tick_motion_reset(&self, now: i64) {
        let reset = lock(&self.switches).motion_reset_seconds();
        let mut changed = false;
        {
            let mut motion = lock(&self.motion);
            for (on, since) in motion.values_mut() {
                if *on && now - *since >= reset {
                    *on = false;
                    changed = true;
                }
            }
        }
        if changed {
            self.switches_changed();
        }
    }

    /// Held (send_after_genai) deadline: send the plain alert.
    async fn tick_held_deadlines(&self, now: i64) {
        let expired: Vec<fnp_core::advanced::HeldEntry> = {
            let mut store = lock(&self.judge_state);
            let mut expired = Vec::new();
            store.state.held.retain(|h| {
                if h.deadline <= now {
                    expired.push(h.clone());
                    false
                } else {
                    true
                }
            });
            if !expired.is_empty() {
                if let Err(e) = store.save() {
                    tracing::error!(error = %e, "judge state save failed");
                }
            }
            expired
        };
        for held in expired {
            // Release re-checks switches/mute, never re-occupies
            // cooldown/cap; ack wins.
            let acked = lock(&self.judge_state)
                .state
                .acked
                .contains_key(&held.review_id);
            let typed = self.typed();
            let event = held.event.clone();
            let mut entry = LedgerEntry {
                ts: now,
                kind: "genai_update".to_string(),
                camera: held.event.camera.clone(),
                label: held.event.labels().first().cloned().unwrap_or_default(),
                labels: vec![held.event.labels().first().cloned().unwrap_or_default()],
                review_id: held.review_id.clone(),
                parent_id: Some(held.parent_ledger_id.clone()).filter(|v| !v.is_empty()),
                title: format!(
                    "{} · {}",
                    held.event.camera,
                    held.event.labels().first().cloned().unwrap_or_default()
                ),
                source: "held".to_string(),
                ..LedgerEntry::default()
            };
            entry.extra.insert("held_timeout".into(), json!(true));
            if acked {
                entry.decision = "suppressed".to_string();
                entry.reason_code = Some("acked_suppressed".to_string());
                entry.detail = "acknowledged while held; not sent".to_string();
                self.record(entry);
                continue;
            }
            let gates = lock(&self.switches).gates();
            let (global, instant, camera_on) = switch_state(&gates, &held.event.camera);
            let mute_active = lock(&self.mute).any_active(now);
            if !global || !instant || camera_on == Some(false) || mute_active {
                entry.decision = "suppressed".to_string();
                entry.reason_code = Some(
                    if !global {
                        "global_switch_off"
                    } else if camera_on == Some(false) {
                        "camera_switch_off"
                    } else if !instant {
                        "instant_switch_off"
                    } else {
                        "muted_camera"
                    }
                    .to_string(),
                );
                entry.detail = "held alert suppressed on release re-check".to_string();
                self.record(entry);
                continue;
            }
            let message = ChannelMessage {
                title: entry.title.clone(),
                body: if typed.general.language.starts_with("zh") {
                    format!(
                        "{} 的 {}（GenAI 超时未到，先发普通告警）",
                        held.event.camera,
                        held.event.labels().first().cloned().unwrap_or_default()
                    )
                } else {
                    format!(
                        "{} on {} (GenAI timed out; plain alert)",
                        held.event.labels().first().cloned().unwrap_or_default(),
                        held.event.camera
                    )
                },
                camera: held.event.camera.clone(),
                labels: vec![held.event.labels().first().cloned().unwrap_or_default()],
                review_id: held.review_id.clone(),
                general_title: typed.general.title.clone(),
                language: typed.general.language.clone(),
                ..ChannelMessage::default()
            };
            let outcome = self
                .dispatch_targets(&message, &event, Some(&held.targets))
                .await;
            entry.deliveries = json!(outcome.deliveries);
            entry.decision = outcome.decision().to_string();
            entry.reason_code = outcome.reason_code();
            entry.detail = "held deadline reached; sent without GenAI".to_string();
            self.record(entry);
        }
    }

    /// Silence recap: once mute and quiet have both cleared.
    pub(crate) async fn tick_silence_recap(&self, now: i64) {
        let typed = self.typed();
        if !typed.advanced.silence_recap_enabled {
            return;
        }
        if lock(&self.mute).any_active(now) {
            return;
        }
        // Global switch off also holds the recap (bucket kept,
        // retried when silence ends — counts never lost).
        let gates = lock(&self.switches).gates();
        let (global, _, _) = switch_state(&gates, "");
        if !global {
            return;
        }
        let minute = local_now(now).minute_of_day;
        if fnp_core::advanced::QuietWindow::new(
            judge::parse_hhmm(&typed.quiet_start),
            judge::parse_hhmm(&typed.quiet_end),
        )
        .in_quiet(minute)
        {
            return;
        }
        let flush = {
            let mut store = lock(&self.judge_state);
            let flush = store.state.take_recap();
            if flush.is_some() {
                if let Err(e) = store.save() {
                    tracing::error!(error = %e, "judge state save failed");
                }
            }
            flush
        };
        if let Some(flush) = flush {
            self.dispatch_flush(&flush, None).await;
        }
    }

    /// Critical reremind chains: re-send until acked / silenced /
    /// max reached; concurrency and hourly budget caps.
    async fn tick_reremind(&self, now: i64) {
        let typed = self.typed();
        if !typed.advanced.reremind_enabled {
            return;
        }
        let interval = typed.advanced.reremind_interval_minutes * 60;
        let due: Vec<fnp_core::advanced::ReremindChain> = {
            let mut store = lock(&self.judge_state);
            // Hourly budget: at most 6 rereminds per rolling hour.
            store.state.reremind_sent.retain(|ts| now - ts < 3600);
            let budget = 6usize.saturating_sub(store.state.reremind_sent.len());
            let mut due = Vec::new();
            let acked = store.state.acked.clone();
            store.state.reremind.retain(|chain| {
                if acked.contains_key(&chain.review_id)
                    || chain.sent as i64 >= typed.advanced.reremind_max_reminders
                {
                    return false;
                }
                if now - chain.last_ts >= interval && due.len() < budget {
                    due.push(chain.clone());
                }
                true
            });
            if !due.is_empty() {
                for chain in store.state.reremind.iter_mut() {
                    if due.iter().any(|d| d.review_id == chain.review_id) {
                        chain.sent += 1;
                        chain.last_ts = now;
                    }
                }
                for _ in &due {
                    store.state.reremind_sent.push(now);
                }
                if let Err(e) = store.save() {
                    tracing::error!(error = %e, "judge state save failed");
                }
            }
            due
        };
        for chain in due {
            if lock(&self.mute).camera_active(&chain.camera, now)
                || lock(&self.mute).global_active(now)
            {
                continue;
            }
            let zh = typed.general.language.starts_with("zh");
            self.dispatch_signal(
                "reremind",
                &chain.camera,
                &chain.label,
                &chain.title,
                if zh {
                    "严重威胁仍未确认，请处理（已确认请点 ack）"
                } else {
                    "Critical threat still unacknowledged; please ack"
                },
                &chain.targets,
                "critical reremind",
                &chain.review_id,
            )
            .await;
        }
    }

    /// Scheduler tick: fire due summary slots once per local day.
    pub async fn scheduler_tick(&self, now: i64) {
        let typed = self.typed();
        // ---- M2 tick work (15s cadence) ----
        self.tick_switch_schedules(now);
        self.tick_motion_reset(now);
        {
            let visit_window = fnp_core::advanced::visit_window_seconds(
                &typed.general.visit_merge,
                typed.general.cooldown,
            );
            let flushes = {
                let mut store = lock(&self.judge_state);
                let mut flushes = store.state.due_visit_flushes(now, visit_window);
                flushes.extend(
                    store
                        .state
                        .due_incident_flushes(now, typed.advanced.incident_window_seconds),
                );
                if !flushes.is_empty() {
                    if let Err(e) = store.save() {
                        tracing::error!(error = %e, "judge state save failed");
                    }
                }
                flushes
            };
            for flush in &flushes {
                self.dispatch_flush(flush, None).await;
            }
        }
        self.tick_held_deadlines(now).await;
        self.tick_silence_recap(now).await;
        self.tick_reremind(now).await;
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
            ..Default::default()
        };
        let window_start = lock(&self.schedule)
            .last_summary_at
            .get(&task.id)
            .copied()
            .unwrap_or(now - 86400);
        let events = lock(&self.ledger).count_events(window_start, now);
        let counts = judge::summarize(&events, window_start, now);
        let zh = typed.general.language.starts_with("zh");
        let mut lines: Vec<String> = Vec::new();
        if task.content_counts {
            for ((camera, label), count) in &counts.by_camera_label {
                lines.push(if zh {
                    format!("{camera} · {label}：{count} 次")
                } else {
                    format!("{camera} · {label}: {count}")
                });
            }
        }
        let title = if zh {
            format!("定时汇总（共 {} 次变动）", counts.total_events)
        } else {
            format!("Scheduled summary ({} events)", counts.total_events)
        };
        let body = if lines.is_empty() {
            if zh {
                "这段时间没有变动。".to_string()
            } else {
                "No activity in this window.".to_string()
            }
        } else {
            lines.join("\n")
        };
        let mut entry = LedgerEntry {
            ts: now,
            kind: "summary".to_string(),
            title: title.clone(),
            source: if manual { "manual" } else { "schedule" }.to_string(),
            gates: serde_json::to_value(&gate_decision.gates).unwrap_or_else(|_| json!([])),
            ..LedgerEntry::default()
        };
        entry.extra.insert("task_id".into(), json!(task.id));
        entry
            .extra
            .insert("total_events".into(), json!(counts.total_events));
        entry
            .extra
            .insert("window_start".into(), json!(window_start));
        entry.extra.insert("window_end".into(), json!(now));
        if let Some(reason) = gate_reason {
            entry.decision = "suppressed".to_string();
            entry.reason_code = Some(reason.to_string());
            entry.detail = gate_decision.detail.clone();
            self.record(entry);
            return json!({
                "status": "suppressed",
                "reason_code": reason,
                "total_events": counts.total_events,
                "window_start": window_start,
                "window_end": now,
            });
        }
        if !judge::summary_should_send(counts.total_events, task.content_heartbeat) {
            entry.decision = "suppressed".to_string();
            entry.detail = "no events and heartbeat off; summary not sent".to_string();
            self.record(entry);
            return json!({
                "status": "skipped",
                "total_events": counts.total_events,
                "window_start": window_start,
                "window_end": now,
            });
        }
        // Expand targets (index -1 = every profile of the provider);
        // empty targets = all enabled profiles.
        let target_keys: Vec<String> = if task.targets.is_empty() {
            self.profiles()
                .iter()
                .filter(|p| p.enabled)
                .map(|p| p.key())
                .collect()
        } else {
            let mut keys = Vec::new();
            for target in &task.targets {
                for profile in self.profiles().iter().filter(|p| p.enabled) {
                    if profile.provider == target.provider
                        && (target.index < 0 || profile.index as i64 == target.index)
                        && !keys.contains(&profile.key())
                    {
                        keys.push(profile.key());
                    }
                }
            }
            keys
        };
        let event = ReviewEvent {
            review_id: String::new(),
            camera: String::new(),
            severity: "alert".into(),
            message_type: "new".into(),
            detections: vec![],
            zones: vec![],
            audio: vec![],
            start_time: now as f64,
            end_time: None,
            thumb_path: String::new(),
            genai: None,
        };
        let message = ChannelMessage {
            title,
            body,
            general_title: typed.general.title.clone(),
            language: typed.general.language.clone(),
            webhook_extra: json!({
                "summary": true, "task_id": task.id,
                "total_events": counts.total_events,
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            ..ChannelMessage::default()
        };
        let outcome = self
            .dispatch_targets(&message, &event, Some(&target_keys))
            .await;
        entry.deliveries = json!(outcome.deliveries);
        entry.decision = outcome.decision().to_string();
        entry.reason_code = outcome.reason_code();
        entry.detail = outcome.detail();
        let status = entry.decision.clone();
        self.record(entry);
        if status == "sent" || status == "partial" {
            let mut schedule = lock(&self.schedule);
            schedule.last_summary_at.insert(task.id.clone(), now);
            if let Err(e) = schedule.save() {
                tracing::warn!(error = %e, "schedule state save failed");
            }
        }
        json!({
            "status": status,
            "total_events": counts.total_events,
            "window_start": window_start,
            "window_end": now,
            "deliveries": outcome.deliveries,
        })
    }
}

/// One ledger row as the API serves it: raw row plus derived
/// why_not_pushed (source-distinguished), thumbnail URL, feedback
/// verdict and ack state.
fn record_view(row: &JsonValue, feedback: Option<&str>, acked: bool) -> JsonValue {
    let mut out = row.clone();
    let Some(obj) = out.as_object_mut() else {
        return out;
    };
    let decision = obj
        .get("decision")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let reason = obj
        .get("reason_code")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let detail = obj
        .get("detail")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    if decision == "suppressed" || decision == "failed" || decision == "partial" {
        let (zh, en) = judge::reason_text_for(&reason, &detail);
        obj.insert(
            "why_not_pushed".into(),
            json!({
                "source": judge::reason_source(&reason, &detail),
                "reason_code": reason,
                "text_zh": zh,
                "text_en": en,
                // Simple-mode aliases (SPA reads .zh/.en there).
                "zh": zh,
                "en": en,
                "detail": detail,
            }),
        );
    }
    let id = obj
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let event_id = obj
        .get("event_id")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    // SPA gates the <img> on thumbnail_available; without it
    // thumbnails never render even when the URL exists.
    let thumbnail_available = !id.is_empty() && !event_id.is_empty();
    obj.insert("thumbnail_available".into(), json!(thumbnail_available));
    if thumbnail_available {
        obj.insert(
            "thumbnail_url".into(),
            json!(format!("/api/v1/records/{id}/thumbnail")),
        );
    }
    if let Some(verdict) = feedback {
        obj.insert("feedback".into(), json!(verdict));
    }
    if acked {
        obj.insert("acked".into(), json!(true));
    }
    out
}

/// Go template context (`.Camera`, `.Label`, `.Extra.*`) for the
/// built-in + custom channel templates. Field set AND order mirror
/// the Go structs (`models/event.go`, fixtures/templates/README.md
/// typed-context contract): whole-struct printing is byte-sensitive
/// to declaration order, nil slices are `Value::NilList`, nil
/// `interface{}` fields are `Value::Null`. Fields the review
/// payload never carries (Area/Box/Region/PlusID/Thumbnail/Data
/// box+attributes) stay at their Go zero values, never invented.
fn template_context(
    event: &ReviewEvent,
    typed: &fnp_config::TypedConfig,
    frigate_major_version: Option<i64>,
    is_genai_update: bool,
    backfill: bool,
) -> fnp_core::template::Value {
    use fnp_core::template::Value as V;
    let labels = event.labels();
    let zones = fnp_core::advanced::event_zones(event);
    let sublabels: Vec<String> = event
        .detections
        .iter()
        .map(|d| d.sub_label.clone())
        .filter(|s| !s.is_empty())
        .collect();
    let plates: Vec<String> = event
        .detections
        .iter()
        .map(|d| d.license_plate.clone())
        .filter(|s| !s.is_empty())
        .collect();
    let rep = event.representative();
    let top_score = event
        .detections
        .iter()
        .filter_map(|d| d.score)
        .fold(0.0f64, f64::max);
    let plate_score = event
        .detections
        .iter()
        .filter_map(|d| d.license_plate_score)
        .fold(0.0f64, f64::max);
    let genai = event.genai.clone().unwrap_or_default();
    let public_url = public_base(typed);
    let str_list = |items: &[String]| -> V {
        if items.is_empty() {
            V::NilList
        } else {
            V::List(items.iter().map(V::s).collect())
        }
    };
    let percent = |score: f64| -> String {
        if score > 0.0 {
            format!("{}%", (score * 100.0).round() as i64)
        } else {
            String::new()
        }
    };
    // ExtraFields, Go declaration order (31 fields).
    let extra = V::Struct(vec![
        (
            "FormattedTime".into(),
            V::s(formatted_time(event.start_time as i64)),
        ),
        ("UnixStartTime".into(), V::Int(event.start_time as i64)),
        ("TopScorePercent".into(), V::s(percent(top_score))),
        ("LicensePlatePercent".into(), V::s(percent(plate_score))),
        ("LabelList".into(), V::s(labels.join(", "))),
        ("SubLabelList".into(), V::s(sublabels.join(", "))),
        ("LicensePlateList".into(), V::s(plates.join(", "))),
        ("ZoneList".into(), V::s(zones.join(", "))),
        // LocalURL stays empty: the internal Frigate address must
        // never leak to channel receivers (public_base rule above).
        ("LocalURL".into(), V::s("")),
        ("PublicURL".into(), V::s(&public_url)),
        (
            "FrigateMajorVersion".into(),
            V::Int(frigate_major_version.unwrap_or(0)),
        ),
        (
            "EventLink".into(),
            V::s(public_snapshot_url(&representative_id(event), typed).unwrap_or_default()),
        ),
        ("ReviewLink".into(), V::s(public_review_url(event, typed))),
        ("CameraName".into(), V::s(&event.camera)),
        ("Audio".into(), V::s(event.audio.join(", "))),
        ("GenAITitle".into(), V::s(&genai.title)),
        ("GenAISummary".into(), V::s(&genai.summary)),
        ("GenAIScene".into(), V::s("")),
        ("GenAIThreatLevel".into(), V::s(&genai.threat_level)),
        ("GenAIConcerns".into(), V::s(&genai.concerns)),
        ("GenAIConfidence".into(), V::s(&genai.confidence)),
        ("GenAIObservations".into(), str_list(&genai.observations)),
        ("Description".into(), V::s(&genai.summary)),
        ("ReviewID".into(), V::s(&event.review_id)),
        ("IsGenAIUpdate".into(), V::Bool(is_genai_update)),
        ("Backfill".into(), V::Bool(backfill)),
        ("TriggerName".into(), V::s("")),
        ("TriggerScore".into(), V::Float(0.0)),
        ("ReremindCount".into(), V::Int(0)),
        ("ReremindMax".into(), V::Int(0)),
        ("IsTest".into(), V::Bool(false)),
    ]);
    // EventData, Go declaration order (9 fields).
    let data = V::Struct(vec![
        ("Attributes".into(), V::NilList),
        ("Box".into(), V::NilList),
        ("Region".into(), V::NilList),
        (
            "Score".into(),
            V::Float(rep.and_then(|d| d.score).unwrap_or(0.0)),
        ),
        ("TopScore".into(), V::Float(top_score)),
        ("Type".into(), V::s("")),
        (
            "RecognizedLicensePlate".into(),
            V::s(plates.first().map(String::as_str).unwrap_or_default()),
        ),
        ("RecognizedLicensePlateScore".into(), V::Float(plate_score)),
        ("Description".into(), V::s(&genai.summary)),
    ]);
    // Event, Go declaration order (22 fields).
    V::Struct(vec![
        (
            "Area".into(),
            rep.and_then(|d| d.area).map(V::Float).unwrap_or(V::Null),
        ),
        ("Box".into(), V::NilList),
        ("Camera".into(), V::s(&event.camera)),
        ("Data".into(), data),
        (
            "EndTime".into(),
            event.end_time.map(V::Float).unwrap_or(V::Null),
        ),
        ("FalsePositive".into(), V::Bool(false)),
        ("HasClip".into(), V::Bool(event.has_clip())),
        ("HasSnapshot".into(), V::Bool(event.has_snapshot())),
        ("ID".into(), V::s(representative_id(event))),
        (
            "Label".into(),
            V::s(labels.first().map(String::as_str).unwrap_or_default()),
        ),
        ("PlusID".into(), V::Null),
        ("Ratio".into(), V::Null),
        ("Region".into(), V::Null),
        ("RetainIndefinitely".into(), V::Bool(false)),
        ("StartTime".into(), V::Float(event.start_time)),
        (
            "SubLabel".into(),
            V::s(sublabels.first().map(String::as_str).unwrap_or_default()),
        ),
        ("Thumbnail".into(), V::s("")),
        ("TopScore".into(), V::Float(top_score)),
        ("Zones".into(), str_list(&zones)),
        ("CurrentZones".into(), str_list(&zones)),
        ("EnteredZones".into(), str_list(&zones)),
        ("Extra".into(), extra),
    ])
}

fn ledger_query_from_json(query: &JsonValue) -> LedgerQuery {
    let s = |key: &str| {
        query
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .filter(|v| !v.is_empty())
    };
    LedgerQuery {
        kind: s("kind"),
        decision: s("decision"),
        camera: s("camera"),
        label: s("label"),
        reason_code: s("reason_code"),
        source: s("source"),
        from_ts: query.get("from_ts").and_then(|v| v.as_i64()),
        to_ts: query.get("to_ts").and_then(|v| v.as_i64()),
        q: s("q"),
        limit: query
            .get("limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(50)
            .min(500) as usize,
        offset: query.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
    }
}

impl Engine {
    /// Join Frigate cameras with the switch system for the
    /// console contract (rc.1 field bug: the SPA reads
    /// switch_slug/switch_enabled/enabled_in_frigate/excluded,
    /// and their absence made every camera toggle POST
    /// /switches/undefined, 404 into a fake "saved" toast, and
    /// pinned the on-count at 0/n). A camera without a dedicated
    /// row gets the deterministic slug reconcile will create
    /// (`camera_<id>`) and the creation default (enabled), so
    /// the first toggle can reconcile-then-retry for real.
    /// `enabled` stays as the legacy alias of
    /// `enabled_in_frigate`.
    fn cameras_json(&self, cameras: &[fnp_frigate::CameraInfo]) -> Vec<JsonValue> {
        let excluded = self.typed().cameras_exclude;
        let gates = lock(&self.switches).gates();
        cameras
            .iter()
            .map(|cam| {
                // Prefer the deterministic camera_<id> row: a
                // custom switch bound to the same camera must not
                // shadow it, or the simple page would toggle the
                // custom row instead of the camera gate (P2-10).
                let gate = gates
                    .iter()
                    .find(|g| g.slug == format!("camera_{}", cam.id))
                    .or_else(|| {
                        gates.iter().find(|g| {
                            g.kind == Some(fnp_core::TargetKind::Camera) && g.target_id == cam.id
                        })
                    });
                json!({
                    "id": cam.id,
                    "enabled": cam.enabled,
                    "enabled_in_frigate": cam.enabled,
                    "track_labels": cam.track_labels,
                    "switch_slug": gate.map(|g| g.slug.clone())
                        .unwrap_or_else(|| format!("camera_{}", cam.id)),
                    "switch_enabled": gate.map(|g| g.enabled).unwrap_or(true),
                    "excluded": excluded.iter().any(|id| id == &cam.id),
                })
            })
            .collect()
    }

    fn view_of(&self, row: &JsonValue) -> JsonValue {
        let review_id = row
            .get("review_id")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let verdict = lock(&self.feedback).verdict_for(review_id);
        let acked = lock(&self.judge_state).state.acked.contains_key(review_id);
        record_view(row, verdict.as_deref(), acked)
    }

    fn mqtt_health_json(&self) -> JsonValue {
        let typed = self.typed();
        let health = {
            let slot = lock(&self.mqtt);
            lock(&slot.health).snapshot_at(now_unix())
        };
        let state = match health.state {
            mqtt::MqttState::Connected => "connected",
            mqtt::MqttState::Connecting => "connecting",
            mqtt::MqttState::Disconnected => "disconnected",
            mqtt::MqttState::AuthFailed => "auth_failed",
            mqtt::MqttState::ConfigError => "config_error",
            mqtt::MqttState::NotStarted => "not_started",
            mqtt::MqttState::Stopped => "stopped",
        };
        json!({
            "enabled": typed.frigate.mqtt_enabled,
            "server": typed.frigate.mqtt_server,
            "port": typed.frigate.mqtt_port,
            "topic_prefix": typed.frigate.mqtt_topic_prefix,
            "state": state,
            "healthy": health.healthy_at(now_unix()),
            "connected_since_unix": health.connected_since_unix,
            "disconnected_for_secs": health.disconnected_for_secs,
            "last_packet_unix": health.last_packet_unix,
            "reconnects": health.reconnects,
            "subscriptions_confirmed": health.subscriptions_confirmed,
            "subscription_failures": health.subscription_failures,
            "dropped_events": health.dropped_events,
            "last_error_code": health.last_error_code,
            "last_error_message": health.last_error_message,
        })
    }
}

/// Advanced-rule inventory for the simple-mode banner / read-only
/// notes (SPEC §1.1): one entry per category that is actually in
/// effect, derived from the effective config + switch/mute state.
/// Category names are the UI contract (`cat_*` i18n keys +
/// advanced.ts CAT_PAGE); counts/names are display detail only.
fn advanced_details(
    effective: &JsonValue,
    typed: &fnp_config::TypedConfig,
    switches_root: &JsonValue,
    mute_view: &JsonValue,
) -> Vec<JsonValue> {
    let get = |path: &[&str]| -> Option<&JsonValue> {
        let mut cur = effective;
        for p in path {
            cur = cur.get(p)?;
        }
        Some(cur)
    };
    let mut out: Vec<JsonValue> = Vec::new();
    let mut push = |category: &str, names: Vec<String>| {
        if !names.is_empty() {
            out.push(json!({
                "category": category,
                "count": names.len(),
                "names": names.into_iter().take(8).collect::<Vec<_>>(),
            }));
        }
    };
    // quiet: global window + per-profile quiet filters.
    let mut quiet = Vec::new();
    if !typed.quiet_start.is_empty() && !typed.quiet_end.is_empty() {
        quiet.push(format!("{}-{}", typed.quiet_start, typed.quiet_end));
    }
    for p in &typed.profiles {
        if p.fields
            .get("filters")
            .and_then(|f| f.get("quiet"))
            .is_some()
        {
            quiet.push(format!("{}#{}", p.provider, p.index));
        }
    }
    push("quiet", quiet);
    // mute: standing config mute + active timed mute.
    let mut mute = Vec::new();
    if typed.advanced.mute_enabled {
        mute.push("global".to_string());
    }
    mute.extend(typed.advanced.mute_cameras.iter().cloned());
    if mute_view
        .get("global")
        .and_then(|g| g.get("active"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        mute.push("timed:global".to_string());
    }
    if let Some(cams) = mute_view.get("cameras").and_then(|c| c.as_array()) {
        for c in cams {
            if c.get("active").and_then(|v| v.as_bool()).unwrap_or(false) {
                if let Some(name) = c.get("camera").and_then(|v| v.as_str()) {
                    mute.push(format!("timed:{name}"));
                }
            }
        }
    }
    push("mute", mute);
    // schedules: scheduled-kind switches + scenes with schedules.
    let mut schedules = Vec::new();
    if let Some(map) = switches_root.get("switches").and_then(|v| v.as_object()) {
        for (slug, row) in map {
            let kind = row
                .get("target")
                .and_then(|t| t.get("kind"))
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if kind == "scheduled" || row.get("schedule").is_some() {
                schedules.push(slug.clone());
            }
        }
    }
    push("schedules", schedules);
    // routing rules (+ escalation / semantic triggers).
    let mut routing: Vec<String> = typed
        .advanced
        .routing_rules
        .iter()
        .map(|r| {
            if r.name.is_empty() {
                "rule".to_string()
            } else {
                r.name.clone()
            }
        })
        .collect();
    if !typed.advanced.escalation_rules.is_empty() {
        routing.push("escalation".to_string());
    }
    if typed.advanced.semantic_triggers_enabled {
        routing.push("semantic_triggers".to_string());
    }
    push("routing", routing);
    // zones / labels / sublabels / plates.
    let mut zones = typed.advanced.zones_allow.clone();
    zones.extend(typed.advanced.zones_block.iter().cloned());
    if typed.advanced.zones_unzoned == "drop" {
        zones.push("unzoned:drop".to_string());
    }
    push("zones", zones);
    let mut labels = typed.labels_allow.clone();
    labels.extend(typed.labels_block.iter().cloned());
    if typed.labels_min_score > 0.0 {
        labels.push(format!("min_score:{}", typed.labels_min_score));
    }
    labels.extend(typed.advanced.sublabels_allow.iter().cloned());
    labels.extend(typed.advanced.sublabels_block.iter().cloned());
    if typed.advanced.plate_enabled {
        labels.push("license_plate".to_string());
    }
    push("labels", labels);
    push("exclude", typed.cameras_exclude.clone());
    if typed.general.nosnap == "drop" {
        push("nosnap", vec!["drop".to_string()]);
    }
    // rate limits: cooldown / hourly cap / visit merge / incident.
    let mut rate = Vec::new();
    if typed.general.cooldown > 0 {
        rate.push(format!("cooldown:{}s", typed.general.cooldown));
    }
    if typed.general.max_notifications_per_hour > 0 {
        rate.push(format!(
            "hourly_cap:{}",
            typed.general.max_notifications_per_hour
        ));
    }
    if !typed.general.visit_merge.is_empty() && typed.general.visit_merge != "balanced" {
        rate.push(format!("visit_merge:{}", typed.general.visit_merge));
    }
    if typed.advanced.incident_enabled {
        rate.push("incident_grouping".to_string());
    }
    push("rate_limit", rate);
    // genai: schedules / update / send-after-genai profiles.
    let mut genai = Vec::new();
    if let Some(arr) = get(&["alerts", "general", "genai", "schedules"]).and_then(|v| v.as_array())
    {
        for (i, row) in arr.iter().enumerate() {
            if row
                .get("enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                genai.push(format!("schedule#{i}"));
            }
        }
    }
    for p in &typed.profiles {
        if p.send_after_genai {
            genai.push(format!("send_after_genai:{}#{}", p.provider, p.index));
        }
    }
    push("genai", genai);
    // channels: filters / fallback / custom templates beyond simple.
    let mut channels = Vec::new();
    for p in &typed.profiles {
        if p.has_filters || p.fallback.is_some() {
            channels.push(format!("{}#{}", p.provider, p.index));
        }
    }
    push("channels", channels);
    // switches: anything beyond the canonical global/instant pair,
    // plus scenes and sensors.
    let mut switches = Vec::new();
    if let Some(map) = switches_root.get("switches").and_then(|v| v.as_object()) {
        for slug in map.keys() {
            if slug != "global" && slug != fnp_core::INSTANT_NOTIFY_SLUG {
                switches.push(slug.clone());
            }
        }
    }
    if let Some(map) = switches_root.get("scenes").and_then(|v| v.as_object()) {
        switches.extend(map.keys().map(|slug| format!("scene:{slug}")));
    }
    if let Some(map) = switches_root.get("sensors").and_then(|v| v.as_object()) {
        switches.extend(map.keys().map(|slug| format!("sensor:{slug}")));
    }
    push("switches", switches);
    out
}

fn queue_service_error(e: crate::delivery::QueueApiError) -> ServiceError {
    use crate::delivery::QueueApiError;
    match e {
        QueueApiError::NotFound => ServiceError::new(404, "queue_entry_not_found", e.to_string()),
        QueueApiError::InFlight => ServiceError::new(409, "queue_entry_in_flight", e.to_string()),
        QueueApiError::RetryOff => ServiceError::new(409, "delivery_retry_off", e.to_string()),
    }
}

impl Services for Engine {
    fn status(&self) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let typed = self.typed();
            let effective = self.effective();
            let (gates, instant_state, switches_root) = {
                let switches = lock(&self.switches);
                (
                    switches.gates(),
                    switches.instant_state(),
                    switches.root.clone(),
                )
            };
            let (global, instant, _) = switch_state(&gates, "");
            let channels: Vec<JsonValue> = self
                .profiles()
                .iter()
                .map(|profile| {
                    let health = lock(&self.channel_health);
                    let h = health.get(&profile.key());
                    let supported = fnp_core::is_supported(&profile.provider);
                    json!({
                        "provider": profile.provider,
                        "index": profile.index,
                        "enabled": profile.enabled,
                        "supported": supported,
                        // Historical M1 set membership (kept for
                        // existing consumers; `supported` is truth).
                        "supported_m1": fnp_core::is_m1_supported(&profile.provider),
                        "channel_switch_enabled": fnp_core::channel_enabled(
                            &gates, &profile.provider, profile.index
                        ),
                        "last_status": h.map(|h| h.last_status.clone()),
                        "last_at": h.map(|h| h.last_at),
                        "last_code": h.and_then(|h| h.last_code.clone()),
                        "last_message": h.and_then(|h| h.last_message.clone()),
                    })
                })
                .collect();
            let mqtt = self.mqtt_health_json();
            let mqtt_healthy = mqtt
                .get("healthy")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let server_set = !typed.frigate.server.is_empty();
            // Overall connection health for the UI: Frigate address
            // set and (MQTT healthy, or MQTT disabled entirely).
            let healthy = server_set && (!typed.frigate.mqtt_enabled || mqtt_healthy);
            let mute_view = lock(&self.mute).view(now_unix());
            let details = advanced_details(&effective, &typed, &switches_root, &mute_view);
            let categories: Vec<String> = details
                .iter()
                .filter_map(|d| {
                    d.get("category")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                })
                .collect();
            // Before judge/ledger locks: homekit status re-reads
            // typed config; keep lock order acyclic.
            let homekit_status = serde_json::to_value(self.homekit_public_status())
                .unwrap_or_else(|_| json!({"available": false, "status": "unavailable"}));
            let judge = lock(&self.judge_state);
            let ledger = lock(&self.ledger);
            Ok(json!({
                "status": "running",
                "version": fnp_core::VERSION,
                "default_mode": self.default_mode,
                "language": typed.general.language,
                "started_at": self.started_at,
                "timezone": server_timezone(),
                "server_timezone": server_timezone(),
                "connection": {
                    "healthy": healthy,
                    "frigate_server_configured": server_set,
                    "mqtt_configured": typed.frigate.mqtt_enabled
                        && !typed.frigate.mqtt_server.is_empty(),
                    "frigate": {
                        "server": typed.frigate.server,
                        "public_url": typed.frigate.public_url,
                        "username": typed.frigate.username,
                        "password_set": typed.frigate.password_set,
                        "major_version": *lock(&self.frigate_major_version),
                    },
                    "mqtt": mqtt,
                },
                "switches": {
                    "global": global,
                    "scheduled": fnp_core::scheduled_enabled(&gates),
                    "instant": instant_state,
                    "global_enabled": global,
                    "instant_enabled": instant,
                    "scheduled_enabled": fnp_core::scheduled_enabled(&gates),
                },
                "channels": channels,
                "mute": mute_view,
                "advanced_rules_present": !details.is_empty(),
                "advanced_categories": categories,
                "advanced_details": details,
                "ledger": {
                    "entries": ledger.len(),
                    "skipped_lines": ledger.skipped_lines,
                    "last_error": ledger.last_error,
                    "healthy": ledger.last_error.is_none(),
                },
                "held_count": judge.state.held.len(),
                "frigate_profile": judge.state.frigate_profile,
                "judge_state_error": judge.load_error,
                "motion": lock(&self.motion).iter().map(|(camera, (on, since))| {
                    json!({"camera": camera, "motion": on, "since": since})
                }).collect::<Vec<_>>(),
                // Public HomeKit status (no setup code/URI here;
                // those live behind auth on /controls/homekit).
                "homekit": homekit_status,
                "signal_counts": lock(&self.signal_counts).clone(),
                "feedback_count": lock(&self.feedback).len(),
                "ledger_entries": ledger.len(),
                // M3-B delivery infrastructure (default-off
                // features report their honest off state).
                "delivery_queue": lock(&self.delivery_queue)
                    .snapshot_json(self.delivery_retry_config().enabled),
                "mqtt_backfill": self.backfill_status_json(),
                "monitor": self.monitor_status_json(),
                "sentinel": lock(&self.sentinel).clone(),
                "disconnect_alerts_enabled": self.disconnect_config().enabled,
                "telegram_buttons": self.telegram_button_statuses(),
            }))
        })
    }

    fn connection_test(&self, body: JsonValue) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let typed = self.typed();
            let mut cfg = self.frigate_config();
            if let Some(server) = body.get("server").and_then(|v| v.as_str()) {
                if !server.trim().is_empty() {
                    cfg.server = server.trim().to_string();
                }
            }
            if let Some(username) = body.get("username").and_then(|v| v.as_str()) {
                cfg.username = username.to_string();
            }
            if let Some(password) = body.get("password").and_then(|v| v.as_str()) {
                if !password.is_empty() {
                    cfg.password = password.to_string();
                }
            }
            if let Some(ignoressl) = body.get("ignoressl").and_then(|v| v.as_bool()) {
                cfg.ignoressl = ignoressl;
            }
            let present: Vec<String> = {
                let config = lock(&self.config);
                let mut paths = Vec::new();
                fnp_config::collect_paths(&config.file, "", &mut |path| {
                    paths.push(path.to_string())
                });
                paths
            };
            let mqtt_username = typed.frigate.mqtt_username.clone();
            let mqtt_password = eff_str(&self.effective(), &["frigate", "mqtt", "password"]);
            let configured_mqtt_host = typed.frigate.mqtt_server.clone();
            let frigate_server = cfg.server.clone();
            let credentials_sent = std::sync::Arc::new(std::sync::Mutex::new(false));
            let flag = credentials_sent.clone();
            let result = fnp_frigate::probe(cfg, &present, move |host, port| {
                let allowed =
                    mqtt_credentials_allowed(&host, &configured_mqtt_host, &frigate_server);
                let (username, password) = if allowed {
                    *flag.lock().unwrap_or_else(|e| e.into_inner()) = true;
                    (mqtt_username.clone(), mqtt_password.clone())
                } else {
                    (String::new(), String::new())
                };
                async move {
                    mqtt::trial_connect(&host, port, &username, &password, Duration::from_secs(8))
                        .await
                }
            })
            .await;
            if let Some(version) = &result.version {
                if let Some(major) = version
                    .split('.')
                    .next()
                    .and_then(|v| v.parse::<i64>().ok())
                {
                    *lock(&self.frigate_major_version) = Some(major);
                }
            }
            let mut out = serde_json::to_value(&result).unwrap_or_else(|_| json!({}));
            if let Some(obj) = out.as_object_mut() {
                obj.insert(
                    "mqtt_credentials_sent".into(),
                    json!(*credentials_sent.lock().unwrap_or_else(|e| e.into_inner())),
                );
            }
            Ok(out)
        })
    }

    fn channel_test(
        &self,
        provider: String,
        body: JsonValue,
    ) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let typed = self.typed();
            let index = body.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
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
                for (key, value) in fields {
                    profile.fields.insert(key.clone(), value.clone());
                }
            }
            let outcome =
                fnp_channels::send_test(&profile, &typed.general.language, &self.send_options())
                    .await;
            self.note_channel_health(&outcome);
            let mut entry = LedgerEntry {
                ts: now_unix(),
                kind: "test".to_string(),
                title: format!("channel test {provider}#{index}"),
                source: "api".to_string(),
                deliveries: json!([outcome.to_json()]),
                ..LedgerEntry::default()
            };
            entry.decision = match outcome.status {
                DeliveryStatus::Sent => "sent",
                DeliveryStatus::Failed => "failed",
                _ => "suppressed",
            }
            .to_string();
            entry.detail = outcome.detail.clone();
            self.record(entry);
            Ok(json!({
                "provider": provider,
                "index": index,
                "status": match outcome.status {
                    DeliveryStatus::Sent => "sent",
                    DeliveryStatus::Failed => "failed",
                    DeliveryStatus::Skipped => "skipped",
                    DeliveryStatus::UnsupportedM1 => "unsupported_m1",
                },
                "delivery": outcome.to_json(),
                "outcome": outcome.to_json(),
            }))
        })
    }

    fn records(&self, query: JsonValue) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let parsed = ledger_query_from_json(&query);
            let (rows, total) = lock(&self.ledger).query(&parsed);
            Ok(json!({
                "records": rows.iter().map(|r| self.view_of(r)).collect::<Vec<_>>(),
                "total": total,
                "limit": parsed.limit,
                "offset": parsed.offset,
            }))
        })
    }

    fn record_detail(&self, id: String) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let row = lock(&self.ledger)
                .get(&id)
                .cloned()
                .ok_or_else(|| ServiceError::not_found("record not found"))?;
            let mut out = self.view_of(&row);
            if let Some(obj) = out.as_object_mut() {
                obj.insert("chain".into(), lock(&self.ledger).chain(&id));
            }
            Ok(out)
        })
    }

    fn recent(&self, limit: usize) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let rows = lock(&self.ledger).recent_changes(limit);
            Ok(json!({
                "recent": rows.iter().map(|r| self.view_of(r)).collect::<Vec<_>>(),
            }))
        })
    }

    fn thumbnail(&self, record_id: String) -> fnp_api::services::ThumbnailFuture<'_> {
        Box::pin(async move {
            let row = lock(&self.ledger)
                .get(&record_id)
                .cloned()
                .ok_or_else(|| ServiceError::not_found("record not found"))?;
            let event_id = row
                .get("event_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            if event_id.is_empty() {
                return Err(ServiceError::not_found("record has no event snapshot"));
            }
            let typed = self.typed();
            let client = self
                .frigate_client()
                .map_err(|f| ServiceError::unavailable(f.message.clone()))?;
            let bytes = client
                .snapshot(
                    &event_id,
                    "",
                    typed.general.max_snap_retry.max(0) as u32,
                    self.snapshot_interval(),
                )
                .await
                .map_err(|f| ServiceError::unavailable(f.message.clone()))?;
            Ok(("image/jpeg".to_string(), bytes))
        })
    }

    fn cameras(&self) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            // Zero configuration is a normal state, not an error:
            // the console loads this in parallel at boot, and an
            // `unavailable` here used to fail the whole first-run
            // boot ("service not ready") before the setup wizard
            // could ever render. Unconfigured and unreachable both
            // degrade to an empty list plus an explicit marker.
            if self.typed().frigate.server.trim().is_empty() {
                return Ok(json!({
                    "cameras": [],
                    "source": "unconfigured",
                    "configured": false,
                    "cached": false,
                }));
            }
            let now = now_unix();
            if let Some((at, cameras)) = lock(&self.cameras_cache).clone() {
                if now - at < 60 {
                    return Ok(json!({
                        "cameras": self.cameras_json(&cameras),
                        "source": "frigate",
                        "configured": true,
                        "cached": true,
                    }));
                }
            }
            let client = match self.frigate_client() {
                Ok(client) => client,
                Err(f) => {
                    return Ok(json!({
                        "cameras": [],
                        "source": "unavailable",
                        "configured": true,
                        "cached": false,
                        "error": f.message,
                    }));
                }
            };
            match client.cameras_and_hint().await {
                Ok((cameras, _hint)) => {
                    *lock(&self.cameras_cache) = Some((now, cameras.clone()));
                    Ok(json!({
                        "cameras": self.cameras_json(&cameras),
                        "source": "frigate",
                        "configured": true,
                        "cached": false,
                    }))
                }
                Err(f) => {
                    // Serve the last known list as stale when we
                    // have one; otherwise an honest empty marker.
                    if let Some((_, cameras)) = lock(&self.cameras_cache).clone() {
                        if !cameras.is_empty() {
                            return Ok(json!({
                                "cameras": self.cameras_json(&cameras),
                                "source": "frigate",
                                "configured": true,
                                "cached": true,
                                "stale": true,
                                "error": f.message,
                            }));
                        }
                    }
                    Ok(json!({
                        "cameras": [],
                        "source": "unavailable",
                        "configured": true,
                        "cached": false,
                        "error": f.message,
                    }))
                }
            }
        })
    }

    fn reconcile_cameras(&self) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            if self.typed().frigate.server.trim().is_empty() {
                return Ok(json!({
                    "source": "unconfigured",
                    "configured": false,
                    "cameras": [],
                    "created": [],
                }));
            }
            let client = self
                .frigate_client()
                .map_err(|f| ServiceError::unavailable(f.message.clone()))?;
            let (cameras, _hint) = client
                .cameras_and_hint()
                .await
                .map_err(|f| ServiceError::unavailable(f.message.clone()))?;
            *lock(&self.cameras_cache) = Some((now_unix(), cameras.clone()));
            let ids: Vec<String> = cameras.iter().map(|c| c.id.clone()).collect();
            let created = {
                let mut switches = lock(&self.switches);
                let mut work = switches.clone();
                let created = work
                    .reconcile_cameras(&ids, &fnp_store::now_rfc3339())
                    .map_err(|e| ServiceError::bad_request(e.to_string()))?;
                work.save()
                    .map_err(|e| ServiceError::unavailable(e.to_string()))?;
                *switches = work;
                created
            };
            if !created.is_empty() {
                self.record_system(
                    "api",
                    &format!("camera switches created: {}", created.join(", ")),
                    vec!["controls.switches".to_string()],
                );
                self.switches_changed();
            }
            Ok(json!({
                "source": "frigate",
                "configured": true,
                "cameras": self.cameras_json(&cameras),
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
                if let Some(ephemeral) = body.get("ephemeral") {
                    task = Some(fnp_config::typed::ScheduledSummary {
                        id: task_id.clone(),
                        enabled: true,
                        times: vec![],
                        repeat_type: "daily".to_string(),
                        weekdays: vec![],
                        content_counts: ephemeral
                            .get("content_counts")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true),
                        content_snapshots: false,
                        content_heartbeat: ephemeral
                            .get("content_heartbeat")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true),
                        targets: vec![],
                        simple_managed: true,
                        legacy_derived: false,
                    });
                }
            }
            let Some(mut task) = task else {
                return Err(ServiceError::not_found(format!(
                    "summary task {task_id} not found"
                )));
            };
            if let Some(content) = body.get("content") {
                if let Some(v) = content.get("counts").and_then(|v| v.as_bool()) {
                    task.content_counts = v;
                }
                if let Some(v) = content.get("heartbeat").and_then(|v| v.as_bool()) {
                    task.content_heartbeat = v;
                }
                if let Some(v) = content.get("snapshots").and_then(|v| v.as_bool()) {
                    task.content_snapshots = v;
                }
            }
            Ok(self.run_summary_task(&task, None, true).await)
        })
    }

    fn summaries(&self) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let typed = self.typed();
            let schedule = lock(&self.schedule);
            let summaries: Vec<JsonValue> = typed
                .general
                .scheduled_summaries
                .iter()
                .map(|task| {
                    json!({
                        "id": task.id,
                        "enabled": task.enabled,
                        "times": task.times,
                        "repeat_type": task.repeat_type,
                        "weekdays": task.weekdays,
                        "content": {
                            "counts": task.content_counts,
                            "snapshots": task.content_snapshots,
                            "heartbeat": task.content_heartbeat,
                        },
                        "targets": task.targets.iter().map(|t| json!({
                            "provider": t.provider, "index": t.index,
                        })).collect::<Vec<_>>(),
                        "simple_managed": task.simple_managed,
                        "legacy_derived": task.legacy_derived,
                        "last_summary_at": schedule.last_summary_at.get(&task.id),
                        "fired_slots": schedule.fired_slots.get(&task.id).cloned().unwrap_or_default(),
                    })
                })
                .collect();
            Ok(json!({ "summaries": summaries }))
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
        // Hot-apply: MQTT fingerprint check restarts the adapter
        // when connection-relevant config changed.
        if let Some(engine) = lock(&self.self_ref)
            .as_ref()
            .and_then(|weak| weak.upgrade())
        {
            engine.restart_mqtt_if_needed(false);
            engine.reconcile_homekit(false);
            engine.reconcile_telegram_pollers();
        }
        let retention = self.typed().general.ledger_retention as usize;
        lock(&self.ledger).set_retention(retention);
    }

    fn switches_changed(&self) {
        // Two independent legs. The HomeKit diff must NOT sit
        // behind the MQTT-controls gate: with MQTT control off,
        // HomeKit (including motion EVENTs) still has to track
        // every switch/scene/sensor change.
        let typed = self.typed();
        if typed.controls_mqtt_enabled {
            for (topic, payload) in self.retained_state() {
                self.publish_mqtt(topic, payload, true);
            }
        }
        if typed.controls_homekit_enabled {
            self.sync_homekit();
        }
    }

    // ---- M2 advanced surface ----

    fn ledger_query(&self, query: JsonValue) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let parsed = ledger_query_from_json(&query);
            let (rows, total) = lock(&self.ledger).query(&parsed);
            Ok(json!({
                "records": rows.iter().map(|r| self.view_of(r)).collect::<Vec<_>>(),
                "total": total,
                "limit": parsed.limit,
                "offset": parsed.offset,
            }))
        })
    }

    fn ledger_detail(&self, id: String) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let row = lock(&self.ledger)
                .get(&id)
                .cloned()
                .ok_or_else(|| ServiceError::not_found("ledger entry not found"))?;
            let mut out = self.view_of(&row);
            if let Some(obj) = out.as_object_mut() {
                obj.insert("chain".into(), lock(&self.ledger).chain(&id));
            }
            Ok(out)
        })
    }

    fn ledger_export(&self, query: JsonValue) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let parsed = ledger_query_from_json(&query);
            let format = query
                .get("format")
                .and_then(|v| v.as_str())
                .unwrap_or("jsonl");
            let ledger = lock(&self.ledger);
            match format {
                "csv" => Ok(json!({
                    "content_type": "text/csv; charset=utf-8",
                    "filename": "ledger.csv",
                    "body": ledger.export_csv(&parsed),
                })),
                "json" => Ok(json!({
                    "content_type": "application/json",
                    "filename": "ledger.json",
                    "body": serde_json::to_string_pretty(&ledger.export_rows(&parsed))
                        .unwrap_or_default(),
                })),
                _ => Ok(json!({
                    "content_type": "application/x-ndjson",
                    "filename": "ledger.jsonl",
                    "body": ledger.export_jsonl(&parsed),
                })),
            }
        })
    }

    fn ledger_summary(&self, query: JsonValue) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let parsed = ledger_query_from_json(&query);
            Ok(lock(&self.ledger).summary(&parsed))
        })
    }

    /// Structured ask over the ledger (no GenAI): explicit filters
    /// win; otherwise a small keyword intent parse over the
    /// question. The answer always states `genai_used: false`.
    fn ask(&self, body: JsonValue) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let question = body
                .get("question")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let window_hours = body
                .get("window_hours")
                .and_then(|v| v.as_i64())
                .unwrap_or(24)
                .clamp(1, 24 * 30);
            let now = now_unix();
            let mut query = ledger_query_from_json(&body);
            if query.from_ts.is_none() {
                query.from_ts = Some(now - window_hours * 3600);
            }
            query.to_ts = Some(now);
            query.limit = 500;
            // Keyword intents only fill filters the caller left unset.
            let q = question.to_lowercase();
            if query.decision.is_none()
                && (q.contains("没推")
                    || q.contains("未推")
                    || q.contains("suppressed")
                    || q.contains("why"))
            {
                query.decision = Some("suppressed".to_string());
            }
            if query.kind.is_none() && (q.contains("汇总") || q.contains("summary")) {
                query.kind = Some("summary".to_string());
            }
            let ledger = lock(&self.ledger);
            let summary = ledger.summary(&query);
            let (rows, total) = ledger.query(&query);
            drop(ledger);
            let zh = self.typed().general.language.starts_with("zh");
            let answer = if zh {
                format!(
                    "过去 {window_hours} 小时内共 {total} 条记录（已发 {}、未发 {}、失败 {}）。这是结构化账本查询，未使用 GenAI。",
                    summary["sent"].as_u64().unwrap_or(0),
                    summary["suppressed"].as_u64().unwrap_or(0),
                    summary["failed"].as_u64().unwrap_or(0),
                )
            } else {
                format!(
                    "{total} records in the last {window_hours}h (sent {}, suppressed {}, failed {}). Structured ledger query; no GenAI used.",
                    summary["sent"].as_u64().unwrap_or(0),
                    summary["suppressed"].as_u64().unwrap_or(0),
                    summary["failed"].as_u64().unwrap_or(0),
                )
            };
            Ok(json!({
                "answer": answer,
                "genai_used": false,
                "question": question,
                "window_hours": window_hours,
                "total": total,
                "summary": summary,
                "sample_ids": rows.iter().take(20)
                    .filter_map(|r| r.get("id").and_then(|v| v.as_str()).map(str::to_string))
                    .collect::<Vec<_>>(),
                "records": rows.iter().take(20).map(|r| self.view_of(r)).collect::<Vec<_>>(),
            }))
        })
    }

    fn feedback_mark(&self, body: JsonValue) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let verdict = body
                .get("verdict")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            if !matches!(verdict.as_str(), "useful" | "false_alarm" | "") {
                return Err(ServiceError::bad_request(
                    "verdict must be useful, false_alarm or empty (withdraw)",
                ));
            }
            let ledger_id = body
                .get("ledger_id")
                .or_else(|| body.get("id"))
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let mut review_id = body
                .get("review_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let row = if !ledger_id.is_empty() {
                lock(&self.ledger).get(&ledger_id).cloned()
            } else if !review_id.is_empty() {
                lock(&self.ledger).review_alert(&review_id).cloned()
            } else {
                None
            };
            let Some(row) = row else {
                return Err(ServiceError::not_found(
                    "ledger entry / review not found for feedback",
                ));
            };
            if review_id.is_empty() {
                review_id = row
                    .get("review_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
            }
            let row_id = row
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let camera = row
                .get("camera")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let label = row
                .get("label")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let zones: Vec<String> = row
                .get("zones")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let source = body
                .get("source")
                .and_then(|v| v.as_str())
                .unwrap_or("api")
                .to_string();
            let stored = lock(&self.feedback)
                .mark(
                    now_unix(),
                    &review_id,
                    &row_id,
                    &verdict,
                    &camera,
                    &label,
                    &zones,
                    &source,
                )
                .map_err(|e| ServiceError::unavailable(e.to_string()))?;
            // Mirror onto the ledger row so list views show it.
            let mut fields = Map::new();
            fields.insert(
                "feedback".into(),
                if verdict.is_empty() {
                    JsonValue::Null
                } else {
                    json!(verdict)
                },
            );
            let _ = lock(&self.ledger).update_fields(&row_id, &fields);
            Ok(json!({
                "ok": true,
                "review_id": review_id,
                "ledger_id": row_id,
                "verdict": if verdict.is_empty() { JsonValue::Null } else { json!(verdict) },
                "mark": stored,
            }))
        })
    }

    fn feedback_noise(&self, query: JsonValue) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let typed = self.typed();
            let window_days = query
                .get("window_days")
                .and_then(|v| v.as_i64())
                .unwrap_or(typed.advanced.feedback_window_days)
                .clamp(1, 365);
            let min_samples = query
                .get("min_samples")
                .and_then(|v| v.as_i64())
                .unwrap_or(typed.advanced.feedback_min_samples)
                .max(1);
            let now = now_unix();
            let alert_total = lock(&self.ledger).alert_count(now - window_days * 86400, now);
            let mut report = lock(&self.feedback).noise_report(
                now,
                window_days,
                min_samples,
                alert_total,
                |ts| local_now(ts).minute_of_day / 60,
            );
            if let Some(obj) = report.as_object_mut() {
                obj.insert("enabled".into(), json!(typed.advanced.feedback_enabled));
            }
            Ok(report)
        })
    }

    fn mute_get(&self) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move { Ok(lock(&self.mute).view(now_unix())) })
    }

    fn mute_set(&self, body: JsonValue) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let now = now_unix();
            let action = body
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let scope = body
                .get("scope")
                .and_then(|v| v.as_str())
                .unwrap_or("camera")
                .to_string();
            let camera = body
                .get("camera")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let reason = body
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or(&action)
                .to_string();
            let minutes = body.get("minutes").and_then(|v| v.as_i64());
            let until = body.get("until").and_then(|v| v.as_i64());
            {
                let mut mute = lock(&self.mute);
                match action.as_str() {
                    "snooze" => {
                        if camera.is_empty() {
                            return Err(ServiceError::bad_request("snooze needs camera"));
                        }
                        mute.set_camera(&camera, now + 30 * 60, "snooze");
                    }
                    "silence" => {
                        if camera.is_empty() {
                            return Err(ServiceError::bad_request("silence needs camera"));
                        }
                        mute.set_camera(&camera, now + 3600, "silence");
                    }
                    "silence_morning" => {
                        let until = crate::actions::silence_morning_until(now);
                        if camera.is_empty() {
                            mute.set_global(until, "silence_morning");
                        } else {
                            mute.set_camera(&camera, until, "silence_morning");
                        }
                    }
                    "silence_all" => mute.set_global(now + 3600, "silence_all"),
                    "restore" => {
                        if camera.is_empty() {
                            mute.clear_all();
                        } else {
                            mute.clear_camera(&camera);
                        }
                    }
                    _ => {
                        let until = match (until, minutes) {
                            (Some(until), _) => until,
                            (None, Some(minutes)) => now + minutes.clamp(1, 60 * 24 * 7) * 60,
                            (None, None) => {
                                return Err(ServiceError::bad_request(
                                    "mute needs action, minutes or until",
                                ));
                            }
                        };
                        if scope == "global" {
                            mute.set_global(until, &reason);
                        } else {
                            if camera.is_empty() {
                                return Err(ServiceError::bad_request("camera mute needs camera"));
                            }
                            mute.set_camera(&camera, until, &reason);
                        }
                    }
                }
                mute.save()
                    .map_err(|e| ServiceError::unavailable(e.to_string()))?;
            }
            self.record_system(
                "api",
                &format!("mute {action} {scope} {camera}"),
                vec!["mute".to_string()],
            );
            // Restore may clear the last silence layer: recap now.
            self.tick_silence_recap(now).await;
            Ok(lock(&self.mute).view(now))
        })
    }

    fn mute_clear(&self, body: JsonValue) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let now = now_unix();
            let scope = body
                .get("scope")
                .and_then(|v| v.as_str())
                .unwrap_or("all")
                .to_string();
            let camera = body
                .get("camera")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            {
                let mut mute = lock(&self.mute);
                match scope.as_str() {
                    "global" => mute.clear_global(),
                    "camera" => mute.clear_camera(&camera),
                    _ => mute.clear_all(),
                }
                mute.save()
                    .map_err(|e| ServiceError::unavailable(e.to_string()))?;
            }
            self.record_system(
                "api",
                &format!("mute cleared {scope} {camera}"),
                vec!["mute".to_string()],
            );
            self.tick_silence_recap(now).await;
            Ok(lock(&self.mute).view(now))
        })
    }

    ///改参预演: re-judge retained alert rows under a candidate
    /// config with the real funnel. Dimensions the ledger never
    /// recorded are reported unknown, never guessed. Read-only.
    fn replay_preview(&self, body: JsonValue) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let mut candidate = match body.get("candidate_config") {
                Some(value) if value.is_object() => value.clone(),
                _ => self.effective(),
            };
            if let Some(patch) = body.get("patch").and_then(|v| v.as_object()) {
                for (path, value) in patch {
                    if let Some(segs) = fnp_config::parse_path(path) {
                        fnp_config::set_json_path(&mut candidate, &segs, value.clone());
                    }
                }
            }
            let typed = fnp_config::typed::typed_from_effective(&candidate);
            let limit = body
                .get("limit")
                .and_then(|v| v.as_u64())
                .unwrap_or(200)
                .min(500) as usize;
            let window_hours = body
                .get("window_hours")
                .and_then(|v| v.as_i64())
                .unwrap_or(24 * 7)
                .clamp(1, 24 * 90);
            let now = now_unix();
            let query = LedgerQuery {
                kind: Some("alert".to_string()),
                from_ts: Some(now - window_hours * 3600),
                to_ts: Some(now),
                limit: 500,
                ..Default::default()
            };
            let mut rows = lock(&self.ledger).export_rows(&query);
            if rows.len() > limit {
                rows = rows.split_off(rows.len() - limit);
            }
            let switch_override = body.get("switches").cloned();
            let mut state = fnp_core::advanced::JudgeState::default();
            let mut counts = json!({
                "original_sent": 0, "original_suppressed": 0, "original_held": 0,
                "replay_sent": 0, "replay_suppressed": 0, "replay_held": 0,
                "replay_unknown": 0, "changed": 0,
            });
            let mut diffs: Vec<JsonValue> = Vec::new();
            let bump = |counts: &mut JsonValue, key: &str| {
                let v = counts[key].as_u64().unwrap_or(0) + 1;
                counts[key] = json!(v);
            };
            for row in &rows {
                let ts = row.get("ts").and_then(|v| v.as_i64()).unwrap_or(now);
                let camera = row
                    .get("camera")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let labels: Vec<String> = row
                    .get("labels")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .filter(|l: &Vec<String>| !l.is_empty())
                    .unwrap_or_else(|| {
                        vec![
                            row.get("label")
                                .and_then(|v| v.as_str())
                                .unwrap_or_default()
                                .to_string(),
                        ]
                    });
                let zones: Option<Vec<String>> =
                    row.get("zones").and_then(|v| v.as_array()).map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    });
                let sublabels: Option<Vec<String>> =
                    row.get("sublabels").and_then(|v| v.as_array()).map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    });
                let scores: Option<Vec<f64>> = row
                    .get("scores")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|v| v.as_f64()).collect());
                let plates: Option<Vec<String>> = row
                    .get("license_plates")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    });
                let has_snapshot = row.get("has_snapshot").and_then(|v| v.as_bool());
                let threat_known = row
                    .get("genai")
                    .and_then(|g| g.get("threat_level"))
                    .and_then(|v| v.as_str())
                    .is_some_and(|t| !t.is_empty());
                // Unknown dimensions: candidate rule needs data the
                // row never recorded.
                let mut unknown: Vec<&str> = Vec::new();
                if scores.is_none() && typed.labels_min_score > 0.0 {
                    unknown.push("score");
                }
                if sublabels.is_none()
                    && (!typed.advanced.sublabels_allow.is_empty()
                        || !typed.advanced.sublabels_block.is_empty())
                {
                    unknown.push("sublabel");
                }
                if plates.is_none() && typed.advanced.plate_enabled {
                    unknown.push("license_plate");
                }
                if has_snapshot.is_none() && typed.general.nosnap == "drop" {
                    unknown.push("has_snapshot");
                }
                if zones.is_none()
                    && (!typed.advanced.zones_allow.is_empty()
                        || !typed.advanced.zones_block.is_empty())
                {
                    unknown.push("zones");
                }
                let detections: Vec<judge::Detection> = labels
                    .iter()
                    .enumerate()
                    .map(|(i, label)| judge::Detection {
                        id: row
                            .get("event_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string(),
                        label: label.clone(),
                        sub_label: sublabels
                            .as_ref()
                            .and_then(|s| s.get(i))
                            .cloned()
                            .unwrap_or_default(),
                        score: scores.as_ref().and_then(|s| s.get(i)).copied(),
                        zones: zones.clone().unwrap_or_default(),
                        has_snapshot: has_snapshot.unwrap_or(true),
                        has_clip: row
                            .get("has_clip")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true),
                        media_known: has_snapshot.is_some(),
                        license_plate: plates
                            .as_ref()
                            .and_then(|p| p.get(i))
                            .cloned()
                            .unwrap_or_default(),
                        ..Default::default()
                    })
                    .collect();
                let genai = row.get("genai").and_then(|g| {
                    if g.is_null() {
                        None
                    } else {
                        Some(judge::GenAiMeta {
                            title: g
                                .get("title")
                                .and_then(|v| v.as_str())
                                .unwrap_or_default()
                                .to_string(),
                            summary: g
                                .get("summary")
                                .and_then(|v| v.as_str())
                                .unwrap_or_default()
                                .to_string(),
                            threat_level: g
                                .get("threat_level")
                                .and_then(|v| v.as_str())
                                .unwrap_or_default()
                                .to_string(),
                            confidence: g
                                .get("confidence")
                                .and_then(|v| v.as_str())
                                .unwrap_or_default()
                                .to_string(),
                            ..Default::default()
                        })
                    }
                });
                let event = ReviewEvent {
                    review_id: row
                        .get("review_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    camera: camera.clone(),
                    severity: row
                        .get("severity")
                        .and_then(|v| v.as_str())
                        .unwrap_or("alert")
                        .to_string(),
                    message_type: "new".to_string(),
                    detections,
                    zones: zones.clone().unwrap_or_default(),
                    audio: row
                        .get("audio")
                        .and_then(|v| v.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default(),
                    start_time: ts as f64,
                    end_time: None,
                    thumb_path: String::new(),
                    genai,
                };
                let mut cfg = self.judge_config_from(&typed, &candidate, &event, ts, "", 0.0);
                if let Some(overrides) = switch_override.as_ref().and_then(|v| v.as_object()) {
                    if let Some(v) = overrides.get("global").and_then(|v| v.as_bool()) {
                        cfg.global_enabled = v;
                    }
                    if let Some(v) = overrides.get("instant").and_then(|v| v.as_bool()) {
                        cfg.instant_enabled = v;
                    }
                    if let Some(v) = overrides
                        .get(&format!("camera_{camera}"))
                        .and_then(|v| v.as_bool())
                    {
                        cfg.camera_switch_enabled = Some(v);
                    }
                }
                // Threat unknown + threat-bounded routing: evaluate
                // both extremes; disagreement = unknown.
                let threat_bounded = typed
                    .advanced
                    .routing_rules
                    .iter()
                    .any(|r| r.enabled && (r.min_threat.is_some() || r.max_threat.is_some()));
                let decision = if !threat_known && threat_bounded {
                    let mut low_event = event.clone();
                    low_event.genai = Some(judge::GenAiMeta {
                        threat_level: "0".to_string(),
                        ..Default::default()
                    });
                    let mut high_event = event.clone();
                    high_event.genai = Some(judge::GenAiMeta {
                        threat_level: "2".to_string(),
                        ..Default::default()
                    });
                    let mut probe_state = state.clone();
                    let low = fnp_core::advanced::judge_full(&low_event, &cfg, &mut probe_state);
                    let mut probe_state = state.clone();
                    let high = fnp_core::advanced::judge_full(&high_event, &cfg, &mut probe_state);
                    if low.send != high.send || low.held != high.held {
                        unknown.push("threat");
                    }
                    fnp_core::advanced::judge_full(&event, &cfg, &mut state)
                } else {
                    fnp_core::advanced::judge_full(&event, &cfg, &mut state)
                };
                let original = row
                    .get("decision")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                match original.as_str() {
                    "sent" | "partial" => bump(&mut counts, "original_sent"),
                    "held" => bump(&mut counts, "original_held"),
                    _ => bump(&mut counts, "original_suppressed"),
                }
                let replay = if !unknown.is_empty() {
                    bump(&mut counts, "replay_unknown");
                    "unknown"
                } else if decision.send {
                    bump(&mut counts, "replay_sent");
                    "sent"
                } else if decision.held {
                    bump(&mut counts, "replay_held");
                    "held"
                } else {
                    bump(&mut counts, "replay_suppressed");
                    "suppressed"
                };
                let original_class = match original.as_str() {
                    "sent" | "partial" => "sent",
                    "held" => "held",
                    _ => "suppressed",
                };
                if replay != original_class {
                    bump(&mut counts, "changed");
                    if diffs.len() < 100 {
                        diffs.push(json!({
                            "id": row.get("id"),
                            "review_id": row.get("review_id"),
                            "camera": camera,
                            "label": labels.first(),
                            "ts": ts,
                            "original": original,
                            "original_reason": row.get("reason_code"),
                            "replay": replay,
                            "replay_reason": decision.reason_code,
                            "replay_detail": decision.detail,
                            "unknown_dimensions": unknown,
                        }));
                    }
                }
            }
            Ok(json!({
                "total": rows.len(),
                "window_hours": window_hours,
                "counts": counts,
                "diffs": diffs,
                "read_only": true,
                "note": "unknown = candidate rule needs a dimension the ledger row never recorded; not guessed",
            }))
        })
    }

    fn controls_mqtt(&self) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let typed = self.typed();
            let prefix = typed.controls_topic_prefix.clone();
            // retained_state() re-locks switches; never hold the
            // guard across it (std Mutex deadlock).
            let discovery_topics: Vec<String> = {
                let switches = lock(&self.switches);
                fnp_store::ha_discovery_messages(&switches, &prefix)
                    .iter()
                    .map(|(topic, _)| topic.clone())
                    .collect()
            };
            let retained: Vec<JsonValue> = self
                .retained_state()
                .iter()
                .map(|(topic, payload)| {
                    json!({
                        "topic": topic,
                        "payload": String::from_utf8_lossy(payload),
                        "retain": true,
                    })
                })
                .collect();
            Ok(json!({
                "enabled": typed.controls_mqtt_enabled,
                "prefix": prefix,
                "available_topic": format!("{prefix}/available"),
                "switch_state_topic": format!("{prefix}/switch/{{slug}}/state"),
                "switch_set_topic": format!("{prefix}/switch/{{slug}}/set"),
                "scene_state_topic": format!("{prefix}/scene/{{slug}}/state"),
                "scene_set_topic": format!("{prefix}/scene/{{slug}}/set"),
                "sensor_motion_topic": format!("{prefix}/sensor/{{camera}}/motion"),
                "ha_discovery_topics": discovery_topics,
                "retained": retained,
                "mqtt": self.mqtt_health_json(),
            }))
        })
    }

    fn ack(&self, body: JsonValue) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let now = now_unix();
            let ledger_id = body
                .get("ledger_id")
                .or_else(|| body.get("id"))
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let mut review_id = body
                .get("review_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            if review_id.is_empty() && !ledger_id.is_empty() {
                if let Some(row) = lock(&self.ledger).get(&ledger_id).cloned() {
                    review_id = row
                        .get("review_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                }
            }
            if review_id.is_empty() {
                return Err(ServiceError::bad_request(
                    "ack needs review_id or ledger_id",
                ));
            }
            let cancelled_held = {
                let mut store = lock(&self.judge_state);
                store.state.acked.insert(review_id.clone(), now);
                let before = store.state.held.len();
                store.state.held.retain(|h| h.review_id != review_id);
                store.state.reremind.retain(|c| c.review_id != review_id);
                if let Err(e) = store.save() {
                    tracing::error!(error = %e, "judge state save failed");
                }
                before - store.state.held.len()
            };
            if cancelled_held > 0 {
                let mut entry = LedgerEntry {
                    ts: now,
                    kind: "action".to_string(),
                    decision: "suppressed".to_string(),
                    reason_code: Some("acked_suppressed".to_string()),
                    review_id: review_id.clone(),
                    title: "held alert cancelled by ack".to_string(),
                    source: "api".to_string(),
                    ..LedgerEntry::default()
                };
                entry.extra.insert("action".into(), json!("ack"));
                self.record(entry);
            }
            if !ledger_id.is_empty() {
                let mut fields = Map::new();
                fields.insert("acked".into(), json!(true));
                fields.insert("acked_at".into(), json!(now));
                let _ = lock(&self.ledger).update_fields(&ledger_id, &fields);
            }
            self.sync_ack_copies(&review_id).await;
            Ok(json!({
                "ok": true,
                "review_id": review_id,
                "acked_at": now,
                "cancelled_held": cancelled_held,
            }))
        })
    }

    fn scene_activated(&self, _slug: &str, frigate_profile: Option<String>) {
        if let Some(profile) = frigate_profile {
            let prefix = self.typed().frigate.mqtt_topic_prefix.clone();
            let payload = if profile.is_empty() {
                "none".to_string()
            } else {
                profile
            };
            self.publish_mqtt(format!("{prefix}/profile/set"), payload.into_bytes(), false);
        }
        self.switches_changed();
    }

    // ---- M3 integration hooks ----

    fn frigate_profile_set(&self, name: String) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let connected = {
                let slot = lock(&self.mqtt);
                slot.handle.is_some() && lock(&slot.health).state == mqtt::MqttState::Connected
            };
            if !connected {
                // API layer falls back to a one-shot connection.
                return Err(ServiceError::new(
                    503,
                    "profile_publish_not_wired",
                    "runtime MQTT connection is not connected",
                ));
            }
            let prefix = self.typed().frigate.mqtt_topic_prefix.clone();
            let payload = if name.is_empty() {
                "none".to_string()
            } else {
                name.clone()
            };
            if self.publish_mqtt(format!("{prefix}/profile/set"), payload.into_bytes(), false) {
                Ok(json!({"status": "ok", "name": name, "via": "runtime_mqtt"}))
            } else {
                Err(ServiceError::new(
                    503,
                    "profile_publish_not_wired",
                    "runtime MQTT publish queue unavailable",
                ))
            }
        })
    }

    fn classification_states(&self) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let states = lock(&self.judge_state)
                .state
                .classification_state
                .iter()
                .map(|(key, state)| {
                    let (camera, model) = key
                        .split_once('/')
                        .map(|(c, m)| (c.to_string(), m.to_string()))
                        .unwrap_or_else(|| (key.clone(), String::new()));
                    json!({"camera": camera, "model": model, "state": state})
                })
                .collect::<Vec<_>>();
            Ok(json!(states))
        })
    }

    fn state_restored(&self, homekit_replaced: bool) {
        // Backup restore / sealed import landed on disk: reload
        // the timed-mute layer from where the restore wrote it.
        // stats/templates have no in-memory engine copy (templates
        // render from config profile strings).
        match fnp_store::MuteStore::load_file(self.data_dir.join("mute.json")) {
            Ok(mute) => {
                *lock(&self.mute) = mute;
                tracing::info!("state restored: mute layer reloaded");
            }
            Err(e) => {
                tracing::error!(error = %e, "state restored but mute reload failed; restart to apply");
            }
        }
        if let Some(engine) = lock(&self.self_ref)
            .as_ref()
            .and_then(|weak| weak.upgrade())
        {
            if homekit_replaced {
                // Sealed import swapped the pairing identity:
                // restart the bridge onto it (new setup code /
                // pairing set; sf follows the imported pairings).
                tracing::info!("state restored: restarting HomeKit bridge onto imported identity");
                engine.reconcile_homekit(true);
            } else {
                // Plain backup restore: pairing identity is
                // untouched, the switches table may have changed
                // wholesale — one full diff reconciles (c# bumps
                // only if the structure actually changed).
                engine.reconcile_homekit(false);
                engine.sync_homekit();
            }
            engine.reconcile_telegram_pollers();
        }
    }

    fn delivery_queue(&self) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move { Ok(self.delivery_queue_snapshot()) })
    }

    fn delivery_queue_retry(&self, id: String) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move { self.delivery_queue_retry(&id).map_err(queue_service_error) })
    }

    fn delivery_queue_cancel(&self, id: String) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move { self.delivery_queue_cancel(&id).map_err(queue_service_error) })
    }

    fn monitor_test(&self) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            self.monitor_test_ping()
                .await
                .map_err(|message| ServiceError::new(400, "monitor_not_configured", message))
        })
    }

    fn action_callback(&self, token: String) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            match self.apply_signed_action_token(&token).await {
                Ok(state) => Ok(serde_json::to_value(state).unwrap_or_else(|_| json!({}))),
                Err(message) => Err(ServiceError::new(401, "invalid_action_token", message)),
            }
        })
    }

    fn actions_status(&self) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move { Ok(self.actions_status_json()) })
    }

    fn homekit_public(&self) -> JsonValue {
        serde_json::to_value(self.homekit_public_status())
            .unwrap_or_else(|_| json!({"available": false, "status": "unavailable"}))
    }

    fn homekit_detail(&self) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move { Ok(self.homekit_detail_json()) })
    }

    fn homekit_stop_for_import(&self) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            self.stop_homekit_for_import()
                .await
                .map(|()| json!({"status": "ok"}))
                .map_err(fnp_api::ServiceError::unavailable)
        })
    }

    fn homekit_forget_pairings(&self) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move { self.homekit_forget_pairings() })
    }

    fn homekit_reset_identity(&self) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move { self.homekit_reset_identity() })
    }

    fn switch_deleted(&self, kind: &str, slug: &str) {
        let typed = self.typed();
        if typed.controls_mqtt_enabled {
            for (topic, payload) in
                fnp_store::clear_messages(&typed.controls_topic_prefix, kind, slug)
            {
                self.publish_mqtt(topic, payload, true);
            }
        }
        self.switches_changed();
    }
}

#[cfg(test)]
mod template_context_tests {
    use super::*;

    fn field_names(v: &fnp_core::template::Value) -> Vec<String> {
        match v {
            fnp_core::template::Value::Struct(pairs) => {
                pairs.iter().map(|(k, _)| k.clone()).collect()
            }
            _ => panic!("expected struct"),
        }
    }

    #[test]
    fn template_context_matches_go_field_order() {
        let typed = fnp_config::typed::typed_from_effective(&json!({}));
        let event = ReviewEvent {
            review_id: "r1".into(),
            camera: "front".into(),
            severity: "alert".into(),
            message_type: "new".into(),
            detections: vec![judge::Detection {
                id: "e1".into(),
                label: "person".into(),
                score: Some(0.9),
                has_snapshot: true,
                media_known: true,
                ..Default::default()
            }],
            start_time: 1000.0,
            ..Default::default()
        };
        let ctx = template_context(&event, &typed, Some(14), true, false);
        assert_eq!(
            field_names(&ctx),
            [
                "Area",
                "Box",
                "Camera",
                "Data",
                "EndTime",
                "FalsePositive",
                "HasClip",
                "HasSnapshot",
                "ID",
                "Label",
                "PlusID",
                "Ratio",
                "Region",
                "RetainIndefinitely",
                "StartTime",
                "SubLabel",
                "Thumbnail",
                "TopScore",
                "Zones",
                "CurrentZones",
                "EnteredZones",
                "Extra",
            ]
        );
        let fnp_core::template::Value::Struct(pairs) = &ctx else {
            panic!("struct")
        };
        let extra = &pairs.iter().find(|(k, _)| k == "Extra").unwrap().1;
        assert_eq!(field_names(extra).len(), 31);
        assert_eq!(field_names(extra)[0], "FormattedTime");
        assert_eq!(field_names(extra)[30], "IsTest");
        let data = &pairs.iter().find(|(k, _)| k == "Data").unwrap().1;
        assert_eq!(
            field_names(data),
            [
                "Attributes",
                "Box",
                "Region",
                "Score",
                "TopScore",
                "Type",
                "RecognizedLicensePlate",
                "RecognizedLicensePlateScore",
                "Description",
            ]
        );
        // Empty zones render as Go nil slice, IsGenAIUpdate wired.
        let zones = &pairs.iter().find(|(k, _)| k == "Zones").unwrap().1;
        assert!(matches!(zones, fnp_core::template::Value::NilList));
        let rendered = fnp_core::template::render(
            "{{ .ID }} {{ .StartTime }} {{ .Extra.IsGenAIUpdate }} {{ .Data.Score }}",
            &ctx,
        )
        .unwrap();
        assert_eq!(rendered, "e1 1000 true 0.9");
    }
}
