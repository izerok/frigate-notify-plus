//! M4 HomeKit assembly (SPEC §4.4): the HAP bridge lives on the
//! Engine next to MQTT. `alerts.controls.homekit_enabled` is the
//! only config key (bridge name `Frigate Notify`, port 51826 and
//! the setup code are hardcoded/generated, Go parity); turning it
//! off stops the bridge and withdraws mDNS — that toggle is also
//! the documented kill switch if a real-device quirk ever needs
//! the Go sidecar fuse (HOMEKIT-SAMPLE §8; no sidecar is built
//! pre-emptively).
//!
//! Synchronisation is a full-snapshot diff, mirroring the MQTT
//! retained republish: every switch/scene/sensor/motion change
//! funnels into `switches_changed()`, which rebuilds the neutral
//! snapshot (fnp-homekit) and hands it to the bridge. Structure
//! changes and renames bump c# inside the bridge; value-only
//! changes push EVENTs. The HomeKit leg is deliberately *outside*
//! the `controls_mqtt_enabled` gate — disabling MQTT control must
//! not freeze HomeKit (integration audit pitfall 1).
//!
//! Lock order: switches → motion → homekit slot. Snapshot clones
//! happen under the first two, the diff/EVENT/mDNS work happens
//! with none of them held, serialised by `homekit_sync` so two
//! concurrent `switches_changed()` calls cannot deliver an older
//! snapshot after a newer one.

use crate::engine::{Engine, lock};
use fnp_api::Services;
use fnp_homekit::{AccessoryKind, HomeKitDetail, HomeKitStatus, Snapshot};
use fnp_homekit_hap::{AccessoryDef, HapCallback, HapConfig, HapHandle, WriteOutcome};
use serde_json::{Value as JsonValue, json};
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

pub(crate) struct HomeKitSlot {
    handle: Option<HapHandle>,
    fingerprint: String,
    error: Option<String>,
    starting: bool,
    /// Generation that owns the in-flight start, so a stale
    /// spawn only clears `starting` it still owns.
    starting_generation: u64,
    /// Shutdown of a previous bridge still in flight (disable
    /// path). The next start must await it or it can collide
    /// with the old listener on 51826 (review P1-4 同族 P2).
    stopping: Option<tokio::task::JoinHandle<()>>,
    generation: u64,
    dir: PathBuf,
    port: u16,
    mdns: bool,
    last_accessories: Vec<fnp_homekit::AccessorySnapshot>,
    warnings: Vec<String>,
    last_attempt: Option<Instant>,
}

impl HomeKitSlot {
    pub(crate) fn new(data_dir: &std::path::Path) -> Self {
        HomeKitSlot {
            handle: None,
            fingerprint: String::new(),
            error: None,
            starting: false,
            starting_generation: 0,
            stopping: None,
            generation: 0,
            dir: data_dir.join("homekit"),
            port: fnp_homekit::HAP_PORT,
            mdns: true,
            last_accessories: Vec::new(),
            warnings: Vec::new(),
            last_attempt: None,
        }
    }
}

fn to_hap(snapshot: &Snapshot) -> Vec<AccessoryDef> {
    snapshot
        .accessories
        .iter()
        .map(|a| AccessoryDef {
            aid: a.aid,
            name: a.name.clone(),
            model: a.model.clone(),
            serial: a.serial.clone(),
            kind: match a.kind {
                AccessoryKind::Bridge => fnp_homekit_hap::AccessoryKind::Bridge,
                AccessoryKind::Switch => fnp_homekit_hap::AccessoryKind::Switch,
                AccessoryKind::Scene => fnp_homekit_hap::AccessoryKind::Scene,
                AccessoryKind::MotionSensor => fnp_homekit_hap::AccessoryKind::MotionSensor,
            },
            on: a.on,
        })
        .collect()
}

/// HAP write callback: Home → store. Holds only a Weak engine so
/// a stopped bridge never keeps the engine alive.
struct EngineCallback {
    engine: Weak<Engine>,
}

impl HapCallback for EngineCallback {
    fn on_write(&self, aid: u64, value: bool) -> bool {
        self.engine
            .upgrade()
            .is_some_and(|engine| engine.apply_homekit_write(aid, value).is_some())
    }
    fn on_write_outcome(&self, aid: u64, value: bool) -> WriteOutcome {
        match self
            .engine
            .upgrade()
            .and_then(|engine| engine.apply_homekit_write(aid, value))
        {
            Some(reflected) => WriteOutcome::Reflected(reflected),
            None => WriteOutcome::Rejected,
        }
    }
    fn on_identify(&self, aid: u64) {
        tracing::info!(aid, "homekit identify requested");
    }
}

impl Engine {
    /// Point the bridge at its pairing directory (resolved once
    /// by the runtime loader, shared with sealed export/import).
    /// `port`/`mdns` overrides exist for tests; production keeps
    /// 51826 + mDNS on.
    pub fn configure_homekit(&self, dir: PathBuf, port: u16, mdns: bool) {
        let mut slot = lock(&self.homekit);
        slot.dir = dir;
        slot.port = port;
        slot.mdns = mdns;
    }

    pub fn homekit_dir(&self) -> PathBuf {
        lock(&self.homekit).dir.clone()
    }

    /// Clone root+motion under the store locks (switches →
    /// motion), build the neutral snapshot outside them.
    pub(crate) fn homekit_snapshot(&self) -> Snapshot {
        let (root, motion) = {
            let switches = lock(&self.switches);
            let root = switches.root.clone();
            let motion: std::collections::BTreeMap<String, bool> = lock(&self.motion)
                .iter()
                .map(|(camera, (on, _))| (camera.clone(), *on))
                .collect();
            (root, motion)
        };
        fnp_homekit::build_snapshot(&root, &motion)
    }

    /// Start/stop/restart the bridge to match config. Called at
    /// engine start, on every config patch, on the scheduler tick
    /// (throttled retry after a failed start) and after a sealed
    /// import (`force`). A bridge that fails to start degrades to
    /// an explicit error status — it never takes the engine or
    /// the notification path down with it.
    pub(crate) fn reconcile_homekit(self: &Arc<Self>, force: bool) {
        let enabled = self.typed().controls_homekit_enabled;
        let (old_handle, stopping, generation, dir, port, mdns) = {
            let mut slot = lock(&self.homekit);
            let fingerprint = format!(
                "{enabled}:{}:{}:{}",
                slot.dir.display(),
                slot.port,
                slot.mdns
            );
            if !enabled {
                if slot.handle.is_none() && slot.fingerprint == fingerprint && !force {
                    return;
                }
                slot.generation = slot.generation.wrapping_add(1);
                slot.fingerprint = fingerprint;
                slot.error = None;
                slot.starting = false;
                slot.last_accessories.clear();
                slot.warnings.clear();
                let old = slot.handle.take();
                let prev_stopping = slot.stopping.take();
                if old.is_some() || prev_stopping.is_some() {
                    tracing::info!("homekit disabled by config; stopping bridge");
                    // Keep the shutdown joinable: a rapid
                    // disable→enable must wait for the old
                    // listener to release 51826 instead of
                    // failing the new start and waiting out the
                    // 60s retry throttle.
                    slot.stopping = Some(tokio::spawn(async move {
                        if let Some(prev) = prev_stopping {
                            let _ = prev.await;
                        }
                        if let Some(handle) = old {
                            handle.shutdown().await;
                        }
                    }));
                }
                return;
            }
            if !force && slot.fingerprint == fingerprint {
                if slot.handle.is_some() || slot.starting {
                    return;
                }
                // Failed start: retry at most once a minute (the
                // scheduler tick calls this), so a corrupt store
                // does not spin, but a transient port conflict
                // heals without a config change.
                if let Some(at) = slot.last_attempt {
                    if at.elapsed() < Duration::from_secs(60) {
                        return;
                    }
                }
            }
            slot.generation = slot.generation.wrapping_add(1);
            slot.fingerprint = fingerprint;
            slot.starting = true;
            slot.starting_generation = slot.generation;
            slot.last_attempt = Some(Instant::now());
            slot.last_accessories.clear();
            (
                slot.handle.take(),
                slot.stopping.take(),
                slot.generation,
                slot.dir.clone(),
                slot.port,
                slot.mdns,
            )
        };
        let engine = self.clone();
        tokio::spawn(async move {
            if let Some(stopping) = stopping {
                let _ = stopping.await;
            }
            if let Some(old) = old_handle {
                old.shutdown().await;
            }
            // A stop-for-import / disable may have superseded
            // this start while the old bridge was shutting down:
            // do not touch the store directory at all then.
            {
                let mut slot = lock(&engine.homekit);
                if slot.generation != generation {
                    if slot.starting_generation == generation {
                        slot.starting = false;
                    }
                    return;
                }
            }
            let snapshot = engine.homekit_snapshot();
            let mut cfg =
                HapConfig::new(dir, fnp_core::VERSION.trim_start_matches('v').to_string());
            cfg.port = port;
            cfg.mdns = mdns;
            let callback: Arc<dyn HapCallback> = Arc::new(EngineCallback {
                engine: Arc::downgrade(&engine),
            });
            match HapHandle::start(cfg, to_hap(&snapshot), callback).await {
                Ok(handle) => {
                    let stale = {
                        let mut slot = lock(&engine.homekit);
                        if slot.generation != generation {
                            true
                        } else {
                            slot.handle = Some(handle.clone());
                            slot.error = None;
                            slot.starting = false;
                            slot.last_accessories = snapshot.accessories.clone();
                            slot.warnings = snapshot.warnings.clone();
                            false
                        }
                    };
                    if stale {
                        {
                            let mut slot = lock(&engine.homekit);
                            if slot.starting_generation == generation {
                                slot.starting = false;
                            }
                        }
                        handle.shutdown().await;
                        return;
                    }
                    // Catch anything that changed while starting.
                    engine.sync_homekit();
                }
                Err(e) => {
                    tracing::error!(error = %e, "homekit bridge failed to start; engine continues without it");
                    let mut slot = lock(&engine.homekit);
                    if slot.starting_generation == generation {
                        slot.starting = false;
                    }
                    if slot.generation == generation {
                        slot.error = Some(e.to_string());
                        slot.handle = None;
                    }
                }
            }
        });
    }

    /// Full-snapshot diff into the running bridge. Serialised so
    /// snapshots apply in the order they were taken; EVENTs and
    /// c# persistence happen inside the bridge with no engine
    /// lock held.
    pub(crate) fn sync_homekit(&self) {
        let _serial = lock(&self.homekit_sync);
        let handle = {
            let slot = lock(&self.homekit);
            match &slot.handle {
                Some(handle) => handle.clone(),
                None => return,
            }
        };
        let snapshot = self.homekit_snapshot();
        {
            let slot = lock(&self.homekit);
            if slot.last_accessories == snapshot.accessories {
                // Idempotent re-notify (delete double-notify,
                // scene-off, motion re-trigger): no diff, no
                // EVENT, and above all no c# bump.
                return;
            }
        }
        match handle.sync_accessories(to_hap(&snapshot)) {
            Ok(()) => {
                let mut slot = lock(&self.homekit);
                slot.last_accessories = snapshot.accessories;
                slot.warnings = snapshot.warnings;
                slot.error = None;
            }
            Err(e) => {
                tracing::warn!(error = %e, "homekit accessory sync failed; will retry on next change");
                lock(&self.homekit).error = Some(e.to_string());
            }
        }
    }

    /// Home wrote a switch/scene tile. Same clone-apply-save-swap
    /// path as an MQTT command, ledger source `homekit`, scene
    /// activation publishes the bound Frigate profile. Returns
    /// the reflected state after the write (scene OFF is a no-op,
    /// so the reflection can differ from the written value), or
    /// `None` to reject the write (unknown/hidden/sensor aid,
    /// save failure) without touching the published value.
    pub(crate) fn apply_homekit_write(&self, aid: u64, value: bool) -> Option<bool> {
        let snapshot = self.homekit_snapshot();
        let entry = snapshot
            .entries
            .iter()
            .find(|e| e.aid == Some(aid) && e.visible)?;
        let slug = entry.slug.clone();
        match entry.kind {
            AccessoryKind::Switch => {
                let mut switches = lock(&self.switches);
                let mut work = switches.clone();
                if let Err(e) = work.set_enabled(&slug, value, &fnp_store::now_rfc3339()) {
                    tracing::warn!(slug, error = %e, "homekit switch write rejected");
                    return None;
                }
                if let Err(e) = work.save() {
                    tracing::warn!(error = %e, "homekit switch save failed; write rejected");
                    return None;
                }
                *switches = work;
                drop(switches);
                self.record_system(
                    "homekit",
                    &format!(
                        "switch {slug} {}",
                        if value { "enabled" } else { "disabled" }
                    ),
                    vec![format!("controls.switches.{slug}")],
                );
                self.switches_changed();
                let reflected = lock(&self.switches).row_enabled(&slug).unwrap_or(value);
                Some(reflected)
            }
            AccessoryKind::Scene => {
                let (changed, profile) = {
                    let mut switches = lock(&self.switches);
                    let mut work = switches.clone();
                    match work.activate_scene(&slug, value, &fnp_store::now_rfc3339()) {
                        Ok(pair) => {
                            if let Err(e) = work.save() {
                                tracing::warn!(error = %e, "homekit scene save failed; write rejected");
                                return None;
                            }
                            *switches = work;
                            pair
                        }
                        Err(e) => {
                            tracing::warn!(slug, error = %e, "homekit scene write rejected");
                            return None;
                        }
                    }
                };
                self.record_system(
                    "homekit",
                    &format!(
                        "scene {slug} {} (changed {changed:?})",
                        if value { "activated" } else { "off" }
                    ),
                    vec![format!("controls.scenes.{slug}")],
                );
                self.switches_changed();
                if value {
                    self.scene_activated(&slug, profile);
                }
                let reflected = lock(&self.switches).scene_state(&slug).unwrap_or(false);
                Some(reflected)
            }
            // Bridge and motion sensors are read-only in Home.
            AccessoryKind::Bridge | AccessoryKind::MotionSensor => None,
        }
    }

    /// Public status (capabilities/status endpoints): never
    /// carries the setup code or URI, and the error text is
    /// status-level only — local paths, quarantined file names
    /// and controller ids stay in the authenticated detail
    /// (review P2-3).
    pub(crate) fn homekit_public_status(&self) -> HomeKitStatus {
        self.homekit_status_inner(false)
    }

    fn homekit_status_inner(&self, detailed: bool) -> HomeKitStatus {
        let enabled = self.typed().controls_homekit_enabled;
        if !enabled {
            return HomeKitStatus::disabled();
        }
        let (handle, error, starting, warnings) = {
            let slot = lock(&self.homekit);
            (
                slot.handle.clone(),
                slot.error.clone(),
                slot.starting,
                slot.warnings.clone(),
            )
        };
        if let Some(handle) = handle {
            let st = handle.status();
            let mut errors: Vec<String> = Vec::new();
            if let Some(e) = st.error.clone() {
                errors.push(e);
            }
            if let Some(e) = error {
                if !errors.contains(&e) {
                    errors.push(e);
                }
            }
            errors.extend(warnings);
            let error = if errors.is_empty() {
                None
            } else if detailed {
                Some(errors.join("; "))
            } else {
                Some("HomeKit 需要处理（详情见高级模式 HomeKit 页）".to_string())
            };
            let status = if error.is_some() {
                "error"
            } else if st.paired {
                "paired"
            } else {
                "unpaired"
            };
            let message = match status {
                "paired" => format!("HomeKit 桥运行中，已配对 {} 个控制器", st.pairings),
                "error" => "HomeKit 桥运行中，但有需要处理的问题（见 error）".to_string(),
                _ => "HomeKit 桥运行中，等待配对（配对码在高级模式 HomeKit 页）".to_string(),
            };
            return HomeKitStatus {
                available: st.available,
                enabled: true,
                paired: st.paired,
                pairings: st.pairings,
                status: status.to_string(),
                config_number: Some(st.config_number),
                accessory_count: st.accessories,
                identity_regenerated: st.identity_regenerated,
                error,
                paired_data_preserved: true,
                message,
            };
        }
        if starting {
            let mut status = HomeKitStatus::unavailable("HomeKit 桥正在启动");
            status.status = "starting".to_string();
            return status;
        }
        if let Some(error) = error {
            let mut status =
                HomeKitStatus::unavailable("HomeKit 桥启动失败，通知引擎不受影响；修复后自动重试");
            status.status = "error".to_string();
            status.error = Some(if detailed {
                error
            } else {
                "HomeKit 桥启动失败（详情见高级模式 HomeKit 页）".to_string()
            });
            return status;
        }
        HomeKitStatus::unavailable("HomeKit 桥未运行（引擎尚未启动）")
    }

    /// Authenticated detail: public status + setup material +
    /// read-only aid inventory.
    pub(crate) fn homekit_detail(&self) -> HomeKitDetail {
        let status = self.homekit_status_inner(true);
        let snapshot = self.homekit_snapshot();
        let handle = lock(&self.homekit).handle.clone();
        let (setup_code, setup_uri, bridge_id, setup_id, port) = match &handle {
            Some(handle) => {
                let st = handle.status();
                (
                    Some(st.setup_code),
                    Some(st.setup_uri),
                    Some(st.bridge_id),
                    Some(st.setup_id),
                    Some(st.port),
                )
            }
            None => (None, None, None, None, None),
        };
        HomeKitDetail {
            status,
            setup_code,
            setup_uri,
            bridge_id,
            setup_id,
            port,
            accessories: snapshot.entries,
            warnings: snapshot.warnings,
        }
    }

    pub(crate) fn homekit_detail_json(&self) -> JsonValue {
        serde_json::to_value(self.homekit_detail())
            .unwrap_or_else(|_| json!({"available": false, "status": "unavailable"}))
    }

    /// Forget/reset must work exactly when the bridge is NOT
    /// running (review P1-3): a corrupt keypair/uuid refuses
    /// startup with "reset the HomeKit identity" guidance, and
    /// the console is the recovery surface — no SSH file surgery.
    /// Live bridge → in-process atomic path; no bridge (error /
    /// disabled) → offline store operation, then reconcile so an
    /// enabled bridge restarts onto the repaired store. While a
    /// start is in flight the caller retries instead of racing
    /// the loader.
    fn homekit_recovery_target(&self) -> Result<Result<HapHandle, PathBuf>, fnp_api::ServiceError> {
        let slot = lock(&self.homekit);
        if slot.starting {
            return Err(fnp_api::ServiceError::unavailable(
                "homekit bridge is starting; retry in a moment",
            ));
        }
        Ok(match &slot.handle {
            Some(handle) => Ok(handle.clone()),
            None => Err(slot.dir.clone()),
        })
    }

    fn after_offline_homekit_change(&self) {
        {
            let mut slot = lock(&self.homekit);
            slot.error = None;
            slot.last_attempt = None;
            slot.fingerprint.clear();
        }
        if let Some(engine) = lock(&self.self_ref)
            .as_ref()
            .and_then(|weak| weak.upgrade())
        {
            // Enabled: restart onto the repaired store now.
            // Disabled: reconcile is a no-op stop; the new
            // identity/pairing state applies on next enable.
            engine.reconcile_homekit(true);
        }
    }

    pub(crate) fn homekit_forget_pairings(&self) -> Result<JsonValue, fnp_api::ServiceError> {
        match self.homekit_recovery_target()? {
            Ok(handle) => handle
                .forget_pairings()
                .map_err(|e| fnp_api::ServiceError::unavailable(e.to_string()))?,
            Err(dir) => {
                fnp_homekit_hap::forget_pairings_offline(&dir)
                    .map_err(|e| fnp_api::ServiceError::unavailable(e.to_string()))?;
                self.after_offline_homekit_change();
            }
        }
        Ok(self.homekit_detail_json())
    }

    pub(crate) fn homekit_reset_identity(&self) -> Result<JsonValue, fnp_api::ServiceError> {
        match self.homekit_recovery_target()? {
            Ok(handle) => handle
                .reset_identity()
                .map_err(|e| fnp_api::ServiceError::unavailable(e.to_string()))?,
            Err(dir) => {
                fnp_homekit_hap::reset_identity_offline(&dir)
                    .map_err(|e| fnp_api::ServiceError::unavailable(e.to_string()))?;
                self.after_offline_homekit_change();
            }
        }
        Ok(self.homekit_detail_json())
    }

    /// Stop the bridge and wait until it is fully down —
    /// including an in-flight start and a pending disable
    /// shutdown — before a sealed import swaps the `homekit/`
    /// directory (review P1-4). Until this returns Ok, the old
    /// bridge could still write pairings/version into the
    /// directory being replaced. The caller restarts the bridge
    /// afterwards via `state_restored(true)` (also on import
    /// failure, onto the unchanged store).
    pub async fn stop_homekit_for_import(&self) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut bumped = false;
        loop {
            let (handle, stopping, starting) = {
                let mut slot = lock(&self.homekit);
                if !bumped {
                    // Invalidate any in-flight start; it aborts
                    // before touching the store or shuts its
                    // fresh bridge down as stale.
                    slot.generation = slot.generation.wrapping_add(1);
                    bumped = true;
                }
                (slot.handle.take(), slot.stopping.take(), slot.starting)
            };
            if let Some(stopping) = stopping {
                let _ = stopping.await;
            }
            if let Some(handle) = handle {
                handle.shutdown().await;
            }
            if !starting {
                let mut slot = lock(&self.homekit);
                slot.fingerprint.clear();
                slot.last_accessories.clear();
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(
                    "homekit bridge did not stop in time; sealed import aborted".to_string()
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Stop the bridge and withdraw mDNS (process shutdown).
    /// Pairing state on disk is untouched; c#/configHash are
    /// persisted on every change, never only at shutdown.
    pub async fn shutdown_homekit(&self) {
        let (handle, stopping) = {
            let mut slot = lock(&self.homekit);
            slot.generation = slot.generation.wrapping_add(1);
            slot.starting = false;
            (slot.handle.take(), slot.stopping.take())
        };
        if let Some(stopping) = stopping {
            let _ = stopping.await;
        }
        if let Some(handle) = handle {
            handle.shutdown().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fnp-homekit-unit-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    async fn wait_running(engine: &Arc<Engine>) -> HomeKitDetail {
        for _ in 0..100 {
            let detail = engine.homekit_detail();
            if detail.setup_code.is_some() {
                return detail;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!(
            "bridge did not start: {:?}",
            engine.homekit_public_status().status
        );
    }

    fn aid_of(detail: &HomeKitDetail, slug: &str) -> u64 {
        detail
            .accessories
            .iter()
            .find(|a| a.slug == slug)
            .and_then(|a| a.aid)
            .unwrap_or_else(|| panic!("no aid for {slug}"))
    }

    fn on_of(detail: &HomeKitDetail, slug: &str) -> Option<bool> {
        detail
            .accessories
            .iter()
            .find(|a| a.slug == slug)
            .and_then(|a| a.on)
    }

    /// Bidirectional sync at the engine seam the HAP callback
    /// uses: console/motion changes flow out as value-only diffs
    /// (no c# bump), Home writes flow in through clone-apply-
    /// save-swap with ledger source `homekit`, scene OFF reflects
    /// instead of forcing members, and read-only aids reject.
    /// MQTT control is off throughout (audit pitfall 1).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bidirectional_switch_scene_and_motion() {
        let dir = temp_dir("bidir");
        std::fs::write(
            dir.join("config.yml"),
            "alerts:\n  controls:\n    mqtt_enabled: false\n",
        )
        .unwrap();
        let loaded = crate::load(&crate::RuntimeOptions {
            data_dir: Some(dir.clone()),
            homekit_port: Some(0),
            homekit_mdns: Some(false),
            ..Default::default()
        })
        .unwrap();
        let engine = loaded.engine.clone();
        engine.start();
        let detail = wait_running(&engine).await;
        let c0 = detail.status.config_number.unwrap();

        // Structure: custom switch + scene + motion sensor.
        {
            let mut switches = lock(&engine.switches);
            let now = fnp_store::now_rfc3339();
            switches
                .create_custom("porch", "Porch", "all", "", true, false, &now)
                .unwrap();
            switches
                .upsert_scene("away", "Away", &[("porch".into(), false)], None, None, &now)
                .unwrap();
            switches.upsert_sensor("front", true, None, &now).unwrap();
            switches.save().unwrap();
        }
        engine.switches_changed();
        let detail = engine.homekit_detail();
        assert_eq!(
            detail.status.config_number,
            Some(c0 + 1),
            "structure add bumps once"
        );
        let porch_aid = aid_of(&detail, "porch");
        let away_aid = aid_of(&detail, "away");
        let front_aid = aid_of(&detail, "front");
        assert_eq!(on_of(&detail, "porch"), Some(true));
        assert_eq!(on_of(&detail, "away"), Some(false), "member not at target");
        assert_eq!(on_of(&detail, "front"), Some(false));
        let c1 = detail.status.config_number.unwrap();

        // Console value flip: EVENT-only, scene reflection follows.
        {
            let mut switches = lock(&engine.switches);
            switches
                .set_enabled("porch", false, &fnp_store::now_rfc3339())
                .unwrap();
            switches.save().unwrap();
        }
        engine.switches_changed();
        let detail = engine.homekit_detail();
        assert_eq!(
            detail.status.config_number,
            Some(c1),
            "value flip bumped c#"
        );
        assert_eq!(on_of(&detail, "porch"), Some(false));
        assert_eq!(on_of(&detail, "away"), Some(true), "scene reflection");

        // Motion trigger + reset: value-only both ways, and a
        // re-trigger while already on is an idempotent no-op.
        lock(&engine.motion).insert("front".into(), (true, crate::engine::now_unix()));
        engine.switches_changed();
        engine.switches_changed();
        let detail = engine.homekit_detail();
        assert_eq!(detail.status.config_number, Some(c1), "motion bumped c#");
        assert_eq!(on_of(&detail, "front"), Some(true));
        lock(&engine.motion).insert("front".into(), (false, crate::engine::now_unix()));
        engine.switches_changed();
        let detail = engine.homekit_detail();
        assert_eq!(detail.status.config_number, Some(c1));
        assert_eq!(on_of(&detail, "front"), Some(false));

        // Home write -> store + ledger source=homekit.
        assert_eq!(engine.apply_homekit_write(porch_aid, true), Some(true));
        assert_eq!(lock(&engine.switches).row_enabled("porch"), Some(true));
        let history = std::fs::read_to_string(dir.join("history.jsonl")).unwrap();
        assert!(
            history.contains("\"source\":\"homekit\"") && history.contains("switch porch enabled"),
            "ledger missing homekit entry: {history}"
        );
        let detail = engine.homekit_detail();
        assert_eq!(
            detail.status.config_number,
            Some(c1),
            "home write bumped c#"
        );
        assert_eq!(on_of(&detail, "away"), Some(false));

        // Scene ON from Home drives members to target.
        assert_eq!(engine.apply_homekit_write(away_aid, true), Some(true));
        assert_eq!(lock(&engine.switches).row_enabled("porch"), Some(false));
        // Scene OFF is a no-op that reflects ON (correction EVENT
        // material), never forces members back.
        assert_eq!(engine.apply_homekit_write(away_aid, false), Some(true));
        assert_eq!(lock(&engine.switches).row_enabled("porch"), Some(false));

        // Read-only / unknown aids reject without touching state.
        assert_eq!(engine.apply_homekit_write(1, false), None, "bridge aid");
        assert_eq!(
            engine.apply_homekit_write(front_aid, true),
            None,
            "sensor aid"
        );
        assert_eq!(engine.apply_homekit_write(9999, true), None, "unknown aid");
        assert_eq!(lock(&engine.switches).row_enabled("porch"), Some(false));

        engine.shutdown_homekit().await;
        std::fs::remove_dir_all(&dir).ok();
    }

    /// P1-4: stop-for-import fully downs the bridge before the
    /// store directory is swapped; the restarted bridge serves
    /// the swapped identity, and nothing from the old bridge can
    /// write into the new store in between.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stop_for_import_then_swap_then_restart() {
        let dir = temp_dir("import-stop");
        let loaded = crate::load(&crate::RuntimeOptions {
            data_dir: Some(dir.clone()),
            homekit_port: Some(0),
            homekit_mdns: Some(false),
            ..Default::default()
        })
        .unwrap();
        let engine = loaded.engine.clone();
        engine.start();
        let detail = wait_running(&engine).await;
        let old_code = detail.setup_code.clone().unwrap();
        let old_bridge = detail.bridge_id.clone().unwrap();
        let port = detail.port.unwrap();

        engine.stop_homekit_for_import().await.unwrap();
        let detail = engine.homekit_detail();
        assert!(
            detail.setup_code.is_none(),
            "bridge still serving after stop"
        );
        assert!(
            std::net::TcpStream::connect(("127.0.0.1", port)).is_err(),
            "old listener still accepting after stop-for-import"
        );

        // Simulate the sealed-import directory swap while down.
        fnp_homekit_hap::reset_identity_offline(&engine.homekit_dir()).unwrap();
        engine.reconcile_homekit(true);
        let detail = wait_running(&engine).await;
        assert_ne!(detail.bridge_id.as_deref(), Some(old_bridge.as_str()));
        assert_ne!(detail.setup_code.as_deref(), Some(old_code.as_str()));
        assert_eq!(detail.status.pairings, 0);
        engine.shutdown_homekit().await;
        std::fs::remove_dir_all(&dir).ok();
    }

    /// P1-5 runtime leg: a >64-char switch name syncs truncated
    /// with a warning; the bridge stays up and other accessories
    /// keep publishing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn long_switch_name_truncates_and_bridge_stays_up() {
        let dir = temp_dir("long-name");
        let loaded = crate::load(&crate::RuntimeOptions {
            data_dir: Some(dir.clone()),
            homekit_port: Some(0),
            homekit_mdns: Some(false),
            ..Default::default()
        })
        .unwrap();
        let engine = loaded.engine.clone();
        engine.start();
        let _ = wait_running(&engine).await;
        {
            let mut switches = lock(&engine.switches);
            switches
                .create_custom(
                    "longy",
                    &"长".repeat(70),
                    "all",
                    "",
                    true,
                    false,
                    &fnp_store::now_rfc3339(),
                )
                .unwrap();
            switches.save().unwrap();
        }
        engine.switches_changed();
        let detail = engine.homekit_detail();
        assert!(
            detail.status.available,
            "bridge died on long name: {:?}",
            detail.status
        );
        assert!(detail.setup_code.is_some());
        let entry = detail
            .accessories
            .iter()
            .find(|a| a.slug == "longy")
            .expect("longy entry");
        assert!(entry.visible);
        assert_eq!(entry.name.chars().count(), 64);
        assert!(
            detail
                .warnings
                .iter()
                .any(|w| w.contains("truncated to 64")),
            "truncation not surfaced: {:?}",
            detail.warnings
        );
        engine.shutdown_homekit().await;
        std::fs::remove_dir_all(&dir).ok();
    }
}
