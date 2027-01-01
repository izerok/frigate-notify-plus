//! Frigate profile two-way control (SPEC §5.2 M3, Go parity:
//! `api/v1/frigate_profile.go` + `events/signals.go`).
//!
//! Read: `GET /api/profiles` for the available list (not in
//! Frigate's published docs, so every shape it may take is
//! tolerated and any failure degrades to manual entry — never a
//! hard error), plus the active profile from the retained
//! `{prefix}/profile/state` MQTT topic (owned by the runtime;
//! the API merges both). Frigate < 0.18 has no profiles:
//! `unsupported`, switching refused. An unknown version (probe has
//! not succeeded) is not treated as unsupported.
//!
//! Write: publish the name (`none` deactivates) to
//! `{prefix}/profile/set`, QoS 1, not retained. Go publishes over
//! the existing broker connection; the runtime hook is the
//! preferred path here too. [`publish_profile_oneshot`] is the
//! fallback used until the runtime wires that hook: a short-lived
//! connection with a distinct client id (never the main client id,
//! so it cannot kick the ingest connection), waiting for the
//! PubAck so success means the broker accepted it. The retained
//! `profile/state` echo is what confirms Frigate applied it;
//! switching clears Frigate's runtime toggle overrides.

use fnp_core::failure::Failure;
use serde_json::Value as Json;
use std::time::Duration;

/// Go `ValidProfileName`: a plain profile name or `none`, no topic
/// wildcards or separators (a slash would silently address a
/// different topic).
pub fn valid_profile_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.chars().any(|c| matches!(c, '/' | '+' | '#' | '\0'))
}

pub fn profile_set_topic(topic_prefix: &str) -> String {
    format!("{}/profile/set", topic_prefix.trim_end_matches('/'))
}

pub fn profile_state_topic(topic_prefix: &str) -> String {
    format!("{}/profile/state", topic_prefix.trim_end_matches('/'))
}

/// Minor version from a Frigate version string (`0.18.2` -> 18).
/// `None` when unparseable: unknown is not unsupported.
pub fn frigate_minor_version(version: &str) -> Option<u32> {
    let mut parts = version.trim().trim_start_matches('v').split('.');
    let _major: u32 = parts.next()?.parse().ok()?;
    parts.next()?.parse().ok()
}

/// Profiles need Frigate 0.18+; only a known older version is
/// unsupported.
pub fn profile_unsupported(minor: Option<u32>) -> bool {
    matches!(minor, Some(m) if m < 18)
}

/// Parse a `GET /api/profiles` payload in any of its observed
/// shapes: list of names, list of `{name}` objects, object with
/// `profiles`/`active`, or a name-keyed map. Returns
/// `(available sorted, active if carried, usable)`.
pub fn parse_available_profiles(body: &Json) -> (Vec<String>, String, bool) {
    fn walk(v: &Json, names: &mut std::collections::BTreeSet<String>, active: &mut String) {
        match v {
            Json::Array(items) => items.iter().for_each(|i| walk(i, names, active)),
            Json::Object(map) => {
                if let Some(name) = map.get("name").and_then(|n| n.as_str()) {
                    if !name.is_empty() {
                        names.insert(name.to_string());
                    }
                }
                if let Some(a) = map.get("active").and_then(|n| n.as_str()) {
                    if !a.is_empty() {
                        *active = a.to_string();
                    }
                }
                if let Some(profiles) = map.get("profiles") {
                    walk(profiles, names, active);
                }
            }
            Json::String(s) if !s.is_empty() => {
                names.insert(s.clone());
            }
            _ => {}
        }
    }
    let mut names = std::collections::BTreeSet::new();
    let mut active = String::new();
    match body {
        Json::Array(_) => walk(body, &mut names, &mut active),
        Json::Object(map) => {
            if map.contains_key("profiles") || map.contains_key("name") {
                walk(body, &mut names, &mut active);
            } else {
                // Name-keyed map: {"away": {...}, "night": {...}}.
                for name in map.keys() {
                    if !name.is_empty() && name != "active" {
                        names.insert(name.clone());
                    }
                }
                if let Some(a) = map.get("active").and_then(|n| n.as_str()) {
                    active = a.to_string();
                }
            }
        }
        _ => return (Vec::new(), String::new(), false),
    }
    (names.into_iter().collect(), active, true)
}

impl crate::client::FrigateClient {
    /// Available profiles from `GET /api/profiles`. Any failure is
    /// returned as `Err` for the caller to degrade to manual entry
    /// (Go parity), never surfaced as a hard console error.
    pub async fn profiles(&self) -> Result<(Vec<String>, String), Failure> {
        let body = self.get_json("/api/profiles").await?;
        let (names, active, usable) = parse_available_profiles(&body);
        if usable {
            Ok((names, active))
        } else {
            Err(Failure::config(
                "Frigate /api/profiles returned an unrecognised shape",
            ))
        }
    }
}

/// One-shot profile publish fallback (see module doc). Waits for
/// the QoS-1 PubAck; total timeout bounded. Auth refusal is a
/// config-class failure (stop, do not retry-loop), matching the
/// connection pitfalls.
pub async fn publish_profile_oneshot(
    cfg: &crate::mqtt::MqttConfig,
    name: &str,
    timeout: Duration,
) -> Result<(), Failure> {
    use rumqttc::{AsyncClient, Event, Packet, QoS};
    if !valid_profile_name(name) {
        return Err(Failure::config(format!("invalid profile name {name:?}")));
    }
    let mut oneshot = cfg.clone();
    // Distinct client id: reusing the ingest client id would make
    // the broker kick the main connection (takeover).
    oneshot.client_id = format!(
        "{}-profile-{}",
        cfg.client_id.trim_end_matches('/'),
        std::process::id()
    );
    oneshot.controls_enabled = false;
    oneshot.keepalive_secs = 5;
    let options = crate::mqtt::build_options(&oneshot);
    let (client, mut eventloop) = AsyncClient::new(options, 16);
    let mut network = rumqttc::NetworkOptions::new();
    network.set_connection_timeout(5);
    eventloop.set_network_options(network);
    let topic = profile_set_topic(&cfg.topic_prefix);
    let payload = name.to_string();
    let result = tokio::time::timeout(timeout, async {
        let mut published = false;
        loop {
            match eventloop.poll().await {
                Ok(Event::Incoming(Packet::ConnAck(ack))) => {
                    if ack.code != rumqttc::ConnectReturnCode::Success {
                        return Err(fnp_core::failure::classify_connack(ack.code as u8));
                    }
                    if !published {
                        client
                            .publish(topic.clone(), QoS::AtLeastOnce, false, payload.clone())
                            .await
                            .map_err(|e| {
                                Failure::config(format!("profile publish enqueue failed: {e}"))
                            })?;
                        published = true;
                    }
                }
                Ok(Event::Incoming(Packet::PubAck(_))) => return Ok(()),
                Ok(_) => continue,
                Err(err) => return Err(crate::mqtt::classify_mqtt_error(&err)),
            }
        }
    })
    .await;
    let _ = client.disconnect().await;
    match result {
        Ok(inner) => inner,
        Err(_) => Err(Failure::timeout(format!(
            "publishing Frigate profile {name:?} timed out"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn profile_name_validation_matches_go() {
        assert!(valid_profile_name("away"));
        assert!(valid_profile_name("none"));
        assert!(!valid_profile_name(""));
        assert!(!valid_profile_name("a/b"));
        assert!(!valid_profile_name("a+b"));
        assert!(!valid_profile_name("a#b"));
        assert!(!valid_profile_name(&"x".repeat(129)));
    }

    #[test]
    fn available_profiles_shapes() {
        let (names, active, ok) = parse_available_profiles(&json!(["night", "away"]));
        assert!(ok && names == ["away", "night"] && active.is_empty());
        let (names, active, ok) = parse_available_profiles(&json!({
            "profiles": [{"name": "away"}, {"name": "night"}],
            "active": "away"
        }));
        assert!(ok && names == ["away", "night"] && active == "away");
        let (names, active, ok) =
            parse_available_profiles(&json!({"away": {}, "night": {}, "active": "night"}));
        assert!(ok && names == ["away", "night"] && active == "night");
        let (_, _, ok) = parse_available_profiles(&json!("away"));
        assert!(!ok);
        let (_, _, ok) = parse_available_profiles(&json!(42));
        assert!(!ok);
    }

    #[test]
    fn minor_version_and_unsupported() {
        assert_eq!(frigate_minor_version("0.18.2"), Some(18));
        assert_eq!(frigate_minor_version("0.17.1"), Some(17));
        assert_eq!(frigate_minor_version("garbage"), None);
        assert!(profile_unsupported(Some(17)));
        assert!(!profile_unsupported(Some(18)));
        assert!(!profile_unsupported(None), "unknown is not unsupported");
    }
}
