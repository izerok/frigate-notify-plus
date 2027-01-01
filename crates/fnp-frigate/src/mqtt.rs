//! MQTT adapter over rumqttc with the six connection pitfalls
//! (SPEC §4.3) handled structurally:
//!
//! 1. `set_max_packet_size(1MiB, 1MiB)` — the 10KiB default tears
//!    the connection on GenAI-sized reviews; oversize errors
//!    classify as `config` with a long backoff, not a reconnect loop.
//! 2. Every ConnAck re-subscribes all six Frigate topic classes and
//!    re-publishes retained available/switch state (clean session
//!    drops subscriptions on reconnect). Keepalive ≤15s and health
//!    is judged by our own last-packet clock, not library self-report.
//! 3. (HTTP side, see `http.rs`.)
//! 4. The adapter owns the poll task; business code only holds an
//!    mpsc command sender. Requests are enqueued by a forwarder task
//!    and flushed by the poll task — nobody holds `AsyncClient` bare.
//! 5. Classification special cases live in `classify_mqtt_error`.
//! 6. Auth refusal (CONNACK rc 4/5) stops the adapter with an
//!    explicit auth-failed state; network/timeout backs off
//!    exponentially instead. A total connection timeout is set.

use fnp_core::failure::{Failure, FailureClass, classify_connack};
use rumqttc::{AsyncClient, Event, LastWill, MqttOptions, Packet, QoS};
use serde::Serialize;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

/// QoS 1 for controls/profile publishes (AUDIT-GO §3.3).
pub fn qos_at_least_once() -> QoS {
    QoS::AtLeastOnce
}

pub const MAX_PACKET_SIZE: usize = 1024 * 1024;
pub const MAX_KEEPALIVE_SECS: u64 = 15;

#[derive(Debug, Clone)]
pub struct MqttConfig {
    pub host: String,
    pub port: u16,
    pub client_id: String,
    pub username: String,
    pub password: String,
    pub topic_prefix: String,
    pub controls_prefix: String,
    pub controls_enabled: bool,
    pub keepalive_secs: u64,
}

impl Default for MqttConfig {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 1883,
            client_id: "frigate-notify-plus".into(),
            username: String::new(),
            password: String::new(),
            topic_prefix: "frigate".into(),
            controls_prefix: "frigate-notify-plus".into(),
            controls_enabled: true,
            keepalive_secs: 15,
        }
    }
}

/// The six Frigate topic classes re-subscribed on every ConnAck
/// (AUDIT-GO §3.3): reviews + tracked_object_update + triggers +
/// profile/state + classification + audio. Controls set-topics are
/// added when controls MQTT is enabled.
pub fn subscriptions(cfg: &MqttConfig) -> Vec<(String, QoS)> {
    let p = cfg.topic_prefix.trim_end_matches('/');
    let mut topics = vec![
        (format!("{p}/reviews"), QoS::AtMostOnce),
        (format!("{p}/tracked_object_update"), QoS::AtMostOnce),
        (format!("{p}/triggers"), QoS::AtMostOnce),
        (format!("{p}/profile/state"), QoS::AtMostOnce),
        (format!("{p}/+/classification/+"), QoS::AtMostOnce),
        (format!("{p}/+/audio/+"), QoS::AtMostOnce),
    ];
    if cfg.controls_enabled {
        let c = cfg.controls_prefix.trim_end_matches('/');
        topics.push((format!("{c}/switch/+/set"), QoS::AtLeastOnce));
        topics.push((format!("{c}/scene/+/set"), QoS::AtLeastOnce));
    }
    topics
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MqttState {
    NotStarted,
    Connecting,
    Connected,
    Disconnected,
    AuthFailed,
    ConfigError,
    Stopped,
}

#[derive(Debug, Clone, Serialize)]
pub struct MqttHealth {
    pub state: MqttState,
    pub connected_since_unix: Option<i64>,
    pub disconnected_since_unix: Option<i64>,
    /// Seconds since the disconnect began (status API honesty).
    pub disconnected_for_secs: Option<i64>,
    pub last_packet_unix: Option<i64>,
    pub reconnects: u64,
    pub last_error_code: Option<String>,
    pub last_error_message: Option<String>,
    pub keepalive_secs: u64,
    /// True only after every subscription was SubAck-confirmed.
    /// ConnAck alone is not healthy: an ACL-rejected subscription
    /// otherwise looks connected while receiving nothing (P1-10).
    pub subscriptions_confirmed: bool,
    pub subscription_failures: u64,
    /// Events dropped because the consumer channel was full
    /// (poll must never block on a slow consumer).
    pub dropped_events: u64,
    pub consecutive_config_errors: u64,
}

impl Default for MqttHealth {
    fn default() -> Self {
        Self {
            state: MqttState::NotStarted,
            connected_since_unix: None,
            disconnected_since_unix: None,
            disconnected_for_secs: None,
            last_packet_unix: None,
            reconnects: 0,
            last_error_code: None,
            last_error_message: None,
            keepalive_secs: MAX_KEEPALIVE_SECS,
            subscriptions_confirmed: false,
            subscription_failures: 0,
            dropped_events: 0,
            consecutive_config_errors: 0,
        }
    }
}

impl MqttHealth {
    /// Healthy = connected AND a packet arrived within
    /// keepalive*2+5s (our own clock; half-open sockets fail this
    /// even while the library still thinks it is connected).
    pub fn healthy_at(&self, now_unix: i64) -> bool {
        if self.state != MqttState::Connected || !self.subscriptions_confirmed {
            return false;
        }
        match self.last_packet_unix {
            Some(last) => now_unix - last <= (self.keepalive_secs as i64) * 2 + 5,
            None => false,
        }
    }

    pub fn snapshot_at(&self, now_unix: i64) -> MqttHealth {
        let mut snap = self.clone();
        snap.disconnected_for_secs = match (snap.state.clone(), snap.disconnected_since_unix) {
            (MqttState::Connected, _) => None,
            (_, Some(since)) => Some((now_unix - since).max(0)),
            _ => None,
        };
        snap
    }
}

#[derive(Debug)]
pub enum MqttEvent {
    Connected { reconnects: u64 },
    Disconnected { failure: Failure },
    AuthFailed { failure: Failure },
    Message { topic: String, payload: Vec<u8> },
}

#[derive(Debug, Clone)]
pub enum MqttCommand {
    Publish {
        topic: String,
        payload: Vec<u8>,
        qos: QoS,
        retain: bool,
    },
    /// Replace the retained state set re-published on every ConnAck
    /// (available + switch states) and publish it now if connected.
    SetRetained(Vec<(String, Vec<u8>)>),
    Shutdown,
}

pub struct MqttHandle {
    pub commands: mpsc::Sender<MqttCommand>,
    pub health: Arc<Mutex<MqttHealth>>,
    task: tokio::task::JoinHandle<()>,
}

impl MqttHandle {
    pub async fn shutdown(self) {
        let _ = self.commands.send(MqttCommand::Shutdown).await;
        let _ = tokio::time::timeout(Duration::from_secs(3), self.task).await;
    }
    pub fn abort(&self) {
        self.task.abort();
    }
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Classify a rumqttc connection error. Auth refusal and oversize
/// packets are config/provider class and stop or slow retries;
/// network/timeout backs off (pitfalls 1/5/6).
pub fn classify_mqtt_error(err: &rumqttc::ConnectionError) -> Failure {
    use rumqttc::ConnectionError as E;
    match err {
        E::ConnectionRefused(code) => classify_connack(*code as u8),
        E::NetworkTimeout | E::FlushTimeout => Failure::timeout("MQTT network timeout"),
        E::Io(io) => Failure::network(format!("MQTT connection failed: {io}")),
        E::MqttState(state) => {
            let text = state.to_string();
            let lower = text.to_lowercase();
            if lower.contains("ping") {
                // Half-open detection: last pingreq unacked.
                Failure::timeout("MQTT half-open connection detected (ping unacked)")
            } else if lower.contains("packet")
                || lower.contains("size")
                || lower.contains("too large")
                || lower.contains("deserialization")
            {
                Failure::new(
                    FailureClass::Config,
                    false,
                    "mqtt_packet",
                    format!("MQTT packet error (check max packet size): {text}"),
                )
            } else {
                Failure::network(format!("MQTT state error: {text}"))
            }
        }
        other => {
            let text = other.to_string();
            let lower = text.to_lowercase();
            if lower.contains("badusernamepassword") || lower.contains("notauthorized") {
                classify_connack(4)
            } else if lower.contains("certificate") || lower.contains("tls") {
                Failure::config(format!("MQTT TLS error: {text}"))
            } else {
                Failure::network(format!("MQTT connection error: {text}"))
            }
        }
    }
}

pub fn build_options(cfg: &MqttConfig) -> MqttOptions {
    let mut options = MqttOptions::new(&cfg.client_id, &cfg.host, cfg.port);
    options.set_keep_alive(Duration::from_secs(
        cfg.keepalive_secs.clamp(1, MAX_KEEPALIVE_SECS),
    ));
    // Pitfall 1: 1MiB both directions.
    options.set_max_packet_size(MAX_PACKET_SIZE, MAX_PACKET_SIZE);
    options.set_clean_session(true);
    if !cfg.username.is_empty() {
        options.set_credentials(&cfg.username, &cfg.password);
    }
    if cfg.controls_enabled {
        let available = format!("{}/available", cfg.controls_prefix.trim_end_matches('/'));
        options.set_last_will(LastWill::new(available, "offline", QoS::AtLeastOnce, true));
    }
    options
}

/// Spawn the adapter. `events` receives reviews/signals/state;
/// `initial_retained` is published after the first ConnAck and
/// re-published after every reconnect.
pub fn spawn(
    cfg: MqttConfig,
    initial_retained: Vec<(String, Vec<u8>)>,
    events: mpsc::Sender<MqttEvent>,
) -> MqttHandle {
    let (command_tx, command_rx) = mpsc::channel::<MqttCommand>(128);
    let health = Arc::new(Mutex::new(MqttHealth {
        state: MqttState::Connecting,
        keepalive_secs: cfg.keepalive_secs.clamp(1, MAX_KEEPALIVE_SECS),
        disconnected_since_unix: Some(now_unix()),
        ..Default::default()
    }));
    let task = tokio::spawn(run_adapter(
        cfg,
        initial_retained,
        events,
        command_rx,
        command_tx.clone(),
        health.clone(),
    ));
    MqttHandle {
        commands: command_tx,
        health,
        task,
    }
}

fn emit(events: &mpsc::Sender<MqttEvent>, health: &Arc<Mutex<MqttHealth>>, event: MqttEvent) {
    if events.try_send(event).is_err() {
        lock(health).dropped_events += 1;
    }
}

enum Internal {
    SubscribeAll,
    PublishRetained,
}

async fn run_adapter(
    cfg: MqttConfig,
    initial_retained: Vec<(String, Vec<u8>)>,
    events: mpsc::Sender<MqttEvent>,
    mut command_rx: mpsc::Receiver<MqttCommand>,
    _command_tx: mpsc::Sender<MqttCommand>,
    health: Arc<Mutex<MqttHealth>>,
) {
    let options = build_options(&cfg);
    let (client, mut eventloop) = AsyncClient::new(options, 128);
    // Total connection timeout: DNS/connect hangs must not stall.
    let mut network = rumqttc::NetworkOptions::new();
    network.set_connection_timeout(5);
    eventloop.set_network_options(network);

    // Forwarder task: the only holder of AsyncClient besides the
    // poll loop below. Business commands arrive via mpsc; internal
    // resubscribe/retained requests share the same queue so ordering
    // (subscribe, then retained) is preserved.
    let (internal_tx, mut internal_rx) = mpsc::channel::<Internal>(16);
    let retained = Arc::new(Mutex::new(initial_retained));
    let forwarder = {
        let client = client.clone();
        let cfg = cfg.clone();
        let retained = retained.clone();
        let health = health.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    cmd = command_rx.recv() => {
                        match cmd {
                            Some(MqttCommand::Publish { topic, payload, qos, retain }) => {
                                if let Err(e) = client.publish(topic, qos, retain, payload).await {
                                    let mut h = lock(&health);
                                    h.last_error_code = Some("mqtt_publish".into());
                                    h.last_error_message = Some(format!("publish failed: {e}"));
                                }
                            }
                            Some(MqttCommand::SetRetained(state)) => {
                                *lock(&retained) = state.clone();
                                if cfg.controls_enabled {
                                    for (topic, payload) in state {
                                        if let Err(e) = client
                                            .publish(topic, QoS::AtLeastOnce, true, payload)
                                            .await
                                        {
                                            let mut h = lock(&health);
                                            h.last_error_code = Some("mqtt_publish".into());
                                            h.last_error_message =
                                                Some(format!("retained publish failed: {e}"));
                                        }
                                    }
                                }
                            }
                            Some(MqttCommand::Shutdown) | None => {
                                let _ = client.disconnect().await;
                                break;
                            }
                        }
                    }
                    internal = internal_rx.recv() => {
                        match internal {
                            Some(Internal::SubscribeAll) => {
                                for (topic, qos) in subscriptions(&cfg) {
                                    if let Err(e) = client.subscribe(topic.clone(), qos).await {
                                        let mut h = lock(&health);
                                        h.subscription_failures += 1;
                                        h.last_error_code = Some("mqtt_subscribe".into());
                                        h.last_error_message =
                                            Some(format!("subscribe {topic} failed: {e}"));
                                    }
                                }
                            }
                            Some(Internal::PublishRetained) => {
                                if cfg.controls_enabled {
                                    let state = lock(&retained).clone();
                                    for (topic, payload) in state {
                                        let _ = client
                                            .publish(topic, QoS::AtLeastOnce, true, payload)
                                            .await;
                                    }
                                }
                            }
                            None => break,
                        }
                    }
                }
            }
        })
    };

    // Poll task: exclusive owner of the EventLoop (pitfall 4).
    let mut backoff = Duration::from_secs(1);
    let mut reconnects: u64 = 0;
    let mut ever_connected = false;
    let mut pending_subacks: usize = 0;
    let mut suback_failed = false;
    loop {
        match eventloop.poll().await {
            Ok(Event::Incoming(Packet::ConnAck(ack))) => {
                if ack.code != rumqttc::ConnectReturnCode::Success {
                    let failure = classify_connack(ack.code as u8);
                    let auth = failure.code.starts_with("mqtt_connack_4")
                        || failure.code.starts_with("mqtt_connack_5");
                    {
                        let mut h = lock(&health);
                        h.state = if auth {
                            MqttState::AuthFailed
                        } else {
                            MqttState::ConfigError
                        };
                        h.last_error_code = Some(failure.code.clone());
                        h.last_error_message = Some(failure.message.clone());
                        if h.disconnected_since_unix.is_none() {
                            h.disconnected_since_unix = Some(now_unix());
                        }
                    }
                    if auth {
                        // Pitfall 6: stop retrying on auth failure.
                        emit(&events, &health, MqttEvent::AuthFailed { failure });
                        break;
                    }
                    emit(&events, &health, MqttEvent::Disconnected { failure });
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(Duration::from_secs(30));
                    continue;
                }
                if ever_connected {
                    reconnects += 1;
                }
                ever_connected = true;
                backoff = Duration::from_secs(1);
                pending_subacks = subscriptions(&cfg).len();
                suback_failed = false;
                {
                    let mut h = lock(&health);
                    // Connecting until SubAcks confirm (P1-10).
                    h.state = MqttState::Connecting;
                    h.subscriptions_confirmed = false;
                    h.connected_since_unix = Some(now_unix());
                    h.last_packet_unix = Some(now_unix());
                    h.reconnects = reconnects;
                    h.consecutive_config_errors = 0;
                }
                // Pitfall 2: full resubscribe + retained republish
                // on every ConnAck, in that order.
                let _ = internal_tx.send(Internal::SubscribeAll).await;
                let _ = internal_tx.send(Internal::PublishRetained).await;
            }
            Ok(Event::Incoming(Packet::Publish(publish))) => {
                lock(&health).last_packet_unix = Some(now_unix());
                emit(
                    &events,
                    &health,
                    MqttEvent::Message {
                        topic: publish.topic,
                        payload: publish.payload.to_vec(),
                    },
                );
            }
            Ok(Event::Incoming(Packet::SubAck(ack))) => {
                lock(&health).last_packet_unix = Some(now_unix());
                let rejected = ack
                    .return_codes
                    .iter()
                    .any(|c| matches!(c, rumqttc::SubscribeReasonCode::Failure));
                if rejected {
                    suback_failed = true;
                    let mut h = lock(&health);
                    h.subscription_failures += 1;
                    h.state = MqttState::ConfigError;
                    h.subscriptions_confirmed = false;
                    h.last_error_code = Some("mqtt_suback_rejected".into());
                    h.last_error_message = Some(
                        "MQTT subscription rejected by broker (check ACL/topic permissions); not receiving reviews"
                            .into(),
                    );
                    if h.disconnected_since_unix.is_none() {
                        h.disconnected_since_unix = Some(now_unix());
                    }
                }
                pending_subacks = pending_subacks.saturating_sub(1);
                if pending_subacks == 0 && !suback_failed {
                    {
                        let mut h = lock(&health);
                        h.state = MqttState::Connected;
                        h.subscriptions_confirmed = true;
                        h.disconnected_since_unix = None;
                        h.last_error_code = None;
                        h.last_error_message = None;
                    }
                    emit(&events, &health, MqttEvent::Connected { reconnects });
                } else if pending_subacks == 0 && suback_failed {
                    emit(
                        &events,
                        &health,
                        MqttEvent::Disconnected {
                            failure: Failure::config(
                                "MQTT subscription rejected by broker (SubAck failure)",
                            ),
                        },
                    );
                }
            }
            Ok(Event::Incoming(_)) => {
                lock(&health).last_packet_unix = Some(now_unix());
            }
            Ok(Event::Outgoing(_)) => {}
            Err(err) => {
                let failure = classify_mqtt_error(&err);
                let auth = failure.code == "mqtt_connack_4" || failure.code == "mqtt_connack_5";
                let config = failure.class == FailureClass::Config;
                {
                    let mut h = lock(&health);
                    h.state = if auth {
                        MqttState::AuthFailed
                    } else if config {
                        MqttState::ConfigError
                    } else {
                        MqttState::Disconnected
                    };
                    if h.disconnected_since_unix.is_none() {
                        h.disconnected_since_unix = Some(now_unix());
                    }
                    h.connected_since_unix = None;
                    h.subscriptions_confirmed = false;
                    if config {
                        h.consecutive_config_errors += 1;
                    }
                    h.last_error_code = Some(failure.code.clone());
                    h.last_error_message = Some(failure.message.clone());
                }
                if auth {
                    emit(&events, &health, MqttEvent::AuthFailed { failure });
                    break;
                }
                // A poison retained packet must not tear the
                // connection every 30s forever: after 3 consecutive
                // config errors stop until config changes (the
                // engine restarts on fingerprint change) and say so
                // in health (P1-10).
                if config && lock(&health).consecutive_config_errors >= 3 {
                    emit(&events, &health, MqttEvent::Disconnected { failure });
                    break;
                }
                emit(&events, &health, MqttEvent::Disconnected { failure });
                // Backoff before the next poll reconnects us. Config
                // errors (oversize packet) wait longer so a poison
                // payload cannot spin a reconnect loop.
                let wait = if config {
                    Duration::from_secs(30)
                } else {
                    backoff
                };
                tokio::time::sleep(wait).await;
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        }
    }
    {
        let mut h = lock(&health);
        if h.state != MqttState::AuthFailed {
            h.state = MqttState::Stopped;
        }
    }
    forwarder.abort();
}

/// One-shot MQTT trial connection for probing: connect, wait for
/// ConnAck, disconnect. Total timeout bounded by `timeout`.
pub async fn trial_connect(
    host: &str,
    port: u16,
    username: &str,
    password: &str,
    timeout: Duration,
) -> Result<(), Failure> {
    let cfg = MqttConfig {
        host: host.to_string(),
        port,
        client_id: format!("frigate-notify-plus-probe-{}", std::process::id()),
        username: username.to_string(),
        password: password.to_string(),
        controls_enabled: false,
        keepalive_secs: 5,
        ..Default::default()
    };
    let options = build_options(&cfg);
    let (client, mut eventloop) = AsyncClient::new(options, 16);
    let mut network = rumqttc::NetworkOptions::new();
    network.set_connection_timeout(5);
    eventloop.set_network_options(network);
    let result = tokio::time::timeout(timeout, async {
        loop {
            match eventloop.poll().await {
                Ok(Event::Incoming(Packet::ConnAck(ack))) => {
                    if ack.code == rumqttc::ConnectReturnCode::Success {
                        return Ok(());
                    }
                    return Err(classify_connack(ack.code as u8));
                }
                Ok(_) => continue,
                Err(err) => return Err(classify_mqtt_error(&err)),
            }
        }
    })
    .await;
    let _ = client.disconnect().await;
    match result {
        Ok(inner) => inner,
        Err(_) => Err(Failure::timeout(format!(
            "MQTT trial connection to {host}:{port} timed out"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscriptions_are_six_frigate_classes_plus_controls() {
        let cfg = MqttConfig::default();
        let topics: Vec<String> = subscriptions(&cfg).into_iter().map(|(t, _)| t).collect();
        assert_eq!(
            topics,
            vec![
                "frigate/reviews",
                "frigate/tracked_object_update",
                "frigate/triggers",
                "frigate/profile/state",
                "frigate/+/classification/+",
                "frigate/+/audio/+",
                "frigate-notify-plus/switch/+/set",
                "frigate-notify-plus/scene/+/set",
            ]
        );
    }

    #[test]
    fn keepalive_clamped_and_health_clock() {
        let cfg = MqttConfig {
            keepalive_secs: 60,
            ..Default::default()
        };
        let _ = build_options(&cfg); // clamps to 15 internally
        let health = MqttHealth {
            state: MqttState::Connected,
            last_packet_unix: Some(1000),
            keepalive_secs: 15,
            subscriptions_confirmed: true,
            ..Default::default()
        };
        let unconfirmed = MqttHealth {
            subscriptions_confirmed: false,
            ..health.clone()
        };
        assert!(
            !unconfirmed.healthy_at(1000),
            "ConnAck without SubAck is not healthy"
        );
        assert!(health.healthy_at(1030));
        assert!(!health.healthy_at(1100)); // half-open: stale clock
    }
}
