//! Channel senders behind one trait (SPEC §4.1). R1 registers the
//! 12-provider catalogue and M1 support flags only; the 7 M1 senders
//! land in R2 with mock coverage. Unsupported providers must report
//! themselves, never fake a send.

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct ChannelInfo {
    pub provider: &'static str,
    pub m1_supported: bool,
}

pub fn catalogue() -> Vec<ChannelInfo> {
    fnp_core::PROVIDERS
        .iter()
        .map(|p| ChannelInfo {
            provider: p,
            m1_supported: fnp_core::is_m1_supported(p),
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendOutcome {
    Sent,
    UnsupportedInM1,
    Failed(String),
}

pub trait Channel: Send + Sync {
    fn provider(&self) -> &'static str;
    fn send_test(&self) -> SendOutcome;
}

/// Placeholder for the five providers that arrive after M1.
pub struct UnsupportedChannel(pub &'static str);

impl Channel for UnsupportedChannel {
    fn provider(&self) -> &'static str {
        self.0
    }
    fn send_test(&self) -> SendOutcome {
        SendOutcome::UnsupportedInM1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_is_12_with_7_supported() {
        let cat = catalogue();
        assert_eq!(cat.len(), 12);
        assert_eq!(cat.iter().filter(|c| c.m1_supported).count(), 7);
    }
}
