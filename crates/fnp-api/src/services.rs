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
