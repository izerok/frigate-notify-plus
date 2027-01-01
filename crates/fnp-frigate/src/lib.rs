//! Frigate MQTT/API access (SPEC §4.1/§4.3). R2 lands MQTT ingest
//! behind the adapter (six connection pitfalls), reviews parsing,
//! the Frigate HTTP API client (never proxied, total timeout,
//! snapshot late-ready retry) and best-effort probing with the
//! human form as the main path.

pub mod client;
pub mod http;
pub mod mqtt;
pub mod profile;
pub mod reviews;
pub mod update;

pub use client::{
    CameraInfo, FrigateClient, FrigateConfig, MqttHint, ProbeResult, encode_path_segment, probe,
    validate_event_id,
};
pub use mqtt::{MqttConfig, MqttEvent, MqttHandle, MqttHealth, MqttState};
pub use reviews::{MqttMessage, apply_event_detail, classify_topic, parse_review};

use serde::Serialize;

#[derive(Debug, Clone, Default, Serialize)]
pub struct ConnectionView {
    pub server: String,
    pub mqtt_enabled: bool,
    pub mqtt_server: String,
    pub mqtt_port: u16,
    pub mqtt_topic_prefix: String,
    pub connected: bool,
    pub state: String,
}

impl ConnectionView {
    pub fn from_health(
        server: String,
        mqtt_enabled: bool,
        mqtt_server: String,
        mqtt_port: u16,
        mqtt_topic_prefix: String,
        health: Option<&MqttHealth>,
        now_unix: i64,
    ) -> Self {
        let (connected, state) = match health {
            Some(h) => (
                h.healthy_at(now_unix),
                serde_json::to_value(&h.state)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_else(|| "unknown".into()),
            ),
            None => (
                false,
                if mqtt_enabled {
                    "not_started".to_string()
                } else {
                    "disabled".to_string()
                },
            ),
        };
        Self {
            server,
            mqtt_enabled,
            mqtt_server,
            mqtt_port,
            mqtt_topic_prefix,
            connected,
            state,
        }
    }
}
