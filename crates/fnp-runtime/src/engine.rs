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
use std::collections::HashMap;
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

fn review_url(event: &ReviewEvent, public_url: &str, server: &str) -> String {
    let base = if public_url.is_empty() {
        server
    } else {
        public_url
    };
    let base = base.trim_end_matches('/');
    if base.is_empty() {
        String::new()
    } else {
        format!("{base}/review?id={}", event.review_id)
    }
}

pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Local wall clock for scheduling/quiet windows. `TZ` as an IANA
/// name wins; otherwise the host local zone.
pub fn local_now(unix: i64) -> LocalNow {
    use chrono::{Datelike, TimeZone, Timelike};
    let dt = chrono::DateTime::from_timestamp(unix, 0).unwrap_or_else(chrono::Utc::now);
    let (date_days, weekday, minute) = if let Ok(tz_name) = std::env::var("TZ") {
        if let Ok(tz) = tz_name.parse::<chrono_tz::Tz>() {
            let local = tz.from_utc_datetime(&dt.naive_utc());
            (
                local.date_naive().num_days_from_ce() as i64,
                local.weekday().number_from_monday() as i64,
                (local.hour() * 60 + local.minute()) as i64,
            )
        } else {
            let local = dt.with_timezone(&chrono::Local);
            (
                local.date_naive().num_days_from_ce() as i64,
                local.weekday().number_from_monday() as i64,
                (local.hour() * 60 + local.minute()) as i64,
            )
        }
    } else {
        let local = dt.with_timezone(&chrono::Local);
        (
            local.date_naive().num_days_from_ce() as i64,
            local.weekday().number_from_monday() as i64,
            (local.hour() * 60 + local.minute()) as i64,
        )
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
    if let Ok(tz_name) = std::env::var("TZ") {
        if let Ok(tz) = tz_name.parse::<chrono_tz::Tz>() {
            return dt
                .with_timezone(&tz)
                .format("%Y-%m-%d %H:%M:%S %z %Z")
                .to_string();
        }
    }
    dt.with_timezone(&chrono::Local)
        .format("%Y-%m-%d %H:%M:%S %z %Z")
        .to_string()
}

#[derive(Default)]
struct ChannelHealth {
    last_status: String,
    last_at: i64,
    last_code: Option<String>,
    last_message: Option<String>,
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
    data_dir: PathBuf,
    started_at: i64,
    default_mode: &'static str,
    mqtt: Mutex<MqttSlot>,
    channel_health: Mutex<HashMap<String, ChannelHealth>>,
    cameras_cache: Mutex<Option<(i64, Vec<fnp_frigate::CameraInfo>)>>,
    signal_counts: Mutex<HashMap<String, u64>>,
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
            ..MqttConfig::default()
        })
    }

    fn retained_state(&self) -> Vec<(String, Vec<u8>)> {
        let typed = self.typed();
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
            Some(c) => format!(
                "{}:{}:{}:{}:{}:{}",
                c.host,
                c.port,
                c.username,
                if c.password.is_empty() { "" } else { "***" },
                c.topic_prefix,
                c.client_id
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
        judge::JudgeConfig {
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

impl Engine {
    /// Change notification full chain: dedupe -> judge -> snapshot
    /// (late-ready retry) -> eligible channels -> ledger.
    pub async fn handle_review(&self, event: ReviewEvent) {
        let now = now_unix();
        // Dedupe: one alert entry per review per severity class.
        // update/end duplicates after the first alert are skipped
        // without polluting summary counts.
        {
            let ledger = lock(&self.ledger);
            if let Some(prev) = ledger.review_alert(&event.review_id) {
                let prev_detection =
                    prev.get("reason_code").and_then(|v| v.as_str()) == Some("detection_only");
                let upgrade = prev_detection && event.severity == "alert";
                if !upgrade && event.message_type != "genai" {
                    return;
                }
            }
        }
        if event.message_type == "genai" {
            self.handle_genai(&event, now).await;
            return;
        }
        let cfg = self.judge_config(&event);
        let decision = judge::judge_instant(&event, &cfg);
        let labels = event.labels();
        let mut entry = LedgerEntry {
            ts: now,
            kind: "alert".to_string(),
            camera: event.camera.clone(),
            label: labels.first().cloned().unwrap_or_default(),
            labels: labels.clone(),
            review_id: event.review_id.clone(),
            event_id: representative_id(&event),
            title: format!("{} · {}", event.camera, labels.join(", ")),
            gates: serde_json::to_value(&decision.gates).unwrap_or_else(|_| json!([])),
            source: "mqtt".to_string(),
            ..LedgerEntry::default()
        };
        if !decision.send {
            entry.decision = "suppressed".to_string();
            entry.reason_code = decision.reason_code.clone();
            entry.detail = decision.detail.clone();
            self.record(entry);
            return;
        }
        // Snapshot fetch (late-ready retry); failure never blocks text.
        let typed = self.typed();
        let (snapshot, snapshot_url, snapshot_note) = if typed.general.attach_snapshot {
            self.fetch_snapshot(&event).await
        } else {
            (None, None, None)
        };
        let message = self.build_alert_message(&event, snapshot, snapshot_url);
        let (deliveries, any_sent, any_failed, any_eligible) =
            self.dispatch(&message, &event.camera, &labels).await;
        entry.deliveries = json!(deliveries);
        entry.decision = if any_sent && any_failed {
            "partial"
        } else if any_sent {
            "sent"
        } else if any_eligible {
            "failed"
        } else {
            "suppressed"
        }
        .to_string();
        if entry.decision == "failed" {
            entry.reason_code = Some("provider_failed".to_string());
        }
        if entry.decision == "suppressed" {
            entry.reason_code = Some("no_eligible_provider".to_string());
            entry.detail = "no enabled eligible channel".to_string();
        }
        if let Some(note) = snapshot_note {
            entry.detail = if entry.detail.is_empty() {
                note
            } else {
                format!("{}; {note}", entry.detail)
            };
        }
        self.record(entry);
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
        let public_base = if typed.frigate.public_url.is_empty() {
            typed.frigate.server.trim_end_matches('/').to_string()
        } else {
            typed.frigate.public_url.trim_end_matches('/').to_string()
        };
        let url = if public_base.is_empty() {
            None
        } else {
            Some(format!("{public_base}/api/events/{event_id}/snapshot.jpg"))
        };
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
                        url,
                        Some(format!("snapshot unavailable ({}): {}", f.code, f.message)),
                    ),
                }
            }
            Err(f) => (
                None,
                url,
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
            link_url: review_url(event, &typed.frigate.public_url, &typed.frigate.server),
            review_id: event.review_id.clone(),
            event_id: representative_id(event),
            camera: event.camera.clone(),
            labels: labels.clone(),
            is_test: false,
            template_context: Some(template_context(event, &typed)),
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
    ) -> (Vec<JsonValue>, bool, bool, bool) {
        let minute = local_now(now_unix()).minute_of_day;
        let gates = lock(&self.switches).gates().to_vec();
        let opts = self.send_options();
        let mut deliveries = Vec::new();
        let (mut any_sent, mut any_failed, mut any_eligible) = (false, false, false);
        for profile in self.profiles() {
            if !profile.enabled {
                continue;
            }
            if !fnp_core::channel_enabled(&gates, &profile.provider, profile.index) {
                let outcome =
                    DeliveryOutcome::skipped(&profile, "channel_switch_off: channel switch is off");
                self.note_channel_health(&outcome);
                deliveries.push(outcome.to_json());
                continue;
            }
            if let Some(detail) = profile.filters().exclusion(camera, labels, minute) {
                let outcome =
                    DeliveryOutcome::skipped(&profile, format!("provider_filter: {detail}"));
                self.note_channel_health(&outcome);
                deliveries.push(outcome.to_json());
                continue;
            }
            any_eligible = true;
            let outcome = fnp_channels::send(&profile, message, &opts).await;
            match outcome.status {
                DeliveryStatus::Sent => any_sent = true,
                DeliveryStatus::Failed => any_failed = true,
                DeliveryStatus::UnsupportedM1 => {}
                DeliveryStatus::Skipped => {}
            }
            self.note_channel_health(&outcome);
            deliveries.push(outcome.to_json());
        }
        (deliveries, any_sent, any_failed, any_eligible)
    }

    async fn handle_genai(&self, event: &ReviewEvent, now: i64) {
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
            parent_id: parent.as_ref().map(|(id, _)| id.clone()),
            title: event
                .genai
                .as_ref()
                .map(|g| g.title.clone())
                .unwrap_or_default(),
            source: "mqtt".to_string(),
            ..LedgerEntry::default()
        };
        let parent_sent = matches!(
            parent.as_ref().map(|(_, d)| d.as_str()),
            Some("sent") | Some("partial")
        );
        if !parent_sent {
            entry.decision = "suppressed".to_string();
            entry.reason_code = Some("no_eligible_provider".to_string());
            entry.detail = "original alert was not sent; GenAI update not pushed".into();
            self.record(entry);
            return;
        }
        let typed = self.typed();
        let genai = event.genai.clone().unwrap_or_default();
        let message = ChannelMessage {
            title: if genai.title.is_empty() {
                format!("{} · {}", event.camera, labels.join(", "))
            } else {
                genai.title.clone()
            },
            body: genai.summary.clone(),
            snapshot: None,
            snapshot_url: None,
            link_url: review_url(event, &typed.frigate.public_url, &typed.frigate.server),
            review_id: event.review_id.clone(),
            event_id: representative_id(event),
            camera: event.camera.clone(),
            labels: labels.clone(),
            is_test: false,
            template_context: None,
            general_title: typed.general.title.clone(),
            language: typed.general.language.clone(),
            attach_snapshot: false,
            priority: None,
            webhook_extra: json!({"genai": true, "threat_level": genai.threat_level})
                .as_object()
                .cloned()
                .unwrap_or_default(),
        };
        let (deliveries, any_sent, any_failed, any_eligible) =
            self.dispatch(&message, &event.camera, &labels).await;
        entry.deliveries = json!(deliveries);
        entry.decision = if any_sent && any_failed {
            "partial"
        } else if any_sent {
            "sent"
        } else if any_eligible {
            "failed"
        } else {
            "suppressed"
        }
        .to_string();
        if entry.decision == "failed" {
            entry.reason_code = Some("provider_failed".to_string());
        }
        self.record(entry);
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
            for slot in judge::due_slots(&summary_task, &local, &fired) {
                self.run_summary_task(task, Some(&slot), false).await;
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
            entry.detail = gate_decision.detail.clone();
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
        let (deliveries, any_sent, any_failed, any_eligible) =
            self.dispatch_summary(&message, &task.targets).await;
        entry.deliveries = json!(deliveries);
        entry.decision = if any_sent && any_failed {
            "partial"
        } else if any_sent {
            "sent"
        } else if any_eligible {
            "failed"
        } else {
            "suppressed"
        }
        .to_string();
        if entry.decision == "failed" {
            entry.reason_code = Some("provider_failed".to_string());
        }
        if entry.decision == "suppressed" {
            entry.reason_code = Some("no_eligible_provider".to_string());
        }
        if any_sent {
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
        let event_id = {
            let ledger = lock(&self.ledger);
            ledger
                .recent_changes(50)
                .into_iter()
                .find(|e| {
                    e.get("kind").and_then(|v| v.as_str()) == Some("alert")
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
        let typed = self.typed();
        let public_base = if typed.frigate.public_url.is_empty() {
            typed.frigate.server.trim_end_matches('/').to_string()
        } else {
            typed.frigate.public_url.trim_end_matches('/').to_string()
        };
        let url = if public_base.is_empty() {
            None
        } else {
            Some(format!("{public_base}/api/events/{event_id}/snapshot.jpg"))
        };
        match self.frigate_client() {
            Ok(client) => match client
                .snapshot(&event_id, "", 2, self.snapshot_interval())
                .await
            {
                Ok(bytes) => (Some(bytes), url),
                Err(_) => (None, url),
            },
            Err(_) => (None, url),
        }
    }

    async fn dispatch_summary(
        &self,
        message: &ChannelMessage,
        targets: &[fnp_config::typed::Target],
    ) -> (Vec<JsonValue>, bool, bool, bool) {
        let gates = lock(&self.switches).gates().to_vec();
        let opts = self.send_options();
        let mut deliveries = Vec::new();
        let (mut any_sent, mut any_failed, mut any_eligible) = (false, false, false);
        for profile in self.profiles() {
            if !profile.enabled {
                continue;
            }
            if !targets.is_empty()
                && !targets
                    .iter()
                    .any(|t| t.provider == profile.provider && t.index == profile.index as i64)
            {
                continue;
            }
            if !fnp_core::channel_enabled(&gates, &profile.provider, profile.index) {
                let outcome =
                    DeliveryOutcome::skipped(&profile, "channel_switch_off: channel switch is off");
                self.note_channel_health(&outcome);
                deliveries.push(outcome.to_json());
                continue;
            }
            any_eligible = true;
            let outcome = fnp_channels::send(&profile, message, &opts).await;
            match outcome.status {
                DeliveryStatus::Sent => any_sent = true,
                DeliveryStatus::Failed => any_failed = true,
                _ => {}
            }
            self.note_channel_health(&outcome);
            deliveries.push(outcome.to_json());
        }
        (deliveries, any_sent, any_failed, any_eligible)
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
) -> fnp_core::template::Value {
    use fnp_core::template::Value;
    let labels = event.labels();
    let first = event.detections.first();
    let score = first.and_then(|d| d.score).unwrap_or(0.0);
    let area = 0.0;
    let mut extra_fields: Vec<(String, Value)> = vec![
        ("Camera".into(), Value::Str(event.camera.clone())),
        (
            "Label".into(),
            Value::Str(labels.first().cloned().unwrap_or_default()),
        ),
        (
            "Labels".into(),
            Value::List(labels.iter().map(|l| Value::Str(l.clone())).collect()),
        ),
        ("Score".into(), Value::Float(score)),
        ("Area".into(), Value::Float(area)),
        (
            "FormattedTime".into(),
            Value::Str(formatted_time(event.start_time as i64)),
        ),
        ("ReviewID".into(), Value::Str(event.review_id.clone())),
        ("EventID".into(), Value::Str(representative_id(event))),
        ("Severity".into(), Value::Str(event.severity.clone())),
        (
            "Zones".into(),
            Value::List(event.zones.iter().map(|z| Value::Str(z.clone())).collect()),
        ),
        (
            "SnapshotURL".into(),
            Value::Str(format!(
                "{}/api/events/{}/snapshot.jpg",
                typed.frigate.server.trim_end_matches('/'),
                representative_id(event)
            )),
        ),
        (
            "ReviewURL".into(),
            Value::Str(review_url(
                event,
                &typed.frigate.public_url,
                &typed.frigate.server,
            )),
        ),
    ];
    if let Some(genai) = &event.genai {
        extra_fields.push(("GenAITitle".into(), Value::Str(genai.title.clone())));
        extra_fields.push(("GenAISummary".into(), Value::Str(genai.summary.clone())));
        extra_fields.push((
            "GenAIThreatLevel".into(),
            Value::Str(genai.threat_level.clone()),
        ));
    }
    let data = Value::Struct(vec![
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
        (
            "objects".into(),
            Value::List(labels.iter().map(|l| Value::Str(l.clone())).collect()),
        ),
        (
            "zones".into(),
            Value::List(event.zones.iter().map(|z| Value::Str(z.clone())).collect()),
        ),
        ("start_time".into(), Value::Float(event.start_time)),
        (
            "end_time".into(),
            Value::Float(event.end_time.unwrap_or(0.0)),
        ),
        ("severity".into(), Value::Str(event.severity.clone())),
        ("thumb_path".into(), Value::Str(String::new())),
    ]);
    Value::Struct(vec![
        ("ID".into(), Value::Str(event.review_id.clone())),
        ("Camera".into(), Value::Str(event.camera.clone())),
        (
            "Label".into(),
            Value::Str(labels.first().cloned().unwrap_or_default()),
        ),
        (
            "Labels".into(),
            Value::List(labels.iter().map(|l| Value::Str(l.clone())).collect()),
        ),
        ("Score".into(), Value::Float(score)),
        ("StartTime".into(), Value::Float(event.start_time)),
        (
            "FormattedTime".into(),
            Value::Str(formatted_time(event.start_time as i64)),
        ),
        ("Extra".into(), Value::Struct(extra_fields)),
        ("Data".into(), data),
    ])
}

fn advanced_rules_present(effective: &JsonValue) -> (bool, Vec<String>) {
    let mut categories = Vec::new();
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
    let non_empty = |v: Option<&JsonValue>| match v {
        Some(JsonValue::Array(a)) => !a.is_empty(),
        Some(JsonValue::Object(o)) => !o.is_empty(),
        Some(JsonValue::String(s)) => !s.is_empty(),
        _ => false,
    };
    if non_empty(get(&["alerts", "quiet"])) {
        categories.push("quiet".to_string());
    }
    if non_empty(get(&["alerts", "mute"])) {
        categories.push("mute".to_string());
    }
    if non_empty(get(&["alerts", "schedules"])) {
        categories.push("schedules".to_string());
    }
    if non_empty(get(&["alerts", "routing"])) {
        categories.push("routing".to_string());
    }
    if non_empty(get(&["alerts", "zones"])) {
        categories.push("zones".to_string());
    }
    if non_empty(get(&["alerts", "labels"])) {
        categories.push("labels".to_string());
    }
    (!categories.is_empty(), categories)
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
        let (zh, en) = judge::reason_text(&code);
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
            let (advanced, categories) = advanced_rules_present(&self.effective());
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
            let gates = lock(&self.switches).gates();
            let (global, instant, _) = switch_state(&gates, "");
            let ledger_len = lock(&self.ledger).len();
            Ok(json!({
                "version": fnp_core::VERSION,
                "default_mode": self.default_mode,
                "language": typed.general.language,
                "started_at": self.started_at,
                "data_dir": self.data_dir.display().to_string(),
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
                "ledger_entries": ledger_len,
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
            let cfg = fnp_frigate::FrigateConfig {
                server: get_str("server").unwrap_or_else(|| typed.frigate.server.clone()),
                username: get_str("username").unwrap_or_else(|| typed.frigate.username.clone()),
                password: get_str("password")
                    .unwrap_or_else(|| eff_str(&self.effective(), &["frigate", "password"])),
                ignoressl: body
                    .get("ignoressl")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(typed.frigate.ignoressl),
                headers: typed.frigate.headers.clone(),
                timeout: Duration::from_secs(10),
            };
            if cfg.server.is_empty() {
                return Err(ServiceError::bad_request(
                    "请先填写 Frigate 地址 (server is required)",
                ));
            }
            // Which MQTT keys are already present in config?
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
            let mqtt_user = typed.frigate.mqtt_username.clone();
            let mqtt_pass = eff_str(&effective, &["frigate", "mqtt", "password"]);
            let result = fnp_frigate::probe(cfg, &present, move |host, port| {
                let (user, pass) = (mqtt_user.clone(), mqtt_pass.clone());
                async move {
                    mqtt::trial_connect(&host, port, &user, &pass, Duration::from_secs(6)).await
                }
            })
            .await;
            // Cache cameras for the cameras endpoint.
            if !result.cameras.is_empty() {
                *lock(&self.cameras_cache) = Some((now_unix(), result.cameras.clone()));
            }
            Ok(serde_json::to_value(&result).unwrap_or(JsonValue::Null))
        })
    }

    fn channel_test(
        &self,
        provider: String,
        body: JsonValue,
    ) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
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
            let outcome = fnp_channels::send_test(&profile, &typed.general.language, &opts).await;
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
            let (cameras, source, stale) = match self.frigate_client() {
                Ok(client) => match client.cameras_and_hint().await {
                    Ok((cameras, _)) => {
                        *lock(&self.cameras_cache) = Some((now_unix(), cameras.clone()));
                        (cameras, "frigate", false)
                    }
                    Err(_) => match lock(&self.cameras_cache).clone() {
                        Some((_, cameras)) => (cameras, "cache", true),
                        None => (vec![], "unavailable", true),
                    },
                },
                Err(_) => (vec![], "unavailable", true),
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
            Ok(json!({"cameras": rows, "source": source, "stale": stale}))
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

    fn run_summary(&self, task_id: String) -> fnp_api::services::ServiceFuture<'_> {
        Box::pin(async move {
            let typed = self.typed();
            let task = typed
                .general
                .scheduled_summaries
                .iter()
                .find(|t| t.id == task_id)
                .cloned()
                .ok_or_else(|| ServiceError::not_found("定时汇总不存在 (summary not found)"))?;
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
