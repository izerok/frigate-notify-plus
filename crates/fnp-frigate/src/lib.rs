//! Frigate MQTT/API access behind traits (SPEC §4.1). R1 defines the
//! connection-config view only; MQTT ingest + probing land in M1 R2
//! under the six connection pitfalls of SPEC §4.3.

use serde::Serialize;

#[derive(Debug, Clone, Default, Serialize)]
pub struct ConnectionView {
    pub server: String,
    pub mqtt_enabled: bool,
    pub mqtt_server: String,
    pub mqtt_port: u16,
    pub mqtt_topic_prefix: String,
    /// R1 never connects; R2 fills real state. Never fake "connected".
    pub connected: bool,
    pub state: &'static str,
}

impl ConnectionView {
    pub fn not_started(
        server: String,
        mqtt_enabled: bool,
        mqtt_server: String,
        mqtt_port: u16,
        mqtt_topic_prefix: String,
    ) -> Self {
        Self {
            server,
            mqtt_enabled,
            mqtt_server,
            mqtt_port,
            mqtt_topic_prefix,
            connected: false,
            state: "not_started_r1",
        }
    }
}
