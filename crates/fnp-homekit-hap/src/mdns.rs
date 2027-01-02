//! mDNS advertisement of `_hap._tcp` via mdns-sd. TXT records follow
//! the Go library's `txtRecords()` exactly (pv=1.0). c#/sf changes are
//! hot-updated by unregister + re-register of the same service.
//!
//! NOTE: multicast is forbidden in the build sandbox, so registration
//! is exercised but actual discovery by a controller is unverified
//! here; TXT construction is unit-tested.

use base64::{Engine, engine::general_purpose::STANDARD as B64};
use std::collections::HashMap;

/// Build the TXT record set. `sf` is 1 while unpaired (discoverable
/// for pairing) and 0 once paired — or while pairing is blocked by a
/// corrupt store, so a damaged bridge does not invite pairing.
pub(crate) fn txt_records(
    bridge_id: &str,
    setup_id: &str,
    bridge_name: &str,
    config_number: u16,
    discoverable: bool,
) -> Vec<(String, String)> {
    let sh = B64.encode(hap_crypto::setup_hash(setup_id, bridge_id));
    vec![
        ("pv".into(), "1.0".into()),
        ("id".into(), bridge_id.to_string()),
        ("c#".into(), config_number.to_string()),
        ("s#".into(), "1".into()),
        (
            "sf".into(),
            if discoverable { "1".into() } else { "0".into() },
        ),
        ("ff".into(), "0".into()),
        ("md".into(), bridge_name.to_string()),
        ("ci".into(), "2".into()),
        ("sh".into(), sh),
    ]
}

pub(crate) struct Advertiser {
    daemon: mdns_sd::ServiceDaemon,
    fullname: String,
    instance: String,
    port: u16,
    last: Vec<(String, String)>,
    last_bridge_id: String,
}

impl Advertiser {
    pub(crate) fn start(
        bridge_id: &str,
        bridge_name: &str,
        port: u16,
        txt: Vec<(String, String)>,
    ) -> Result<Self, String> {
        let daemon = mdns_sd::ServiceDaemon::new().map_err(|e| format!("mdns daemon: {e}"))?;
        // Go strips spaces from the instance name (iOS Host header
        // quirk) and uses the id without colons as the host name.
        let instance = bridge_name.replace(' ', "_");
        let mut adv = Advertiser {
            daemon,
            fullname: String::new(),
            instance,
            port,
            last: Vec::new(),
            last_bridge_id: String::new(),
        };
        adv.register(bridge_id, txt)?;
        Ok(adv)
    }

    fn register(&mut self, bridge_id: &str, txt: Vec<(String, String)>) -> Result<(), String> {
        let host = format!("{}.local.", bridge_id.replace(':', ""));
        let props: HashMap<String, String> = txt.iter().cloned().collect();
        // enable_addr_auto: the daemon substitutes the host's real
        // interface addresses for the placeholder.
        let info = mdns_sd::ServiceInfo::new(
            "_hap._tcp.local.",
            &self.instance,
            &host,
            "127.0.0.1",
            self.port,
            props,
        )
        .map_err(|e| format!("mdns service info: {e}"))?
        .enable_addr_auto();
        self.fullname = info.get_fullname().to_string();
        self.daemon
            .register(info)
            .map_err(|e| format!("mdns register: {e}"))?;
        self.last = txt;
        self.last_bridge_id = bridge_id.to_string();
        Ok(())
    }

    /// Re-advertise if the TXT set or bridge id changed (c# bump,
    /// sf flip, identity reset). Commands are queued to the daemon
    /// thread in order, so unregister-then-register is safe.
    pub(crate) fn update(&mut self, bridge_id: &str, txt: Vec<(String, String)>) {
        if txt == self.last && bridge_id == self.last_bridge_id {
            return;
        }
        if !self.fullname.is_empty() {
            let _ = self.daemon.unregister(&self.fullname);
        }
        if let Err(e) = self.register(bridge_id, txt) {
            tracing::warn!(error = %e, "homekit mDNS re-register failed");
        }
    }

    pub(crate) fn shutdown(&mut self) {
        if !self.fullname.is_empty() {
            let _ = self.daemon.unregister(&self.fullname);
            self.fullname.clear();
        }
        let _ = self.daemon.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn txt_records_match_go_shape() {
        let txt = txt_records("89:E7:CE:A0:03:5D", "AB12", "Frigate Notify", 3, false);
        let map: HashMap<_, _> = txt.into_iter().collect();
        assert_eq!(map["pv"], "1.0");
        assert_eq!(map["id"], "89:E7:CE:A0:03:5D");
        assert_eq!(map["c#"], "3");
        assert_eq!(map["s#"], "1");
        assert_eq!(map["sf"], "0");
        assert_eq!(map["ff"], "0");
        assert_eq!(map["md"], "Frigate Notify");
        assert_eq!(map["ci"], "2");
        // sh = base64(sha512(setup_id || id)[..4])
        assert_eq!(map["sh"].len(), 8);
        let discoverable = txt_records("89:E7:CE:A0:03:5D", "AB12", "Frigate Notify", 3, true);
        assert_eq!(discoverable.iter().find(|(k, _)| k == "sf").unwrap().1, "1");
    }
}
