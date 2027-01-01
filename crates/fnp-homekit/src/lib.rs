//! HomeKit trait + Null implementation (SPEC §4.1/§4.4).
//! M1 does not speak HAP: the Null bridge reports itself unavailable and
//! the runtime must not touch the `homekit/` data directory at all.

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct HomeKitStatus {
    pub available: bool,
    pub paired_data_preserved: bool,
    pub message: &'static str,
}

pub trait HomeKitBridge: Send + Sync {
    fn status(&self) -> HomeKitStatus;
    /// Flip a switch accessory. Null never pretends this worked.
    fn set_switch(&self, slug: &str, enabled: bool) -> Result<(), String>;
}

/// M1 placeholder. Pairing data on disk is left byte-identical.
#[derive(Debug, Default)]
pub struct NullHomeKit;

impl HomeKitBridge for NullHomeKit {
    fn status(&self) -> HomeKitStatus {
        HomeKitStatus {
            available: false,
            paired_data_preserved: true,
            message: "后续版本提供、配对数据已保留",
        }
    }
    fn set_switch(&self, _slug: &str, _enabled: bool) -> Result<(), String> {
        Err("homekit not available in this version".to_string())
    }
}
