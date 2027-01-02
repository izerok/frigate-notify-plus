//! Runtime services behind the R2 API surface. The engine lives in
//! fnp-runtime (assembly/orchestration, SPEC §4.1); fnp-api only
//! defines the contract so handlers stay thin and testable with a
//! stub. Every method returns JSON (or thumbnail bytes) ready for
//! the wire; secrets never appear in results.

use serde_json::{Value as JsonValue, json};
use std::future::Future;
use std::pin::Pin;

pub type ServiceFuture<'a> =
    Pin<Box<dyn Future<Output = Result<JsonValue, ServiceError>> + Send + 'a>>;
pub type ThumbnailFuture<'a> =
    Pin<Box<dyn Future<Output = Result<(String, Vec<u8>), ServiceError>> + Send + 'a>>;

#[derive(Debug, Clone)]
pub struct ServiceError {
    pub status: u16,
    pub code: String,
    pub message: String,
}

impl ServiceError {
    pub fn new(status: u16, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.to_string(),
            message: message.into(),
        }
    }
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(400, "bad_request", message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(404, "not_found", message)
    }
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(503, "unavailable", message)
    }
}

pub trait Services: Send + Sync {
    /// Connection/channel/switch status for the simple home page.
    fn status(&self) -> ServiceFuture<'_>;
    /// Connection test / probe. Body may carry server/username/
    /// password/ignoressl overrides (form values, not saved).
    fn connection_test(&self, body: JsonValue) -> ServiceFuture<'_>;
    /// Channel test send. Body: {index?, fields?} form overrides.
    fn channel_test(&self, provider: String, body: JsonValue) -> ServiceFuture<'_>;
    /// Simple records list. Query: kind/decision/camera/q/limit/offset.
    fn records(&self, query: JsonValue) -> ServiceFuture<'_>;
    /// One record detail with 为什么没推 source distinction.
    fn record_detail(&self, id: String) -> ServiceFuture<'_>;
    /// Recent changes with thumbnail URLs.
    fn recent(&self, limit: usize) -> ServiceFuture<'_>;
    /// Real snapshot thumbnail proxy for one record; failure is an
    /// explicit error state, never a placeholder image.
    fn thumbnail(&self, record_id: String) -> ThumbnailFuture<'_>;
    /// Server-side camera list (Frigate is the source of truth).
    fn cameras(&self) -> ServiceFuture<'_>;
    /// Reconcile camera switches from the server-side list only;
    /// any client-supplied ids are ignored (R1 debt, SPEC R2).
    fn reconcile_cameras(&self) -> ServiceFuture<'_>;
    /// Run one scheduled summary now (立即发一次). Body may carry
    /// `content` overrides from the simple form, or an `ephemeral`
    /// task when no simple task exists yet (send without saving).
    fn run_summary(&self, task_id: String, body: JsonValue) -> ServiceFuture<'_>;
    /// Scheduled summary tasks + last-fired state.
    fn summaries(&self) -> ServiceFuture<'_>;
    /// Ledger记账 for config patches / switch changes
    /// (MAPPING §4.2.9): source endpoint + changed paths.
    fn record_system(&self, source: &str, detail: &str, changed_paths: Vec<String>);
    /// Hot-apply after a config patch (MQTT reconnect etc.).
    fn config_changed(&self);
    /// Republish retained switch state after a switch change.
    fn switches_changed(&self);
    // ---- M2 advanced surface (default: honest not-started) ----
    /// Ledger filtered page. Query mirrors LedgerQuery fields.
    fn ledger_query(&self, _query: JsonValue) -> ServiceFuture<'_> {
        Box::pin(async { Ok(json!({"records": [], "total": 0})) })
    }
    fn ledger_detail(&self, _id: String) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::not_found("ledger entry not found")) })
    }
    /// Export: returns {content_type, filename, body}.
    fn ledger_export(&self, _query: JsonValue) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("engine not started")) })
    }
    fn ledger_summary(&self, _query: JsonValue) -> ServiceFuture<'_> {
        Box::pin(async { Ok(json!({"total": 0})) })
    }
    /// Structured ask over the ledger (no GenAI, SPEC §3.3).
    fn ask(&self, _body: JsonValue) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("engine not started")) })
    }
    fn feedback_mark(&self, _body: JsonValue) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("engine not started")) })
    }
    fn feedback_noise(&self, _query: JsonValue) -> ServiceFuture<'_> {
        Box::pin(async { Ok(json!({"marked": 0})) })
    }
    fn mute_get(&self) -> ServiceFuture<'_> {
        Box::pin(async { Ok(json!({"global": {"active": false}, "cameras": []})) })
    }
    fn mute_set(&self, _body: JsonValue) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("engine not started")) })
    }
    fn mute_clear(&self, _body: JsonValue) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("engine not started")) })
    }
    ///改参预演 replay: candidate config vs history, unknown明示.
    fn replay_preview(&self, _body: JsonValue) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("engine not started")) })
    }
    /// Controls MQTT/HA discovery status (topics verbatim).
    fn controls_mqtt(&self) -> ServiceFuture<'_> {
        Box::pin(async { Ok(json!({"enabled": false, "topics": []})) })
    }
    /// Acknowledge a review (stops reremind/escalation, held cancel).
    fn ack(&self, _body: JsonValue) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("engine not started")) })
    }
    /// Scene activated: publish bound Frigate profile if any.
    fn scene_activated(&self, _slug: &str, _frigate_profile: Option<String>) {}
    /// Publish a Frigate profile switch over the runtime's existing
    /// MQTT connection (preferred path, Go parity). The default
    /// `profile_publish_not_wired` error tells the API layer to use
    /// its one-shot MQTT fallback until the runtime wires this.
    fn frigate_profile_set(&self, _name: String) -> ServiceFuture<'_> {
        Box::pin(async {
            Err(ServiceError::new(
                503,
                "profile_publish_not_wired",
                "runtime profile publish hook not wired",
            ))
        })
    }
    /// Tracked classification states for the profile card.
    fn classification_states(&self) -> ServiceFuture<'_> {
        Box::pin(async { Ok(json!([])) })
    }
    /// Backup restore / sealed import landed on disk: reload
    /// mute/stats/templates and resync HomeKit.
    /// `homekit_replaced` is true only for the sealed import
    /// (the pairing identity directory was swapped, so the
    /// bridge must restart onto it); a plain backup restore only
    /// needs a full accessory diff. Default no-op — the API
    /// already reloads config/switches/auth itself and says so
    /// in its response warnings.
    fn state_restored(&self, _homekit_replaced: bool) {}
    /// Stop the HomeKit bridge and wait until it is fully down
    /// before a sealed import swaps the `homekit/` directory
    /// (review P1-4: the old bridge must not write pairings or
    /// version into the imported store). The caller restarts it
    /// via `state_restored(true)` after the swap — and also on
    /// import failure, onto the unchanged store. Default: no
    /// bridge, nothing to stop.
    fn homekit_stop_for_import(&self) -> ServiceFuture<'_> {
        Box::pin(async { Ok(json!({"status": "ok"})) })
    }
    // ---- M4 HomeKit (SPEC §4.4) ----
    /// Public bridge status for the unauthenticated capabilities
    /// endpoint. Must never carry the setup code/URI.
    fn homekit_public(&self) -> JsonValue {
        use fnp_homekit::HomeKitBridge;
        serde_json::to_value(fnp_homekit::NullHomeKit::default().status())
            .unwrap_or_else(|_| json!({"available": false, "status": "unavailable"}))
    }
    /// Authenticated bridge detail: setup code/URI, pairing
    /// count, config number and the read-only aid inventory.
    fn homekit_detail(&self) -> ServiceFuture<'_> {
        Box::pin(async {
            use fnp_homekit::HomeKitBridge;
            Ok(
                serde_json::to_value(fnp_homekit::NullHomeKit::default().detail())
                    .unwrap_or_else(|_| json!({"available": false, "status": "unavailable"})),
            )
        })
    }
    /// Delete every pairing; pair-setup reopens with the same
    /// setup code. The API layer enforces explicit confirmation.
    fn homekit_forget_pairings(&self) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("homekit bridge is not running")) })
    }
    /// New bridge identity (new setup code, all pairings gone).
    /// The API layer enforces explicit confirmation.
    fn homekit_reset_identity(&self) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("homekit bridge is not running")) })
    }
    /// Entity deleted: clear retained state/discovery topics.
    fn switch_deleted(&self, _kind: &str, _slug: &str) {}
    // ---- M3-B delivery infrastructure ----
    /// Redelivery queue + backfill snapshot
    /// (`{delivery_queue, mqtt_backfill}`).
    fn delivery_queue(&self) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("engine not started")) })
    }
    /// Retry one queued entry now. Errors: 404 unknown id,
    /// 409 in flight / queue toggle off.
    fn delivery_queue_retry(&self, _id: String) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("engine not started")) })
    }
    /// Cancel one queued entry. Errors: 404 unknown id,
    /// 409 in flight.
    fn delivery_queue_cancel(&self, _id: String) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("engine not started")) })
    }
    /// Ping the saved monitor URL once (never a request-supplied
    /// URL). 400 when no URL is configured.
    fn monitor_test(&self) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("engine not started")) })
    }
    /// Signed action-button callback (ntfy/Gotify). The token is
    /// the credential; the route is exempt from console auth.
    fn action_callback(&self, _token: String) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("engine not started")) })
    }
    /// Action-button wiring status (Go /api/v1/actions/status).
    fn actions_status(&self) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("engine not started")) })
    }
}

/// Honest placeholder used when no engine is attached (unit tests):
/// reports not-started instead of faking connected/sent state.
pub struct NoopServices;

fn noop_json() -> JsonValue {
    json!({
        "status": "not_started",
        "connected": false,
        "message": "engine not started",
    })
}

impl Services for NoopServices {
    fn status(&self) -> ServiceFuture<'_> {
        Box::pin(async { Ok(noop_json()) })
    }
    fn connection_test(&self, _body: JsonValue) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("engine not started")) })
    }
    fn channel_test(&self, _provider: String, _body: JsonValue) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("engine not started")) })
    }
    fn records(&self, _query: JsonValue) -> ServiceFuture<'_> {
        Box::pin(async { Ok(json!({"records": [], "total": 0})) })
    }
    fn record_detail(&self, _id: String) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::not_found("record not found")) })
    }
    fn recent(&self, _limit: usize) -> ServiceFuture<'_> {
        Box::pin(async { Ok(json!({"recent": []})) })
    }
    fn thumbnail(&self, _record_id: String) -> ThumbnailFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("engine not started")) })
    }
    fn cameras(&self) -> ServiceFuture<'_> {
        Box::pin(async { Ok(json!({"cameras": [], "source": "not_started"})) })
    }
    fn reconcile_cameras(&self) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("engine not started")) })
    }
    fn run_summary(&self, _task_id: String, _body: JsonValue) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("engine not started")) })
    }
    fn summaries(&self) -> ServiceFuture<'_> {
        Box::pin(async { Ok(json!({"summaries": []})) })
    }
    fn record_system(&self, _source: &str, _detail: &str, _changed_paths: Vec<String>) {}
    fn config_changed(&self) {}
    fn switches_changed(&self) {}
}
