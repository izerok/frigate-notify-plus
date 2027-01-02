//! Self-written HomeKit Accessory Protocol (HAP) bridge subset
//! (SPEC §4.4): bridge + switch/scene + motion-sensor accessories,
//! Pair-Setup (SRP via hap-crypto, exact-pinned), Pair-Verify,
//! ChaCha20-Poly1305 record layer, TLV8, characteristics
//! read/write/subscribe with EVENT push, pairings add/remove/list,
//! identify, dynamic accessory sync with config-number (c#) bumps,
//! and mDNS `_hap._tcp` advertisement.
//!
//! The on-disk store is byte-compatible with the Go product's
//! brutella/hap FsStore (`uuid`, `keypair`, `<hex>.pairing`,
//! `identity.json`, `version`, `configHash`, `schema`), so an
//! already-paired household upgrades without re-pairing and can roll
//! back to the Go binary. Import is fail-closed: corrupt pairing
//! files are quarantined and pair-setup stays closed, a missing or
//! weak identity is regenerated randomly and flagged (never a known
//! default PIN), and a truncated keypair or missing uuid refuses
//! startup with repair guidance instead of panicking.
//!
//! The `/accessories` layout matches the Go product exactly
//! (HOMEKIT-SAMPLE §3): information service iid 1 (characteristics
//! 2–7) on every accessory, Switch service iid 8 with `On` iid 9,
//! MotionSensor service iid 8 type 85 with `MotionDetected` iid 9,
//! no Name inside those services, no A2 ProtocolInformation.
//!
//! Unverified: real iPhone/HomePod/Apple TV, mDNS discovery on a
//! real LAN (sandbox forbids multicast), IPv6/multi-interface.

mod accessory;
mod mdns;
mod server;
mod store;

pub use accessory::{AccessoryDef, AccessoryKind};

use accessory::{config_hash, normalize_accessories};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::{mpsc, watch};

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Server configuration. `dir` is the `homekit/` store directory
/// (created 0750 if absent). `port` defaults to 51826 via
/// [`HapConfig::new`]; pass 0 in tests to bind an ephemeral port and
/// read the real one from [`Status::port`].
#[derive(Debug, Clone)]
pub struct HapConfig {
    /// Store directory (Go FsStore layout, see crate docs).
    pub dir: PathBuf,
    /// TCP listen port; 51826 in production, 0 = ephemeral.
    pub port: u16,
    /// Bridge display name, used when the accessory list carries no
    /// aid-1 bridge of its own, and as the mDNS instance name.
    pub bridge_name: String,
    /// Firmware revision string reported on every accessory (iid 7).
    pub firmware: String,
    /// Advertise `_hap._tcp` via mDNS. Disable in tests/sandboxes.
    pub mdns: bool,
}

impl HapConfig {
    /// Production defaults: port 51826, bridge name
    /// `Frigate Notify`, mDNS on. Set `firmware` to the app version.
    pub fn new(dir: impl Into<PathBuf>, firmware: impl Into<String>) -> Self {
        HapConfig {
            dir: dir.into(),
            port: 51826,
            bridge_name: "Frigate Notify".into(),
            firmware: firmware.into(),
            mdns: true,
        }
    }
}

/// Runtime callbacks. `on_write` is invoked for a HomeKit write to a
/// switch/scene `On` characteristic, without any internal lock held;
/// return `true` to accept (the value is applied and an EVENT is
/// pushed to other subscribed controllers) or `false` to reject
/// (HAP status -70402, value unchanged). The callback may call back
/// into [`HapHandle`] (e.g. `set_value` to snap a scene tile back).
/// Outcome of a HomeKit write, for runtimes whose stored state
/// can legitimately differ from the written value (a scene tile
/// written OFF is a no-op: the reflected state stays ON and the
/// writer must be corrected with an EVENT, not silently flipped).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteOutcome {
    /// Accepted; the server applies the written value.
    Accepted,
    /// Rejected (HAP status -70402); value unchanged.
    Rejected,
    /// Accepted and already reconciled by the runtime: the
    /// accessory value is the carried reflected state. The
    /// server must not overwrite it with the written value; when
    /// it differs, an EVENT correcting the writer is pushed.
    Reflected(bool),
}

pub trait HapCallback: Send + Sync {
    /// A controller wrote `value` to accessory `aid`.
    fn on_write(&self, aid: u64, value: bool) -> bool;
    /// Full write outcome. The default maps `on_write` onto
    /// Accepted/Rejected; runtimes with reflected state (scenes)
    /// override this instead.
    fn on_write_outcome(&self, aid: u64, value: bool) -> WriteOutcome {
        if self.on_write(aid, value) {
            WriteOutcome::Accepted
        } else {
            WriteOutcome::Rejected
        }
    }
    /// Identify was requested for accessory `aid` (POST /identify
    /// while unpaired, or an Identify characteristic write).
    fn on_identify(&self, _aid: u64) {}
}

/// Snapshot of bridge state for the console/API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// Server is bound and accepting connections.
    pub available: bool,
    /// At least one valid pairing exists.
    pub paired: bool,
    /// Number of valid pairings.
    pub pairings: usize,
    /// Setup code in `XXX-XX-XXX` form. Always randomly generated;
    /// there is no default PIN.
    pub setup_code: String,
    /// Bridge id (MAC-shaped), also the mDNS TXT `id`.
    pub bridge_id: String,
    /// Config number c# (wraps at u16 like the Go library).
    pub config_number: u16,
    /// Import warnings / blockers, joined; `None` when clean. A
    /// quarantined corrupt pairing shows up here and keeps
    /// pair-setup closed until pairings are forgotten.
    pub error: Option<String>,
    /// identity.json was (re)generated at this start: the setup
    /// code/QR changed and the UI must say so.
    pub identity_regenerated: bool,
    /// Actual bound TCP port.
    pub port: u16,
    /// 4-char setup id baked into the setup URI and TXT `sh`.
    pub setup_id: String,
    /// `X-HM://` URI for the pairing QR code.
    pub setup_uri: String,
    /// Number of accessories including the bridge.
    pub accessories: usize,
}

/// Startup / operation failure. Messages are operator-facing and,
/// for store corruption, carry repair guidance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HapError(pub String);

impl std::fmt::Display for HapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for HapError {}

impl From<String> for HapError {
    fn from(s: String) -> Self {
        HapError(s)
    }
}

pub(crate) struct State {
    pub bridge_id: String,
    pub seed: [u8; 32],
    pub pin: String,
    pub setup_id: String,
    pub pairings: Vec<store::Pairing>,
    pub pairing_block: Option<String>,
    pub identity_regenerated: bool,
    pub accessories: Vec<AccessoryDef>,
    pub config_number: u16,
    pub warnings: Vec<String>,
    pub last_error: Option<String>,
    /// Bumped by forget/reset so an in-flight pair-setup cannot
    /// complete against stale identity material.
    pub generation: u64,
}

impl State {
    pub fn discoverable(&self) -> bool {
        self.pairings.is_empty() && self.pairing_block.is_none()
    }
    pub fn bridge_name(&self) -> String {
        self.accessories
            .first()
            .map(|a| a.name.clone())
            .unwrap_or_else(|| "Frigate Notify".into())
    }
}

pub(crate) enum WriterMsg {
    Plain(Vec<u8>),
    Encrypted(Vec<u8>),
    Upgrade([u8; 32]),
    Close,
}

pub(crate) struct SessionHandle {
    pub controller_id: Option<String>,
    pub tx: mpsc::Sender<WriterMsg>,
    pub subs: HashSet<(u64, u64)>,
    pub close_tx: watch::Sender<bool>,
}

/// Pair-setup admission control: single-flight plus failure backoff.
pub(crate) struct SetupGate {
    pub in_flight: Option<(u64, u64)>, // (session id, generation)
    pub consecutive_failures: u32,
    pub backoff_until: Option<std::time::Instant>,
}

pub(crate) struct Inner {
    pub cfg: HapConfig,
    pub callback: Arc<dyn HapCallback>,
    pub state: Mutex<State>,
    pub sessions: Mutex<HashMap<u64, SessionHandle>>,
    pub setup_gate: Mutex<SetupGate>,
    pub advertiser: Mutex<Option<mdns::Advertiser>>,
    pub port: u16,
    pub running: AtomicBool,
    pub shutdown_tx: watch::Sender<bool>,
    pub next_session: AtomicU64,
}

/// Handle to a running bridge. Cheap to clone; all methods are
/// synchronous except [`HapHandle::start`] and
/// [`HapHandle::shutdown`].
#[derive(Clone)]
pub struct HapHandle {
    pub(crate) inner: Arc<Inner>,
}

impl HapHandle {
    /// Load the store fail-closed, bind the TCP listener, start
    /// accepting controllers and (if enabled) advertise mDNS.
    ///
    /// `accessories` is the full accessory list in stable order
    /// (global → camera by slug → custom by slug → scenes →
    /// sensors, hidden ones excluded). The aid-1 bridge may be
    /// included or omitted (synthesized from
    /// [`HapConfig::bridge_name`]). The config number is imported
    /// from disk and bumped only if the structure hash changed
    /// (first run lands on c#=2, like Go).
    pub async fn start(
        cfg: HapConfig,
        accessories: Vec<AccessoryDef>,
        callback: Arc<dyn HapCallback>,
    ) -> Result<HapHandle, HapError> {
        let accessories = normalize_accessories(accessories, &cfg.bridge_name)?;
        let loaded = store::load(&cfg.dir)?;
        for warning in &loaded.warnings {
            tracing::warn!("{warning}");
        }
        if let Some(block) = &loaded.pairing_block {
            tracing::error!("{block}");
        }

        // Config-number semantics (Go refreshConfig): imported
        // version is kept; bump (wrapping u16) only when the
        // structure hash changed or is unknown. First run: version
        // missing + hash missing → 1+1 = 2. Version missing with a
        // matching hash is the Go ResetIdentity residual → c#=1,
        // not corruption. Garbage version → conservative bump to 2.
        let hash = config_hash(&accessories, &cfg.firmware);
        let hash_changed = loaded.stored_hash != Some(hash);
        let (config_number, persist) = match loaded.version {
            store::VersionState::Value(v) => {
                if hash_changed {
                    (v.wrapping_add(1), true)
                } else {
                    (v, false)
                }
            }
            store::VersionState::Missing => {
                if hash_changed {
                    (2, true)
                } else {
                    (1, false)
                }
            }
            store::VersionState::Garbage => (2, true),
        };
        if persist {
            store::save_version_and_hash(&cfg.dir, config_number, &hash)?;
        }

        let listener = tokio::net::TcpListener::bind(("0.0.0.0", cfg.port))
            .await
            .map_err(|e| HapError(format!("binding HAP port {}: {e}", cfg.port)))?;
        let port = listener
            .local_addr()
            .map_err(|e| HapError(format!("reading HAP listen address: {e}")))?
            .port();

        let state = State {
            bridge_id: loaded.bridge_id,
            seed: loaded.seed,
            pin: loaded.pin,
            setup_id: loaded.setup_id,
            pairings: loaded.pairings,
            pairing_block: loaded.pairing_block,
            identity_regenerated: loaded.identity_regenerated,
            accessories,
            config_number,
            warnings: loaded.warnings,
            last_error: None,
            generation: 0,
        };
        let (shutdown_tx, _) = watch::channel(false);
        let inner = Arc::new(Inner {
            cfg,
            callback,
            state: Mutex::new(state),
            sessions: Mutex::new(HashMap::new()),
            setup_gate: Mutex::new(SetupGate {
                in_flight: None,
                consecutive_failures: 0,
                backoff_until: None,
            }),
            advertiser: Mutex::new(None),
            port,
            running: AtomicBool::new(true),
            shutdown_tx,
            next_session: AtomicU64::new(1),
        });

        if inner.cfg.mdns {
            let (bridge_id, bridge_name, txt) = {
                let st = lock(&inner.state);
                (
                    st.bridge_id.clone(),
                    st.bridge_name(),
                    mdns::txt_records(
                        &st.bridge_id,
                        &st.setup_id,
                        &st.bridge_name(),
                        st.config_number,
                        st.discoverable(),
                    ),
                )
            };
            match mdns::Advertiser::start(&bridge_id, &bridge_name, port, txt) {
                Ok(adv) => *lock(&inner.advertiser) = Some(adv),
                Err(e) => {
                    // Discovery failure must not kill pairing/control
                    // for already-paired controllers.
                    tracing::warn!(error = %e, "homekit mDNS advertisement failed; continuing without discovery");
                    lock(&inner.state).last_error = Some(format!("mDNS advertisement failed: {e}"));
                }
            }
        }

        tokio::spawn(server::accept_loop(inner.clone(), listener));
        tracing::info!(
            port,
            bridge_id = %lock(&inner.state).bridge_id,
            paired = !lock(&inner.state).pairings.is_empty(),
            config_number,
            "homekit bridge listening"
        );
        Ok(HapHandle { inner })
    }

    /// Current bridge status snapshot.
    pub fn status(&self) -> Status {
        let st = lock(&self.inner.state);
        let mut errors: Vec<String> = st.warnings.clone();
        if let Some(block) = &st.pairing_block {
            errors.push(block.clone());
        }
        if let Some(e) = &st.last_error {
            errors.push(e.clone());
        }
        Status {
            available: self.inner.running.load(Ordering::SeqCst),
            paired: !st.pairings.is_empty(),
            pairings: st.pairings.len(),
            setup_code: store::format_pin(&st.pin),
            bridge_id: st.bridge_id.clone(),
            config_number: st.config_number,
            error: if errors.is_empty() {
                None
            } else {
                Some(errors.join("; "))
            },
            identity_regenerated: st.identity_regenerated,
            port: self.inner.port,
            setup_id: st.setup_id.clone(),
            setup_uri: store::setup_uri(&st.setup_id, &st.pin),
            accessories: st.accessories.len(),
        }
    }

    /// The mDNS TXT record set currently advertised (pv/id/c#/s#/sf/
    /// ff/md/ci/sh), for diagnostics and tests.
    pub fn txt_records(&self) -> Vec<(String, String)> {
        let st = lock(&self.inner.state);
        mdns::txt_records(
            &st.bridge_id,
            &st.setup_id,
            &st.bridge_name(),
            st.config_number,
            st.discoverable(),
        )
    }

    /// Push a value change originating outside HomeKit (console,
    /// MQTT, motion detection) to subscribed controllers as an
    /// EVENT. Does not invoke `on_write` (no echo loop). Returns
    /// false for an unknown aid or the bridge; an unchanged value
    /// returns true without sending an EVENT (Go SetValue parity).
    pub fn set_value(&self, aid: u64, value: bool) -> bool {
        let changed = {
            let mut st = lock(&self.inner.state);
            match st.accessories.iter_mut().find(|a| a.aid == aid) {
                Some(acc) if acc.kind != AccessoryKind::Bridge => {
                    if acc.on == value {
                        return true;
                    }
                    acc.on = value;
                    true
                }
                _ => return false,
            }
        };
        if changed {
            self.inner
                .push_event(aid, accessory::IID_VALUE, value, None);
        }
        true
    }

    /// Reconcile the accessory list live (add/remove/rename/hide):
    /// structure changes and renames bump c# once per call, persist
    /// version+configHash and hot-update the mDNS TXT; value-only
    /// changes push EVENTs without a bump. On a persistence failure
    /// the previous list is kept and an error returned.
    pub fn sync_accessories(&self, accessories: Vec<AccessoryDef>) -> Result<(), HapError> {
        let accessories = normalize_accessories(accessories, &self.inner.cfg.bridge_name)?;
        let mut events: Vec<(u64, bool)> = Vec::new();
        let bump;
        {
            let mut st = lock(&self.inner.state);
            let old = st.accessories.clone();
            let old_hash = config_hash(&old, &self.inner.cfg.firmware);
            let new_hash = config_hash(&accessories, &self.inner.cfg.firmware);
            // The hash ignores names/models/serials (they are values),
            // so a rename/model/serial change forces a bump the way
            // Go's UpdateAccessoryName does.
            let identity_changed = accessories.iter().any(|new| {
                old.iter().find(|o| o.aid == new.aid).is_some_and(|o| {
                    o.name != new.name || o.model != new.model || o.serial != new.serial
                })
            });
            bump = old_hash != new_hash || identity_changed;
            for new in &accessories {
                if let Some(o) = old.iter().find(|o| o.aid == new.aid) {
                    if o.on != new.on && new.kind != AccessoryKind::Bridge {
                        events.push((new.aid, new.on));
                    }
                }
            }
            if bump {
                let next = st.config_number.wrapping_add(1);
                if let Err(e) = store::save_version_and_hash(&self.inner.cfg.dir, next, &new_hash) {
                    st.last_error = Some(e.clone());
                    return Err(HapError(e));
                }
                st.config_number = next;
            }
            st.accessories = accessories;
            st.last_error = None;
        }
        for (aid, value) in events {
            self.inner
                .push_event(aid, accessory::IID_VALUE, value, None);
        }
        if bump {
            self.inner.refresh_mdns();
        }
        Ok(())
    }

    /// Delete every pairing (including quarantined corrupt files),
    /// disconnect authorized controllers and reopen pair-setup with
    /// the existing setup code. Bridge identity is unchanged.
    ///
    /// Atomic against an in-flight pair-setup commit (review
    /// P1-1): the state lock is held across generation bump →
    /// file deletion → memory clear, and the M5 commit holds the
    /// same lock across its generation re-check → save → push.
    /// A setup that started before the forget therefore either
    /// commits fully first (and is then deleted here) or is
    /// rejected on the moved generation — it can never resurrect
    /// a pairing into the cleared store.
    pub fn forget_pairings(&self) -> Result<(), HapError> {
        {
            let mut st = lock(&self.inner.state);
            // Bump first: even if file deletion then fails, any
            // in-flight setup against the old generation is dead.
            st.generation = st.generation.wrapping_add(1);
            store::delete_all_pairing_files(&self.inner.cfg.dir)?;
            st.pairings.clear();
            st.pairing_block = None;
        }
        self.inner.close_authorized_sessions();
        self.inner.refresh_mdns();
        tracing::info!("homekit pairings forgotten; pair-setup reopened");
        Ok(())
    }

    /// New bridge identity: fresh uuid, keypair, setup code and
    /// setup id; all pairings deleted; c# restarts at 2. The bridge
    /// appears as a brand-new accessory and every controller must
    /// pair again with the new code. Same atomicity contract as
    /// [`HapHandle::forget_pairings`]: a pair-setup holding the
    /// old code can never land as admin of the new identity.
    pub fn reset_identity(&self) -> Result<(), HapError> {
        {
            let mut st = lock(&self.inner.state);
            st.generation = st.generation.wrapping_add(1);
            let (bridge_id, seed, pin, setup_id) =
                store::reset_identity_files(&self.inner.cfg.dir)?;
            let hash = config_hash(&st.accessories, &self.inner.cfg.firmware);
            store::save_version_and_hash(&self.inner.cfg.dir, 2, &hash)?;
            st.bridge_id = bridge_id;
            st.seed = seed;
            st.pin = pin;
            st.setup_id = setup_id;
            st.pairings.clear();
            st.pairing_block = None;
            st.identity_regenerated = true;
            st.warnings.clear();
            st.last_error = None;
            st.config_number = 2;
        }
        self.inner.close_authorized_sessions();
        self.inner.refresh_mdns();
        tracing::info!("homekit identity reset; new setup code generated");
        Ok(())
    }

    /// Stop accepting, disconnect controllers and withdraw the mDNS
    /// advertisement. Pairing state on disk is untouched.
    pub async fn shutdown(&self) {
        self.inner.running.store(false, Ordering::SeqCst);
        let _ = self.inner.shutdown_tx.send(true);
        self.inner.close_all_sessions();
        if let Some(mut adv) = lock(&self.inner.advertiser).take() {
            adv.shutdown();
        }
    }
}

/// Offline forget for when the bridge is not running (failed to
/// start, or disabled): delete pairing + quarantined files
/// directly from the store directory. The caller must guarantee
/// no bridge instance is serving this directory (review P1-3 —
/// the recovery action must exist exactly when startup refuses,
/// e.g. a truncated keypair whose guidance says "reset").
pub fn forget_pairings_offline(dir: &std::path::Path) -> Result<(), HapError> {
    store::delete_all_pairing_files(dir)?;
    tracing::info!("homekit pairings forgotten offline (bridge not running)");
    Ok(())
}

/// Offline identity reset: fresh uuid/keypair/setup code, all
/// pairings deleted, version/configHash removed so the next
/// start lands on c#=2. Works on a corrupt or missing directory.
/// Same no-live-bridge precondition as
/// [`forget_pairings_offline`].
pub fn reset_identity_offline(dir: &std::path::Path) -> Result<(), HapError> {
    store::reset_identity_files(dir)?;
    tracing::info!("homekit identity reset offline (bridge not running)");
    Ok(())
}

impl Inner {
    pub(crate) fn refresh_mdns(&self) {
        if !self.cfg.mdns {
            return;
        }
        let (bridge_id, bridge_name, txt) = {
            let st = lock(&self.state);
            (
                st.bridge_id.clone(),
                st.bridge_name(),
                mdns::txt_records(
                    &st.bridge_id,
                    &st.setup_id,
                    &st.bridge_name(),
                    st.config_number,
                    st.discoverable(),
                ),
            )
        };
        let mut advertiser = lock(&self.advertiser);
        match advertiser.as_mut() {
            Some(adv) => adv.update(&bridge_id, txt),
            None => {
                // Initial registration failed (e.g. no multicast
                // route yet): retry on every state change.
                match mdns::Advertiser::start(&bridge_id, &bridge_name, self.port, txt) {
                    Ok(adv) => *advertiser = Some(adv),
                    Err(e) => tracing::warn!(error = %e, "homekit mDNS advertisement retry failed"),
                }
            }
        }
    }

    /// EVENT push to subscribed sessions except `except` (the writer
    /// of the change). A session whose queue is full is closed
    /// rather than allowed to stall the bridge.
    pub(crate) fn push_event(&self, aid: u64, iid: u64, value: bool, except: Option<u64>) {
        let body = serde_json::json!({
            "characteristics": [{"aid": aid, "iid": iid, "value": value}]
        })
        .to_string();
        let msg = format!(
            "EVENT/1.0 200 OK\r\nContent-Type: application/hap+json\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body
        );
        let mut dead = Vec::new();
        {
            let sessions = lock(&self.sessions);
            for (sid, session) in sessions.iter() {
                if Some(*sid) == except || session.controller_id.is_none() {
                    continue;
                }
                if !session.subs.contains(&(aid, iid)) {
                    continue;
                }
                if session
                    .tx
                    .try_send(WriterMsg::Encrypted(msg.clone().into_bytes()))
                    .is_err()
                {
                    dead.push(*sid);
                }
            }
        }
        for sid in dead {
            self.close_session(sid);
        }
    }

    pub(crate) fn close_session(&self, sid: u64) {
        if let Some(session) = lock(&self.sessions).remove(&sid) {
            let _ = session.close_tx.send(true);
            let _ = session.tx.try_send(WriterMsg::Close);
        }
    }

    pub(crate) fn close_sessions_for(&self, controller_id: &str, except: Option<u64>) {
        let sids: Vec<u64> = lock(&self.sessions)
            .iter()
            .filter(|(sid, s)| {
                Some(**sid) != except && s.controller_id.as_deref() == Some(controller_id)
            })
            .map(|(sid, _)| *sid)
            .collect();
        for sid in sids {
            self.close_session(sid);
        }
    }

    pub(crate) fn close_authorized_sessions(&self) {
        let sids: Vec<u64> = lock(&self.sessions)
            .iter()
            .filter(|(_, s)| s.controller_id.is_some())
            .map(|(sid, _)| *sid)
            .collect();
        for sid in sids {
            self.close_session(sid);
        }
    }

    pub(crate) fn close_all_sessions(&self) {
        let sids: Vec<u64> = lock(&self.sessions).keys().copied().collect();
        for sid in sids {
            self.close_session(sid);
        }
    }
}
