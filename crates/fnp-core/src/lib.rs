//! Pure domain types and decisions. Zero IO, zero tokio (SPEC §4.1).
//! R2 adds the minimal judgement funnel, summary counting/scheduling
//! decisions, failure classification and the Go-template subset.

pub mod advanced;
pub mod failure;
pub mod judge;
pub mod template;

use serde::{Deserialize, Serialize};

/// Single version source for the Rust line (workspace package version).
pub const VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));

/// The 12 channel identity keys (AUDIT-GO §3.0). Order is the audit order;
/// profile identity is `provider#index` and must never be renamed.
pub const PROVIDERS: [&str; 12] = [
    "apprise_api",
    "bark",
    "discord",
    "gotify",
    "matrix",
    "mattermost",
    "ntfy",
    "pushover",
    "signal",
    "smtp",
    "telegram",
    "webhook",
];

/// Channels that can send in M1 (SPEC §5.2). The other five keep their
/// config verbatim and are reported as "后续版本提供", never faked.
pub const M1_SUPPORTED_PROVIDERS: [&str; 7] = [
    "telegram", "bark", "ntfy", "gotify", "discord", "smtp", "webhook",
];

pub fn is_provider(name: &str) -> bool {
    PROVIDERS.contains(&name)
}

pub fn is_m1_supported(name: &str) -> bool {
    M1_SUPPORTED_PROVIDERS.contains(&name)
}

/// Labels the simple-mode chips manage (MAPPING-SIMPLE §2.4).
/// `package` is a Frigate+ model label; the default COCO model has none.
pub const MANAGED_LABELS: [&str; 5] = ["person", "car", "cat", "dog", "package"];

/// Chips patch formula: `new_allow = (old_allow - M) ∪ selected`.
/// Non-managed labels in `old_allow` survive untouched and in order;
/// selected labels are appended in managed-set order, de-duplicated.
pub fn merge_managed_labels(old_allow: &[String], selected: &[String]) -> Vec<String> {
    let mut out: Vec<String> = old_allow
        .iter()
        .filter(|l| !MANAGED_LABELS.contains(&l.as_str()))
        .cloned()
        .collect();
    for label in MANAGED_LABELS {
        if selected.iter().any(|s| s == label) && !out.iter().any(|o| o == label) {
            out.push(label.to_string());
        }
    }
    out
}

/// Switch target kinds. `instant`/`scheduled` are custom-switch target
/// kinds, not slugs (SPEC §1.3); there is no built-in instant slug.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetKind {
    All,
    Camera,
    Channel,
    Instant,
    Scheduled,
}

impl TargetKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "all" => Some(Self::All),
            "camera" => Some(Self::Camera),
            "channel" => Some(Self::Channel),
            "instant" => Some(Self::Instant),
            "scheduled" => Some(Self::Scheduled),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Camera => "camera",
            Self::Channel => "channel",
            Self::Instant => "instant",
            Self::Scheduled => "scheduled",
        }
    }
}

/// Minimal switch view the gate decisions need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchGate {
    pub slug: String,
    pub kind: Option<TargetKind>,
    /// Target id: camera id, or `provider#index` for channel switches.
    pub target_id: String,
    pub enabled: bool,
}

/// Instant gate: AND over every custom switch bound to `instant`;
/// no such switch means enabled (Go `InstantEnabled()`).
pub fn instant_enabled(switches: &[SwitchGate]) -> bool {
    switches
        .iter()
        .filter(|s| s.kind == Some(TargetKind::Instant))
        .all(|s| s.enabled)
}

/// Scheduled gate: same shape as the instant gate.
pub fn scheduled_enabled(switches: &[SwitchGate]) -> bool {
    switches
        .iter()
        .filter(|s| s.kind == Some(TargetKind::Scheduled))
        .all(|s| s.enabled)
}

/// Channel switch gate for one profile (`provider#index` target):
/// no such switch means enabled.
pub fn channel_enabled(switches: &[SwitchGate], provider: &str, index: usize) -> bool {
    let target = format!("{provider}#{index}");
    switches
        .iter()
        .filter(|s| s.kind == Some(TargetKind::Channel) && s.target_id == target)
        .all(|s| s.enabled)
}

/// Canonical simple-mode instant entity slug (SPEC §1.3). Created only on
/// first switch-off; never pre-created on fresh installs.
pub const INSTANT_NOTIFY_SLUG: &str = "instant_notify";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_rs1() {
        assert_eq!(VERSION, "v1.0.0-rs.2");
    }

    #[test]
    fn chips_merge_keeps_non_managed() {
        let old = vec!["person".into(), "motorcycle".into(), "cat".into()];
        let sel = vec!["car".into(), "person".into()];
        assert_eq!(
            merge_managed_labels(&old, &sel),
            vec!["motorcycle", "person", "car"]
        );
    }

    #[test]
    fn instant_gate_is_and_with_default_on() {
        assert!(instant_enabled(&[]));
        let gates = vec![
            SwitchGate {
                slug: "instant_notify".into(),
                kind: Some(TargetKind::Instant),
                target_id: String::new(),
                enabled: true,
            },
            SwitchGate {
                slug: "night".into(),
                kind: Some(TargetKind::Instant),
                target_id: String::new(),
                enabled: false,
            },
            SwitchGate {
                slug: "global".into(),
                kind: Some(TargetKind::All),
                target_id: String::new(),
                enabled: false,
            },
        ];
        assert!(!instant_enabled(&gates));
        assert!(scheduled_enabled(&gates));
    }
}
