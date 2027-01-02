//! HTTP API (axum) plus the embedded R3 simple-mode SPA. R1 surface plus R2: connection test/probe,
//! channel test send, status, simple records, recent changes with
//! real thumbnail proxy, server-side camera reconcile and scheduled
//! summary run. The full 77+15 legacy route surface is restored
//! across M2/M3 (SPEC §3.1); nothing here fakes a result.

pub mod assets;
pub mod diag;
pub mod services;
pub mod system;
pub use services::{NoopServices, ServiceError, Services};

use axum::{
    Extension, Json, Router,
    extract::{ConnectInfo, Path, Query, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post},
};
use serde::Deserialize;
use serde_json::{Value as JsonValue, json};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};

/// Poison-tolerant lock: one handler panic must not wedge every later
/// request behind a PoisonError. The guarded state is only ever
/// mutated through clone-apply-save-swap or whole-request patch
/// application, so recovering the inner value is safe here.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Per-remote identity for rate limiting. Behind the real server this
/// is the TCP peer; in-process tests have no peer and share "local".
fn remote_of(connect: &Option<Extension<ConnectInfo<SocketAddr>>>) -> String {
    connect
        .as_ref()
        .map(|c| c.0.0.ip().to_string())
        .unwrap_or_else(|| "local".to_string())
}

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Mutex<fnp_config::ConfigDoc>>,
    pub switches: Arc<Mutex<fnp_store::SwitchesDoc>>,
    pub auth: Arc<Mutex<fnp_store::AuthStore>>,
    /// `simple` for a fresh data dir, `advanced` when legacy data was
    /// detected (SPEC §1.2). The frontend persists its own choice.
    pub default_mode: &'static str,
    pub services: Arc<dyn Services>,
    /// Resolved `homekit/` pairing directory (runtime resolves it
    /// once so the bridge and the sealed export/import can never
    /// disagree about where the identity lives).
    pub homekit_dir: Option<std::path::PathBuf>,
    /// True data directory when the runtime passes it through;
    /// backup/diagnostics path derivation falls back to
    /// $FN_DATA_DIR, then the config directory.
    pub data_dir: Option<std::path::PathBuf>,
    /// Update-check cache (6h TTL, Go parity).
    pub update_cache: Arc<tokio::sync::Mutex<fnp_frigate::update::UpdateCheckState>>,
}

impl AppState {
    pub fn new(
        config: fnp_config::ConfigDoc,
        switches: fnp_store::SwitchesDoc,
        auth: fnp_store::AuthStore,
        default_mode: &'static str,
    ) -> Self {
        Self {
            config: Arc::new(Mutex::new(config)),
            switches: Arc::new(Mutex::new(switches)),
            auth: Arc::new(Mutex::new(auth)),
            default_mode,
            services: Arc::new(NoopServices),
            homekit_dir: None,
            data_dir: None,
            update_cache: Arc::new(tokio::sync::Mutex::new(
                fnp_frigate::update::UpdateCheckState::default(),
            )),
        }
    }

    pub fn with_services(mut self, services: Arc<dyn Services>) -> Self {
        self.services = services;
        self
    }

    pub fn with_data_dir(mut self, data_dir: std::path::PathBuf) -> Self {
        self.data_dir = Some(data_dir);
        self
    }

    pub fn with_homekit_dir(mut self, homekit_dir: std::path::PathBuf) -> Self {
        self.homekit_dir = Some(homekit_dir);
        self
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/capabilities", get(capabilities))
        .route("/api/v1/capabilities", get(capabilities))
        .route("/api/v1/healthz", get(healthz))
        .route("/api/v1/readyz", get(healthz))
        .route("/api/v1/version", get(version))
        .route("/api/v1/config", get(get_config))
        .route("/api/v1/config/simple", patch(patch_simple))
        .route("/api/v1/config/advanced", patch(patch_advanced))
        .route("/api/v1/migration-report", get(migration_report))
        .route("/api/migration-report", get(migration_report))
        .route("/api/v1/auth/status", get(auth_status))
        .route("/api/v1/auth/login", post(auth_login))
        .route("/api/v1/auth/logout", post(auth_logout))
        .route("/api/v1/auth/password", post(auth_password))
        .route("/api/v1/auth/disable", post(auth_disable))
        .route("/api/v1/controls", get(get_controls))
        .route("/api/v1/controls/instant", post(set_instant))
        .route("/api/v1/controls/switches/{slug}", post(set_switch))
        .route(
            "/api/v1/controls/cameras/reconcile",
            post(reconcile_cameras),
        )
        .route("/api/v1/status", get(get_status))
        .route("/api/v1/connection/test", post(connection_test))
        .route("/api/v1/connection/probe", post(connection_test))
        .route("/api/v1/channels/{provider}/test", post(channel_test))
        .route("/api/v1/records", get(get_records))
        .route("/api/v1/records/{id}", get(get_record_detail))
        .route("/api/v1/recent", get(get_recent))
        .route("/api/v1/recent/{id}/thumbnail", get(get_thumbnail))
        .route("/api/v1/cameras", get(get_cameras))
        .route("/api/v1/summaries", get(get_summaries))
        .route("/api/v1/summaries/{id}/run", post(run_summary))
        // M2 advanced surface: ledger / feedback / ask / mute /
        // replay / switch system (legacy path names where AUDIT-GO
        // §1.6 fixes them).
        .route("/api/v1/ledger", get(get_ledger))
        .route("/api/v1/ledger/summary", get(get_ledger_summary))
        .route("/api/v1/ledger/{id}", get(get_ledger_detail))
        .route("/api/v1/history", get(get_ledger))
        .route("/api/v1/history/export", get(export_ledger))
        .route("/api/v1/feedback", post(post_feedback))
        .route("/api/v1/feedback/noise", get(get_feedback_noise))
        .route("/api/v1/ask", post(post_ask))
        .route(
            "/api/v1/mute",
            get(get_mute).post(post_mute).delete(delete_mute),
        )
        .route("/api/v1/config/replay-preview", post(post_replay))
        .route("/api/v1/actions/ack", post(post_ack))
        .route(
            "/api/v1/actions/callback",
            post(action_callback).options(action_callback_preflight),
        )
        .route("/api/v1/actions/status", get(actions_status))
        .route("/api/v1/controls/scheduled", post(set_scheduled))
        .route("/api/v1/controls/channel", post(set_channel))
        .route("/api/v1/controls/switches", post(create_switch))
        .route("/api/v1/controls/mqtt", get(get_controls_mqtt))
        // M4 HomeKit: detail (setup code/URI) and pairing
        // operations sit behind the same auth gate as every
        // other /api/ route; capabilities only ever carries the
        // public status without setup material.
        .route("/api/v1/controls/homekit", get(get_controls_homekit))
        .route(
            "/api/v1/controls/homekit/forget-pairings",
            post(homekit_forget_pairings),
        )
        .route(
            "/api/v1/controls/homekit/reset-identity",
            post(homekit_reset_identity),
        )
        .route("/api/v1/controls/scenes", get(get_scenes).post(post_scene))
        .route(
            "/api/v1/controls/scenes/{slug}",
            post(post_scene_update).delete(delete_scene),
        )
        .route(
            "/api/v1/controls/scenes/{slug}/activate",
            post(activate_scene),
        )
        .route(
            "/api/v1/controls/scenes/{slug}/homekit-hidden",
            post(scene_homekit_hidden),
        )
        .route("/api/v1/controls/sensors", get(get_sensors))
        .route("/api/v1/controls/sensors/reset", post(sensor_reset))
        .route(
            "/api/v1/controls/sensors/{camera}/enabled",
            post(sensor_enabled),
        )
        .route(
            "/api/v1/controls/sensors/{camera}/homekit-hidden",
            post(sensor_homekit_hidden),
        )
        .route("/api/v1/controls/sensors/{camera}", delete(delete_sensor))
        .route(
            "/api/v1/controls/schedule/{slug}",
            get(get_schedule).post(post_schedule),
        )
        .route("/api/v1/controls/{slug}/set", post(set_switch))
        .route("/api/v1/controls/{slug}/rename", post(rename_switch))
        .route(
            "/api/v1/controls/{slug}/homekit-hidden",
            post(switch_homekit_hidden),
        )
        .route("/api/v1/controls/{slug}", delete(delete_switch))
        // M3-C system surface: backup/restore, sealed export,
        // diagnostics, Frigate profile, update banner. Paths
        // mirror Go; uploads are raw bodies with a 64MiB cap.
        .route(
            "/api/v1/backups",
            get(system::list_backups).post(system::create_backup),
        )
        .route("/api/v1/backups/download", get(system::download_backup))
        .route(
            "/api/v1/backups/import",
            post(system::import_backup).layer(axum::extract::DefaultBodyLimit::max(64 << 20)),
        )
        .route(
            "/api/v1/backups/rehearse",
            post(system::rehearse_upload).layer(axum::extract::DefaultBodyLimit::max(64 << 20)),
        )
        .route("/api/v1/backups/sealed/info", get(system::sealed_info))
        .route("/api/v1/backups/sealed/export", post(system::sealed_export))
        .route(
            "/api/v1/backups/sealed/import",
            post(system::sealed_import).layer(axum::extract::DefaultBodyLimit::max(64 << 20)),
        )
        .route(
            "/api/v1/backups/{name}/restore",
            post(system::restore_backup),
        )
        .route(
            "/api/v1/backups/{name}/rehearse",
            post(system::rehearse_backup),
        )
        .route("/api/v1/backups/{name}", delete(system::delete_backup))
        .route("/api/v1/diagnostics", get(system::diagnostics))
        .route(
            "/api/v1/diagnostics/download",
            get(system::diagnostics_download),
        )
        .route("/api/v1/frigate/profiles", get(system::frigate_profiles))
        .route("/api/v1/frigate/profile", post(system::frigate_profile_set))
        .route("/api/v1/version/check", get(system::version_check))
        // M3 integration surface. Canonical Go-shaped paths
        // (delivery_queue, backups/*, version/check) plus the
        // E-lane UI contract aliases (delivery/retry-queue,
        // backup/*, update-check, diagnostics/bundle) — both
        // mounted, same handlers/state, shapes adapted at the
        // alias boundary.
        .route(
            "/api/v1/channels",
            get(channels_meta).post(create_channel_profile),
        )
        .route("/api/v1/delivery_queue", get(delivery_queue))
        .route("/api/v1/delivery_queue/retry", post(delivery_queue_retry))
        .route("/api/v1/delivery_queue/cancel", post(delivery_queue_cancel))
        .route("/api/v1/delivery/retry-queue", get(retry_queue))
        .route(
            "/api/v1/delivery/retry-queue/{id}/retry",
            post(retry_queue_retry),
        )
        .route(
            "/api/v1/delivery/retry-queue/{id}",
            delete(retry_queue_cancel),
        )
        .route("/api/v1/monitor/test", post(monitor_test))
        .route(
            "/api/v1/backup",
            get(system::list_backups).post(system::create_backup),
        )
        .route(
            "/api/v1/backup/restore",
            post(system::restore_backup_alias)
                .layer(axum::extract::DefaultBodyLimit::max(64 << 20)),
        )
        .route(
            "/api/v1/backup/export-encrypted",
            post(system::sealed_export),
        )
        .route(
            "/api/v1/backup/{name}",
            get(system::download_backup_named).delete(system::delete_backup),
        )
        .route("/api/v1/update-check", get(system::version_check))
        .route(
            "/api/v1/diagnostics/bundle",
            get(system::diagnostics_download),
        )
        .fallback(get(assets::fallback))
        .layer(middleware::from_fn_with_state(state.clone(), auth_gate))
        .with_state(state)
}

fn open_path(path: &str) -> bool {
    matches!(
        path,
        "/" | "/api/capabilities"
            | "/api/v1/capabilities"
            | "/api/v1/healthz"
            | "/api/v1/readyz"
            | "/api/v1/auth/status"
            | "/api/v1/auth/login"
            // Signed action-button callback: the per-button HMAC
            // token is the credential (Go parity).
            | "/api/v1/actions/callback"
    )
}

fn token_from(headers: &HeaderMap) -> String {
    if let Some(cookie) = headers.get(header::COOKIE).and_then(|v| v.to_str().ok()) {
        for part in cookie.split(';') {
            if let Some((k, v)) = part.trim().split_once('=') {
                if k == "fn_session" && !v.is_empty() {
                    return v.to_string();
                }
            }
        }
    }
    if let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if let Some(token) = auth.strip_prefix("Bearer ") {
            return token.to_string();
        }
    }
    String::new()
}

async fn auth_gate(State(state): State<AppState>, req: Request, next: Next) -> Response {
    // CSRF: SameSite=Lax stops cross-site POST cookies in modern
    // browsers, but same-site subdomains / LAN http setups can still
    // ride the cookie. A state-changing request carrying an Origin
    // (or Sec-Fetch-Site: cross-site) that does not match our Host
    // is rejected; non-browser clients send no Origin and pass.
    // The signed action callback is cross-origin by design (ntfy /
    // Gotify web UIs POST it); its HMAC token is the credential.
    let is_action_callback = req.uri().path() == "/api/v1/actions/callback";
    if !is_action_callback
        && matches!(
            *req.method(),
            axum::http::Method::POST
                | axum::http::Method::PATCH
                | axum::http::Method::PUT
                | axum::http::Method::DELETE
        )
    {
        let headers = req.headers();
        let cross_site = headers
            .get("sec-fetch-site")
            .and_then(|v| v.to_str().ok())
            .map(|v| v == "cross-site")
            .unwrap_or(false);
        let origin_mismatch = match (
            headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()),
            headers.get(header::HOST).and_then(|v| v.to_str().ok()),
        ) {
            (Some(origin), Some(host)) => {
                let origin_host = origin
                    .split("://")
                    .nth(1)
                    .unwrap_or(origin)
                    .split('/')
                    .next()
                    .unwrap_or("");
                origin_host != host
            }
            _ => false,
        };
        if cross_site || origin_mismatch {
            return error_response(
                StatusCode::FORBIDDEN,
                "csrf_origin_mismatch",
                "cross-origin state-changing request rejected",
            );
        }
    }
    let path = req.uri().path().to_string();
    // Go gatedPath parity: the API plus /metrics and the generated
    // docs/schema surfaces. When a console password is set none of
    // these are reachable without a session (the schema names
    // every endpoint and field); the SPA shell itself stays open
    // so it can render the login screen.
    let gated = path.starts_with("/api/")
        || path == "/metrics"
        || path == "/docs"
        || path == "/openapi.json"
        || path == "/openapi.yaml"
        || path.starts_with("/schemas/");
    if gated && !open_path(&path) {
        let token = token_from(req.headers());
        let ok = lock(&state.auth).authenticated(&token);
        if !ok {
            return error_response(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "console password required",
            );
        }
    }
    let mut resp = next.run(req).await;
    let headers = resp.headers_mut();
    headers.insert("x-content-type-options", "nosniff".parse().unwrap());
    headers.insert("x-frame-options", "DENY".parse().unwrap());
    headers.insert("referrer-policy", "no-referrer".parse().unwrap());
    resp
}

fn error_response(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({"status": "error", "code": code, "message": message})),
    )
        .into_response()
}

async fn healthz() -> impl IntoResponse {
    Json(json!({"status": "ok", "version": fnp_core::VERSION}))
}

async fn version() -> impl IntoResponse {
    Json(json!({"version": fnp_core::VERSION, "line": "rust-rewrite"}))
}

async fn capabilities(State(state): State<AppState>, headers: HeaderMap) -> impl IntoResponse {
    let token = token_from(&headers);
    let (auth_enabled, authenticated) = {
        let mut auth = lock(&state.auth);
        (auth.enabled(), auth.authenticated(&token))
    };
    let typed = lock(&state.config).typed();
    let enabled_profiles: Vec<String> = if authenticated {
        typed
            .profiles
            .iter()
            .filter(|p| p.enabled)
            .map(|p| format!("{}#{}", p.provider, p.index))
            .collect()
    } else {
        vec![]
    };
    // Public HomeKit status only: the setup code/URI live behind
    // auth on GET /controls/homekit, never here. (Config lock is
    // already released: the engine re-reads typed config inside
    // homekit_public, and a held std Mutex would deadlock.)
    let mut homekit = state.services.homekit_public();
    if let Some(obj) = homekit.as_object_mut() {
        obj.insert("enabled".into(), json!(typed.controls_homekit_enabled));
        if !typed.controls_homekit_enabled {
            obj.insert("available".into(), json!(false));
            obj.insert("status".into(), json!("disabled"));
        }
    }
    Json(json!({
        "version": fnp_core::VERSION,
        "default_mode": state.default_mode,
        "modes": ["simple", "advanced"],
        "language": typed.general.language,
        "auth": {
            "enabled": auth_enabled,
            "authenticated": authenticated,
            "password_set": auth_enabled,
            "risk_warning": if auth_enabled { JsonValue::Null } else {
                json!("未设置控制台密码：同一局域网内任何人都能打开控制台，包括用测试发送向任意地址发请求。建议在设置中设置密码。")
            },
        },
        "channels": fnp_channels::catalogue(),
        "enabled_profiles": enabled_profiles,
        "homekit": homekit,
        "features": {
            "config_patch_simple": true,
            "config_patch_advanced": true,
            "migration_report": true,
            "switches_m1_boundary": true,
            "frontend": true,
            "mqtt_ingest": true,
            "channel_send": true,
            "ledger": true,
            "scheduled_summaries": true,
            "template_subset": true,
            "advanced_funnel": true,
            "ledger_query_export": true,
            "feedback_noise": true,
            "structured_ask": true,
            "mute": true,
            "replay_preview": true,
            "switch_system": true,
            "ha_discovery": true,
            "backup_restore": true,
            "sealed_export": true,
            "diagnostics_bundle": true,
            "frigate_profile": true,
            "update_check": true,
            "delivery_queue": true,
            "monitor_test": true,
            "channels_meta": true,
            "telegram_buttons": true,
            "homekit_protocol": true,
        },
        "known_limitations": [
            "matrix_e2ee_unsupported",
            "smtp_authtype_longtail_unsupported",
            "smtp_proxy_not_supported",
        ],
    }))
}

async fn get_config(State(state): State<AppState>) -> impl IntoResponse {
    let config = lock(&state.config);
    Json(json!({
        "version": config.version_token(),
        "config": config.masked_file(),
        "typed": config.typed(),
        "env_managed": config.env_overrides,
        "env_warnings": config.env_warnings,
        "yaml_warnings": config.yaml_warnings,
        "merge_keys_expanded": config.merge_keys_expanded,
        "unknown_keys": config.unknown_keys(),
        "validation": config.validate(),
    }))
}

async fn patch_simple(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(mut req): Json<fnp_config::PatchRequest>,
) -> Response {
    apply_patch(&state, &headers, &mut req, true)
}

async fn patch_advanced(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(mut req): Json<fnp_config::PatchRequest>,
) -> Response {
    apply_patch(&state, &headers, &mut req, false)
}

fn apply_patch(
    state: &AppState,
    headers: &HeaderMap,
    req: &mut fnp_config::PatchRequest,
    simple: bool,
) -> Response {
    if req.version.is_none() {
        req.version = headers
            .get(header::IF_MATCH)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim_matches('"').to_string());
    }
    if req.version.is_none() {
        return error_response(
            StatusCode::BAD_REQUEST,
            "version_required",
            "patch requires the config version token (body `version` or If-Match header)",
        );
    }
    let mut config = lock(&state.config);
    let result = if simple {
        config.apply_simple_patch(req)
    } else {
        config.apply_advanced_patch(req)
    };
    match result {
        Ok(outcome) => {
            let response = Json(json!({
                "status": "ok",
                "version": outcome.new_version,
                "changed_paths": outcome.changed_paths,
                "skipped_paths": outcome.skipped_paths,
                "write_mode": outcome.write_mode,
                "fallback_reason": outcome.fallback_reason,
                "warnings": outcome.warnings,
            }))
            .into_response();
            // Ledger记账 (MAPPING §4.2.9) + hot-apply, after the
            // config lock is released.
            drop(config);
            if !outcome.changed_paths.is_empty() {
                state.services.record_system(
                    if simple { "simple" } else { "advanced" },
                    &format!("config changed: {}", outcome.changed_paths.join(", ")),
                    outcome.changed_paths.clone(),
                );
                state.services.config_changed();
                system::auto_backup(state, "config");
            }
            response
        }
        Err(e) => {
            let status = StatusCode::from_u16(e.status).unwrap_or(StatusCode::BAD_REQUEST);
            (
                status,
                Json(json!({
                    "status": "error",
                    "code": e.code,
                    "message": e.message,
                    "paths": e.paths,
                    "current_version": e.current_version,
                })),
            )
                .into_response()
        }
    }
}

// ----------------------------------------------------------------
// M3 integration handlers: channels meta, delivery queue, monitor
// ----------------------------------------------------------------

/// `GET /api/v1/channels` — catalogue + configured profiles per
/// provider (E-lane contract; `supported` is the M3 12/12 truth).
async fn channels_meta(State(state): State<AppState>) -> Response {
    let typed = lock(&state.config).typed();
    let channels: Vec<JsonValue> = fnp_channels::catalogue()
        .iter()
        .map(|info| {
            json!({
                "provider": info.provider,
                "supported": info.supported,
                "m1_supported": info.m1_supported,
                "profiles": typed
                    .profiles
                    .iter()
                    .filter(|p| p.provider == info.provider)
                    .map(|p| json!({
                        "index": p.index,
                        "enabled": p.enabled,
                        "supported": p.supported,
                    }))
                    .collect::<Vec<_>>(),
            })
        })
        .collect();
    Json(json!({ "channels": channels })).into_response()
}

/// `POST /api/v1/channels {provider}` — append a disabled profile
/// through the advanced patch machinery (version token, ledger,
/// auto-backup all apply). The profile starts disabled: creating
/// must never start sending to an unconfigured target.
async fn create_channel_profile(
    State(state): State<AppState>,
    body: Option<Json<JsonValue>>,
) -> Response {
    let body = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    let provider = body
        .get("provider")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    if !fnp_core::is_provider(&provider) {
        return error_response(
            StatusCode::BAD_REQUEST,
            "unknown_provider",
            &format!("unknown channel provider {provider:?}"),
        );
    }
    let (version, index) = {
        let config = lock(&state.config);
        let index = config
            .typed()
            .profiles
            .iter()
            .filter(|p| p.provider == provider)
            .count();
        (config.version_token(), index)
    };
    let mut req = fnp_config::PatchRequest {
        version: Some(version),
        ..Default::default()
    };
    req.changes.insert(
        format!("alerts.{provider}[{index}]"),
        json!({ "enabled": false }),
    );
    let outcome = {
        let mut config = lock(&state.config);
        config.apply_advanced_patch(&req)
    };
    match outcome {
        Ok(outcome) => {
            if !outcome.changed_paths.is_empty() {
                state.services.record_system(
                    "api",
                    &format!("channel profile created: {provider}#{index}"),
                    outcome.changed_paths.clone(),
                );
                state.services.config_changed();
                system::auto_backup(&state, "config");
            }
            Json(json!({
                "status": "ok",
                "provider": provider,
                "index": index,
                "enabled": false,
                "supported": fnp_core::is_supported(&provider),
                "version": outcome.new_version,
            }))
            .into_response()
        }
        Err(e) => {
            let status = StatusCode::from_u16(e.status).unwrap_or(StatusCode::BAD_REQUEST);
            error_response(status, &e.code, &e.message)
        }
    }
}

fn service_result(result: Result<JsonValue, ServiceError>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

/// Adapt the engine queue snapshot (`{delivery_queue,
/// mqtt_backfill}`) to the E-lane retry-queue shape
/// (`{enabled,total,entries,backfill}`), keeping the full
/// backfill object alongside its one-line `state`.
fn retry_queue_shape(snapshot: JsonValue) -> JsonValue {
    let queue = snapshot
        .get("delivery_queue")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let backfill = snapshot
        .get("mqtt_backfill")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let backfill_state = if backfill.get("enabled").and_then(|v| v.as_bool()) != Some(true) {
        "disabled".to_string()
    } else if backfill.get("effective").and_then(|v| v.as_bool()) == Some(true) {
        "effective".to_string()
    } else {
        backfill
            .get("effective_reason")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("ineffective")
            .to_string()
    };
    let mut backfill_out = backfill.clone();
    if let Some(obj) = backfill_out.as_object_mut() {
        obj.insert("state".into(), json!(backfill_state));
    }
    json!({
        "enabled": queue.get("enabled").cloned().unwrap_or(json!(false)),
        "total": queue.get("total").cloned().unwrap_or(json!(0)),
        "pending": queue.get("pending").cloned().unwrap_or(json!(0)),
        "oldest_at": queue.get("oldest_at").cloned().unwrap_or(JsonValue::Null),
        "dropped_on_load": queue.get("dropped_on_load").cloned().unwrap_or(json!(0)),
        "last_error": queue.get("last_error").cloned().unwrap_or(JsonValue::Null),
        "entries": queue.get("entries").cloned().unwrap_or_else(|| json!([])),
        "backfill": backfill_out,
        "mqtt_backfill": backfill,
    })
}

async fn delivery_queue(State(state): State<AppState>) -> Response {
    service_result(state.services.delivery_queue().await)
}

async fn retry_queue(State(state): State<AppState>) -> Response {
    match state.services.delivery_queue().await {
        Ok(snapshot) => Json(retry_queue_shape(snapshot)).into_response(),
        Err(e) => service_error_response(e),
    }
}

fn queue_id_from_body(body: &Option<Json<JsonValue>>) -> String {
    body.as_ref()
        .and_then(|Json(v)| v.get("id"))
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string()
}

async fn delivery_queue_retry(
    State(state): State<AppState>,
    body: Option<Json<JsonValue>>,
) -> Response {
    let id = queue_id_from_body(&body);
    if id.is_empty() {
        return error_response(StatusCode::BAD_REQUEST, "bad_request", "retry needs {id}");
    }
    service_result(state.services.delivery_queue_retry(id).await)
}

async fn delivery_queue_cancel(
    State(state): State<AppState>,
    body: Option<Json<JsonValue>>,
) -> Response {
    let id = queue_id_from_body(&body);
    if id.is_empty() {
        return error_response(StatusCode::BAD_REQUEST, "bad_request", "cancel needs {id}");
    }
    service_result(state.services.delivery_queue_cancel(id).await)
}

async fn retry_queue_retry(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.services.delivery_queue_retry(id).await {
        Ok(snapshot) => Json(retry_queue_shape(snapshot)).into_response(),
        Err(e) => service_error_response(e),
    }
}

async fn retry_queue_cancel(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.services.delivery_queue_cancel(id).await {
        Ok(snapshot) => Json(retry_queue_shape(snapshot)).into_response(),
        Err(e) => service_error_response(e),
    }
}

/// `POST /api/v1/monitor/test` — pings the saved heartbeat URL;
/// any URL in the request body is ignored by design (SSRF guard).
async fn monitor_test(State(state): State<AppState>) -> Response {
    service_result(state.services.monitor_test().await)
}

async fn migration_report(State(state): State<AppState>) -> impl IntoResponse {
    let mut report = {
        let config = lock(&state.config);
        serde_json::to_value(config.migration_report()).unwrap_or(JsonValue::Null)
    };
    // Queue entries dropped at load (Go-format import / corrupt
    // rows) are a migration fact (SPEC §6.2/6.3): surface the count
    // here, not only in queue status/startup logs. Null = engine
    // snapshot unavailable (unknown, never a faked zero).
    let dropped = state.services.delivery_queue().await.ok().and_then(|snap| {
        snap.get("delivery_queue")
            .and_then(|q| q.get("dropped_on_load"))
            .cloned()
    });
    if let Some(obj) = report.as_object_mut() {
        let n = dropped.as_ref().and_then(|v| v.as_u64()).unwrap_or(0);
        obj.insert(
            "queue_dropped_on_load".into(),
            dropped.unwrap_or(JsonValue::Null),
        );
        if n > 0 {
            if let Some(notes) = obj.get_mut("notes").and_then(|v| v.as_array_mut()) {
                notes.push(json!(format!(
                    "{n} queued redeliveries were dropped at load (unreadable or expired Go-format entries); see queue_dropped_on_load"
                )));
            }
        }
    }
    Json(report)
}

async fn auth_status(State(state): State<AppState>, headers: HeaderMap) -> impl IntoResponse {
    let token = token_from(&headers);
    let mut auth = lock(&state.auth);
    let enabled = auth.enabled();
    Json(json!({
        "enabled": enabled,
        "authenticated": auth.authenticated(&token),
        "risk_warning": if enabled { JsonValue::Null } else {
            json!("未设置控制台密码：同一局域网内任何人都能打开控制台。")
        },
    }))
}

#[derive(Deserialize)]
struct LoginBody {
    password: String,
}

async fn auth_login(
    State(state): State<AppState>,
    connect: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(body): Json<LoginBody>,
) -> Response {
    let remote = remote_of(&connect);
    let mut auth = lock(&state.auth);
    match auth.login(&body.password, &remote) {
        Ok(token) => session_response(&token, &headers),
        Err(e) => {
            let status = match e {
                fnp_store::AuthError::TooManyAttempts => StatusCode::TOO_MANY_REQUESTS,
                fnp_store::AuthError::NotEnabled => StatusCode::BAD_REQUEST,
                _ => StatusCode::UNAUTHORIZED,
            };
            error_response(status, "login_failed", &e.to_string())
        }
    }
}

fn secure_cookie_suffix(headers: &HeaderMap) -> &'static str {
    // Secure only when the request actually arrived over https
    // (directly or via a TLS-terminating proxy): setting it on plain
    // LAN http would break login there.
    let https = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(',').next().unwrap_or("").trim() == "https")
        .unwrap_or(false);
    if https { "; Secure" } else { "" }
}

fn session_response(token: &str, headers: &HeaderMap) -> Response {
    let cookie = format!(
        "fn_session={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}{}",
        7 * 24 * 3600,
        secure_cookie_suffix(headers)
    );
    (
        StatusCode::OK,
        [(header::SET_COOKIE, cookie)],
        Json(json!({"status": "ok", "token": token})),
    )
        .into_response()
}

async fn auth_logout(State(state): State<AppState>, headers: HeaderMap) -> impl IntoResponse {
    let token = token_from(&headers);
    lock(&state.auth).logout(&token);
    (
        StatusCode::OK,
        [(
            header::SET_COOKIE,
            format!(
                "fn_session=; Path=/; HttpOnly; SameSite=Lax; Max-Age=-1{}",
                secure_cookie_suffix(&headers)
            ),
        )],
        Json(json!({"status": "ok"})),
    )
}

#[derive(Deserialize)]
struct PasswordBody {
    current: Option<String>,
    new: String,
}

fn auth_error_response(e: &fnp_store::AuthError) -> Response {
    let status = match e {
        fnp_store::AuthError::TooManyAttempts => StatusCode::TOO_MANY_REQUESTS,
        fnp_store::AuthError::ExternalChange => StatusCode::CONFLICT,
        fnp_store::AuthError::IncorrectPassword => StatusCode::UNAUTHORIZED,
        _ => StatusCode::BAD_REQUEST,
    };
    error_response(status, "auth_failed", &e.to_string())
}

async fn auth_password(
    State(state): State<AppState>,
    connect: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(body): Json<PasswordBody>,
) -> Response {
    // Setting the first password is allowed unauthenticated (that is the
    // point); changing it requires the current password, enforced in
    // the store. The auth gate already requires a session when enabled.
    // Clone-apply-save-swap: a failed save never diverges memory/disk.
    let remote = remote_of(&connect);
    let mut auth = lock(&state.auth);
    let mut work = auth.clone();
    match work.set_password_from(body.current.as_deref(), &body.new, &remote) {
        Ok(token) => {
            *auth = work;
            session_response(&token, &headers)
        }
        Err(e) => {
            // Keep attempt accounting from the failed try.
            *auth = work;
            auth_error_response(&e)
        }
    }
}

#[derive(Deserialize)]
struct DisableBody {
    current: String,
}

async fn auth_disable(
    State(state): State<AppState>,
    connect: Option<Extension<ConnectInfo<SocketAddr>>>,
    Json(body): Json<DisableBody>,
) -> Response {
    let remote = remote_of(&connect);
    let mut auth = lock(&state.auth);
    let mut work = auth.clone();
    match work.disable_from(&body.current, &remote) {
        Ok(()) => {
            *auth = work;
            Json(json!({"status": "ok", "enabled": false})).into_response()
        }
        Err(e) => {
            *auth = work;
            auth_error_response(&e)
        }
    }
}

async fn get_controls(State(state): State<AppState>) -> impl IntoResponse {
    let switches = lock(&state.switches);
    let gates = switches.gates();
    let scenes: Vec<JsonValue> = switches
        .root
        .get("scenes")
        .and_then(|s| s.as_object())
        .map(|m| {
            m.iter()
                .map(|(slug, row)| {
                    json!({
                        "slug": slug,
                        "name": row.get("name"),
                        "actions": row.get("actions"),
                        "frigate_profile": row.get("frigate_profile"),
                        "homekit_hidden": row.get("homekit_hidden"),
                        "aid": row.get("aid"),
                        "state": switches.scene_state(slug).unwrap_or(false),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Json(json!({
        "switches": switches.root,
        "instant": switches.instant_state(),
        "scheduled_enabled": fnp_core::scheduled_enabled(&gates),
        "global_enabled": switches.row_enabled("global").unwrap_or(true),
        "scenes": scenes,
        "sensors": switches.root.get("sensors").cloned().unwrap_or_else(|| json!({})),
        "motion_reset_seconds": switches.motion_reset_seconds(),
    }))
}

#[derive(Deserialize)]
struct EnabledBody {
    enabled: bool,
}

fn switch_error_response(e: &fnp_store::SwitchError) -> Response {
    let status = match e {
        fnp_store::SwitchError::UnknownSlug(_) => StatusCode::NOT_FOUND,
        fnp_store::SwitchError::ExternalChange => StatusCode::CONFLICT,
        fnp_store::SwitchError::InstantKindConflict { .. } => StatusCode::CONFLICT,
        fnp_store::SwitchError::InvalidCameraId(_) | fnp_store::SwitchError::TooManyCameras(_) => {
            StatusCode::BAD_REQUEST
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    error_response(status, "switch_failed", &e.to_string())
}

async fn set_instant(State(state): State<AppState>, Json(body): Json<EnabledBody>) -> Response {
    // Clone-apply-save-swap: memory only changes after the save lands.
    let mut switches = lock(&state.switches);
    let mut work = switches.clone();
    match work.set_instant_notify(body.enabled, &fnp_store::now_rfc3339()) {
        Ok(changed) => {
            if changed {
                if let Err(e) = work.save() {
                    return switch_error_response(&e);
                }
                *switches = work;
            }
            let response = Json(
                json!({"status": "ok", "changed": changed, "instant": switches.instant_state()}),
            )
            .into_response();
            drop(switches);
            if changed {
                system::auto_backup(&state, "switches");
                state.services.record_system(
                    "api",
                    &format!(
                        "instant notify {}",
                        if body.enabled { "enabled" } else { "disabled" }
                    ),
                    vec!["controls.instant_notify".to_string()],
                );
                state.services.switches_changed();
            }
            response
        }
        Err(e) => switch_error_response(&e),
    }
}

async fn set_switch(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Json(body): Json<EnabledBody>,
) -> Response {
    let mut switches = lock(&state.switches);
    let mut work = switches.clone();
    match work.set_enabled(&slug, body.enabled, &fnp_store::now_rfc3339()) {
        Ok(()) => match work.save() {
            Ok(()) => {
                *switches = work;
                let response = Json(json!({"status": "ok", "slug": slug, "enabled": body.enabled}))
                    .into_response();
                drop(switches);
                state.services.record_system(
                    "api",
                    &format!(
                        "switch {slug} {}",
                        if body.enabled { "enabled" } else { "disabled" }
                    ),
                    vec![format!("controls.switches.{slug}")],
                );
                state.services.switches_changed();
                response
            }
            Err(e) => switch_error_response(&e),
        },
        Err(e) => switch_error_response(&e),
    }
}

/// Reconcile uses the server-side Frigate camera list as the only
/// authority (R1 debt closed in R2). Any client-supplied ids in the
/// body are ignored, so a forged list cannot burn switch aids.
async fn reconcile_cameras(
    State(state): State<AppState>,
    body: Option<Json<JsonValue>>,
) -> Response {
    let _ = body;
    match state.services.reconcile_cameras().await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

fn service_error_response(e: ServiceError) -> Response {
    let status = StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    error_response(status, &e.code, &e.message)
}

async fn get_status(State(state): State<AppState>) -> Response {
    match state.services.status().await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

async fn connection_test(State(state): State<AppState>, body: Option<Json<JsonValue>>) -> Response {
    let body = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    match state.services.connection_test(body).await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

async fn channel_test(
    State(state): State<AppState>,
    Path(provider): Path<String>,
    body: Option<Json<JsonValue>>,
) -> Response {
    let body = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    match state.services.channel_test(provider, body).await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

#[derive(Deserialize)]
struct RecordsQuery {
    kind: Option<String>,
    decision: Option<String>,
    camera: Option<String>,
    q: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
}

async fn get_records(State(state): State<AppState>, Query(query): Query<RecordsQuery>) -> Response {
    let query = json!({
        "kind": query.kind,
        "decision": query.decision,
        "camera": query.camera,
        "q": query.q,
        "limit": query.limit.unwrap_or(50).min(500),
        "offset": query.offset.unwrap_or(0),
    });
    match state.services.records(query).await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

async fn get_record_detail(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.services.record_detail(id).await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

#[derive(Deserialize)]
struct RecentQuery {
    limit: Option<usize>,
}

async fn get_recent(State(state): State<AppState>, Query(query): Query<RecentQuery>) -> Response {
    match state
        .services
        .recent(query.limit.unwrap_or(20).min(100))
        .await
    {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

async fn get_thumbnail(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.services.thumbnail(id).await {
        Ok((content_type, bytes)) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, content_type),
                (header::CACHE_CONTROL, "no-store".to_string()),
            ],
            bytes,
        )
            .into_response(),
        Err(e) => service_error_response(e),
    }
}

async fn get_cameras(State(state): State<AppState>) -> Response {
    match state.services.cameras().await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

async fn get_summaries(State(state): State<AppState>) -> Response {
    match state.services.summaries().await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

async fn run_summary(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<JsonValue>>,
) -> Response {
    let body = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    match state.services.run_summary(id, body).await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

// ---- M2 advanced handlers -------------------------------------------

#[derive(Deserialize, Default)]
struct LedgerQueryParams {
    kind: Option<String>,
    decision: Option<String>,
    camera: Option<String>,
    label: Option<String>,
    reason_code: Option<String>,
    source: Option<String>,
    from_ts: Option<i64>,
    to_ts: Option<i64>,
    q: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
    format: Option<String>,
}

impl LedgerQueryParams {
    fn to_json(&self) -> JsonValue {
        json!({
            "kind": self.kind, "decision": self.decision,
            "camera": self.camera, "label": self.label,
            "reason_code": self.reason_code, "source": self.source,
            "from_ts": self.from_ts, "to_ts": self.to_ts, "q": self.q,
            "limit": self.limit.unwrap_or(50).min(500),
            "offset": self.offset.unwrap_or(0),
            "format": self.format.clone().unwrap_or_else(|| "jsonl".into()),
        })
    }
}

async fn get_ledger(
    State(state): State<AppState>,
    Query(query): Query<LedgerQueryParams>,
) -> Response {
    match state.services.ledger_query(query.to_json()).await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

async fn get_ledger_summary(
    State(state): State<AppState>,
    Query(query): Query<LedgerQueryParams>,
) -> Response {
    match state.services.ledger_summary(query.to_json()).await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

async fn get_ledger_detail(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.services.ledger_detail(id).await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

async fn export_ledger(
    State(state): State<AppState>,
    Query(query): Query<LedgerQueryParams>,
) -> Response {
    match state.services.ledger_export(query.to_json()).await {
        Ok(value) => {
            let content_type = value
                .get("content_type")
                .and_then(|v| v.as_str())
                .unwrap_or("application/x-ndjson")
                .to_string();
            let filename = value
                .get("filename")
                .and_then(|v| v.as_str())
                .unwrap_or("history.jsonl")
                .to_string();
            let body = value
                .get("body")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, content_type),
                    (
                        header::CONTENT_DISPOSITION,
                        format!("attachment; filename=\"{filename}\""),
                    ),
                ],
                body,
            )
                .into_response()
        }
        Err(e) => service_error_response(e),
    }
}

async fn post_feedback(State(state): State<AppState>, body: Option<Json<JsonValue>>) -> Response {
    let body = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    match state.services.feedback_mark(body).await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

async fn get_feedback_noise(
    State(state): State<AppState>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let body = json!({
        "window_days": query.get("window_days").and_then(|v| v.parse::<i64>().ok()),
        "min_samples": query.get("min_samples").and_then(|v| v.parse::<i64>().ok()),
    });
    match state.services.feedback_noise(body).await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

async fn post_ask(State(state): State<AppState>, body: Option<Json<JsonValue>>) -> Response {
    let body = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    match state.services.ask(body).await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

async fn get_mute(State(state): State<AppState>) -> Response {
    match state.services.mute_get().await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

async fn post_mute(State(state): State<AppState>, body: Option<Json<JsonValue>>) -> Response {
    let body = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    match state.services.mute_set(body).await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

async fn delete_mute(
    State(state): State<AppState>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let body = json!({
        "scope": query.get("scope").cloned().unwrap_or_else(|| "all".into()),
        "camera": query.get("camera").cloned().unwrap_or_default(),
    });
    match state.services.mute_clear(body).await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

async fn post_replay(State(state): State<AppState>, body: Option<Json<JsonValue>>) -> Response {
    let body = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    match state.services.replay_preview(body).await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

async fn post_ack(State(state): State<AppState>, body: Option<Json<JsonValue>>) -> Response {
    let body = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
    match state.services.ack(body).await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

// ---- signed action-button callback (Go api_actions.go parity) ----

/// 60 requests/minute/source-IP sliding window, as Go.
fn action_callback_rate_limited(remote: &str) -> bool {
    use std::collections::HashMap;
    use std::sync::OnceLock;
    static WINDOWS: OnceLock<Mutex<HashMap<String, Vec<i64>>>> = OnceLock::new();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let mut windows = lock(WINDOWS.get_or_init(|| Mutex::new(HashMap::new())));
    windows.retain(|_, hits| hits.iter().any(|ts| now - ts < 60));
    let hits = windows.entry(remote.to_string()).or_default();
    hits.retain(|ts| now - ts < 60);
    if hits.len() >= 60 {
        return true;
    }
    hits.push(now);
    false
}

fn callback_cors(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        header::HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        header::HeaderValue::from_static("POST, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        header::HeaderValue::from_static("X-FN-Action-Token, Content-Type"),
    );
    response
}

async fn action_callback_preflight() -> Response {
    callback_cors(StatusCode::NO_CONTENT.into_response())
}

async fn action_callback(
    State(state): State<AppState>,
    connect: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let remote = remote_of(&connect);
    if action_callback_rate_limited(&remote) {
        return callback_cors(
            (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({"ok": false, "error": "rate limited"})),
            )
                .into_response(),
        );
    }
    let mut token = headers
        .get("x-fn-action-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .trim()
        .to_string();
    if token.is_empty() && !body.is_empty() && body.len() <= 4096 {
        if let Ok(value) = serde_json::from_slice::<JsonValue>(&body) {
            token = value
                .get("token")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .trim()
                .to_string();
        }
    }
    if token.is_empty() {
        return callback_cors(
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({"ok": false, "error": "missing action token"})),
            )
                .into_response(),
        );
    }
    match state.services.action_callback(token).await {
        Ok(state_value) => {
            callback_cors(Json(json!({"ok": true, "state": state_value})).into_response())
        }
        Err(e) => {
            let status =
                StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            callback_cors(
                (
                    status,
                    Json(json!({"ok": false, "error": e.message, "code": e.code})),
                )
                    .into_response(),
            )
        }
    }
}

async fn actions_status(State(state): State<AppState>) -> Response {
    match state.services.actions_status().await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

async fn get_controls_mqtt(State(state): State<AppState>) -> Response {
    match state.services.controls_mqtt().await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

/// `GET /api/v1/controls/homekit` — authenticated bridge detail:
/// pairing state, setup code/URI, config number and the read-only
/// aid inventory. Never reachable without console auth when a
/// password is set (auth_gate covers every /api/ path).
async fn get_controls_homekit(State(state): State<AppState>) -> Response {
    match state.services.homekit_detail().await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}

fn homekit_confirmed(body: &Option<Json<JsonValue>>) -> bool {
    body.as_ref()
        .and_then(|Json(v)| v.get("confirm"))
        .and_then(|v| v.as_bool())
        == Some(true)
}

async fn homekit_forget_pairings(
    State(state): State<AppState>,
    body: Option<Json<JsonValue>>,
) -> Response {
    if !homekit_confirmed(&body) {
        return error_response(
            StatusCode::BAD_REQUEST,
            "confirmation_required",
            "forgetting all HomeKit pairings requires {\"confirm\": true}",
        );
    }
    match state.services.homekit_forget_pairings().await {
        Ok(value) => {
            state.services.record_system(
                "api",
                "homekit pairings forgotten (pair-setup reopened)",
                vec!["controls.homekit".to_string()],
            );
            Json(value).into_response()
        }
        Err(e) => service_error_response(e),
    }
}

async fn homekit_reset_identity(
    State(state): State<AppState>,
    body: Option<Json<JsonValue>>,
) -> Response {
    if !homekit_confirmed(&body) {
        return error_response(
            StatusCode::BAD_REQUEST,
            "confirmation_required",
            "resetting the HomeKit identity requires {\"confirm\": true}; every controller must pair again with the new setup code",
        );
    }
    match state.services.homekit_reset_identity().await {
        Ok(value) => {
            state.services.record_system(
                "api",
                "homekit identity reset (new setup code, all pairings deleted)",
                vec!["controls.homekit".to_string()],
            );
            Json(value).into_response()
        }
        Err(e) => service_error_response(e),
    }
}

/// Clone-apply-save-swap for switch mutations; records + republishes.
fn mutate_switches<F>(
    state: &AppState,
    detail: &str,
    changed_path: &str,
    apply: F,
) -> Result<JsonValue, Response>
where
    F: FnOnce(&mut fnp_store::SwitchesDoc) -> Result<JsonValue, fnp_store::SwitchError>,
{
    let mut switches = lock(&state.switches);
    let mut work = switches.clone();
    match apply(&mut work) {
        Ok(value) => match work.save() {
            Ok(()) => {
                *switches = work;
                drop(switches);
                state
                    .services
                    .record_system("api", detail, vec![changed_path.to_string()]);
                state.services.switches_changed();
                system::auto_backup(state, "switches");
                Ok(value)
            }
            Err(e) => Err(switch_error_response(&e)),
        },
        Err(e) => Err(switch_error_response(&e)),
    }
}

async fn set_scheduled(State(state): State<AppState>, Json(body): Json<EnabledBody>) -> Response {
    match mutate_switches(
        &state,
        &format!(
            "scheduled notify {}",
            if body.enabled { "enabled" } else { "disabled" }
        ),
        "controls.scheduled_notify",
        |doc| {
            let changed = doc.set_scheduled_notify(body.enabled, &fnp_store::now_rfc3339())?;
            Ok(json!({"status": "ok", "changed": changed,
                "scheduled_enabled": fnp_core::scheduled_enabled(&doc.gates())}))
        },
    ) {
        Ok(value) => Json(value).into_response(),
        Err(resp) => resp,
    }
}

#[derive(Deserialize)]
struct ChannelSwitchBody {
    provider: String,
    index: Option<usize>,
    enabled: bool,
}

async fn set_channel(
    State(state): State<AppState>,
    Json(body): Json<ChannelSwitchBody>,
) -> Response {
    let index = body.index.unwrap_or(0);
    match mutate_switches(
        &state,
        &format!("channel {}#{} {}", body.provider, index, body.enabled),
        &format!("controls.channel.{}#{}", body.provider, index),
        |doc| {
            let (slug, changed) = doc.set_channel_switch(
                &body.provider,
                index,
                body.enabled,
                &fnp_store::now_rfc3339(),
            )?;
            Ok(json!({"status": "ok", "slug": slug, "changed": changed, "enabled": body.enabled}))
        },
    ) {
        Ok(value) => Json(value).into_response(),
        Err(resp) => resp,
    }
}

#[derive(Deserialize)]
struct CreateSwitchBody {
    slug: String,
    name: Option<String>,
    target_kind: String,
    target_id: Option<String>,
    enabled: Option<bool>,
    homekit_hidden: Option<bool>,
}

async fn create_switch(
    State(state): State<AppState>,
    Json(body): Json<CreateSwitchBody>,
) -> Response {
    match mutate_switches(
        &state,
        &format!("switch {} created", body.slug),
        &format!("controls.switches.{}", body.slug),
        |doc| {
            let row = doc.create_custom(
                &body.slug,
                body.name.as_deref().unwrap_or(""),
                &body.target_kind,
                body.target_id.as_deref().unwrap_or(""),
                body.enabled.unwrap_or(true),
                body.homekit_hidden.unwrap_or(false),
                &fnp_store::now_rfc3339(),
            )?;
            Ok(json!({"status": "ok", "slug": body.slug, "switch": row}))
        },
    ) {
        Ok(value) => Json(value).into_response(),
        Err(resp) => resp,
    }
}

async fn delete_switch(State(state): State<AppState>, Path(slug): Path<String>) -> Response {
    match mutate_switches(
        &state,
        &format!("switch {slug} deleted"),
        &format!("controls.switches.{slug}"),
        |doc| {
            let row = doc.delete_custom(&slug)?;
            Ok(json!({"status": "ok", "slug": slug, "deleted": row}))
        },
    ) {
        Ok(value) => {
            state.services.switch_deleted("switch", &slug);
            Json(value).into_response()
        }
        Err(resp) => resp,
    }
}

#[derive(Deserialize)]
struct RenameBody {
    name: String,
}

async fn rename_switch(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Json(body): Json<RenameBody>,
) -> Response {
    match mutate_switches(
        &state,
        &format!("switch {slug} renamed"),
        &format!("controls.switches.{slug}"),
        |doc| {
            let row =
                doc.update_custom(&slug, Some(&body.name), None, &fnp_store::now_rfc3339())?;
            Ok(json!({"status": "ok", "slug": slug, "switch": row}))
        },
    ) {
        Ok(value) => Json(value).into_response(),
        Err(resp) => resp,
    }
}

#[derive(Deserialize)]
struct HiddenBody {
    hidden: bool,
}

async fn switch_homekit_hidden(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Json(body): Json<HiddenBody>,
) -> Response {
    match mutate_switches(
        &state,
        &format!("switch {slug} homekit_hidden={}", body.hidden),
        &format!("controls.switches.{slug}"),
        |doc| {
            let row =
                doc.update_custom(&slug, None, Some(body.hidden), &fnp_store::now_rfc3339())?;
            Ok(json!({"status": "ok", "slug": slug, "switch": row}))
        },
    ) {
        Ok(value) => Json(value).into_response(),
        Err(resp) => resp,
    }
}

async fn get_scenes(State(state): State<AppState>) -> impl IntoResponse {
    let switches = lock(&state.switches);
    let scenes: Vec<JsonValue> = switches
        .root
        .get("scenes")
        .and_then(|s| s.as_object())
        .map(|m| {
            m.iter()
                .map(|(slug, row)| {
                    json!({"slug": slug, "scene": row,
                        "state": switches.scene_state(slug).unwrap_or(false)})
                })
                .collect()
        })
        .unwrap_or_default();
    Json(json!({"scenes": scenes}))
}

#[allow(clippy::type_complexity)]
fn parse_scene_body(
    body: &JsonValue,
    slug_override: Option<&str>,
) -> Result<
    (
        String,
        String,
        Vec<(String, bool)>,
        Option<String>,
        Option<bool>,
    ),
    Response,
> {
    let slug = slug_override
        .map(str::to_string)
        .or_else(|| {
            body.get("slug")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .unwrap_or_default();
    if slug.is_empty() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "scene slug is required",
        ));
    }
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let actions: Vec<(String, bool)> = body
        .get("actions")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|a| {
                    Some((
                        a.get("slug")?.as_str()?.to_string(),
                        a.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let profile = body
        .get("frigate_profile")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let hidden = body.get("homekit_hidden").and_then(|v| v.as_bool());
    Ok((slug, name, actions, profile, hidden))
}

async fn post_scene(State(state): State<AppState>, Json(body): Json<JsonValue>) -> Response {
    scene_upsert(&state, &body, None)
}

async fn post_scene_update(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Json(body): Json<JsonValue>,
) -> Response {
    scene_upsert(&state, &body, Some(&slug))
}

fn scene_upsert(state: &AppState, body: &JsonValue, slug_override: Option<&str>) -> Response {
    let (slug, name, actions, profile, hidden) = match parse_scene_body(body, slug_override) {
        Ok(parsed) => parsed,
        Err(resp) => return resp,
    };
    match mutate_switches(
        state,
        &format!("scene {slug} saved"),
        &format!("controls.scenes.{slug}"),
        |doc| {
            let row = doc.upsert_scene(
                &slug,
                &name,
                &actions,
                profile.as_deref(),
                hidden,
                &fnp_store::now_rfc3339(),
            )?;
            Ok(json!({"status": "ok", "slug": slug, "scene": row,
                "state": doc.scene_state(&slug).unwrap_or(false)}))
        },
    ) {
        Ok(value) => Json(value).into_response(),
        Err(resp) => resp,
    }
}

async fn delete_scene(State(state): State<AppState>, Path(slug): Path<String>) -> Response {
    match mutate_switches(
        &state,
        &format!("scene {slug} deleted"),
        &format!("controls.scenes.{slug}"),
        |doc| {
            let row = doc.delete_scene(&slug)?;
            Ok(json!({"status": "ok", "slug": slug, "deleted": row}))
        },
    ) {
        Ok(value) => {
            state.services.switch_deleted("scene", &slug);
            Json(value).into_response()
        }
        Err(resp) => resp,
    }
}

async fn activate_scene(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    body: Option<Json<JsonValue>>,
) -> Response {
    let on = body
        .as_ref()
        .and_then(|Json(v)| v.get("enabled").and_then(|x| x.as_bool()))
        .unwrap_or(true);
    let mut profile_out: Option<String> = None;
    let result = mutate_switches(
        &state,
        &format!(
            "scene {slug} {}",
            if on { "activated" } else { "off (no-op)" }
        ),
        &format!("controls.scenes.{slug}"),
        |doc| {
            let (changed, profile) = doc.activate_scene(&slug, on, &fnp_store::now_rfc3339())?;
            profile_out = profile.clone();
            Ok(json!({"status": "ok", "slug": slug, "changed": changed,
                "frigate_profile": profile,
                "state": doc.scene_state(&slug).unwrap_or(false)}))
        },
    );
    match result {
        Ok(value) => {
            if on {
                state.services.scene_activated(&slug, profile_out);
            }
            Json(value).into_response()
        }
        Err(resp) => resp,
    }
}

async fn scene_homekit_hidden(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Json(body): Json<HiddenBody>,
) -> Response {
    match mutate_switches(
        &state,
        &format!("scene {slug} homekit_hidden={}", body.hidden),
        &format!("controls.scenes.{slug}"),
        |doc| {
            let scene = doc
                .scene_row(&slug)
                .ok_or_else(|| fnp_store::SwitchError::UnknownSlug(slug.clone()))?;
            let actions: Vec<(String, bool)> = scene
                .get("actions")
                .and_then(|a| a.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|a| {
                            Some((
                                a.get("slug")?.as_str()?.to_string(),
                                a.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let name = scene
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let profile = scene
                .get("frigate_profile")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let row = doc.upsert_scene(
                &slug,
                &name,
                &actions,
                profile.as_deref(),
                Some(body.hidden),
                &fnp_store::now_rfc3339(),
            )?;
            Ok(json!({"status": "ok", "slug": slug, "scene": row}))
        },
    ) {
        Ok(value) => Json(value).into_response(),
        Err(resp) => resp,
    }
}

async fn get_sensors(State(state): State<AppState>) -> impl IntoResponse {
    let switches = lock(&state.switches);
    Json(json!({
        "sensors": switches.root.get("sensors").cloned().unwrap_or_else(|| json!({})),
        "motion_reset_seconds": switches.motion_reset_seconds(),
    }))
}

async fn sensor_enabled(
    State(state): State<AppState>,
    Path(camera): Path<String>,
    Json(body): Json<EnabledBody>,
) -> Response {
    match mutate_switches(
        &state,
        &format!("sensor {camera} enabled={}", body.enabled),
        &format!("controls.sensors.{camera}"),
        |doc| {
            let row = doc.upsert_sensor(&camera, body.enabled, None, &fnp_store::now_rfc3339())?;
            Ok(json!({"status": "ok", "camera": camera, "sensor": row}))
        },
    ) {
        Ok(value) => Json(value).into_response(),
        Err(resp) => resp,
    }
}

async fn sensor_homekit_hidden(
    State(state): State<AppState>,
    Path(camera): Path<String>,
    Json(body): Json<HiddenBody>,
) -> Response {
    match mutate_switches(
        &state,
        &format!("sensor {camera} homekit_hidden={}", body.hidden),
        &format!("controls.sensors.{camera}"),
        |doc| {
            let enabled = doc
                .root
                .get("sensors")
                .and_then(|s| s.get(&camera))
                .and_then(|r| r.get("enabled"))
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let row = doc.upsert_sensor(
                &camera,
                enabled,
                Some(body.hidden),
                &fnp_store::now_rfc3339(),
            )?;
            Ok(json!({"status": "ok", "camera": camera, "sensor": row}))
        },
    ) {
        Ok(value) => Json(value).into_response(),
        Err(resp) => resp,
    }
}

async fn delete_sensor(State(state): State<AppState>, Path(camera): Path<String>) -> Response {
    match mutate_switches(
        &state,
        &format!("sensor {camera} deleted"),
        &format!("controls.sensors.{camera}"),
        |doc| {
            let row = doc.delete_sensor(&camera)?;
            Ok(json!({"status": "ok", "camera": camera, "deleted": row}))
        },
    ) {
        Ok(value) => {
            state.services.switch_deleted("sensor", &camera);
            Json(value).into_response()
        }
        Err(resp) => resp,
    }
}

async fn sensor_reset(State(state): State<AppState>, body: Option<Json<JsonValue>>) -> Response {
    let seconds = body
        .as_ref()
        .and_then(|Json(v)| v.get("motion_reset_seconds").and_then(|x| x.as_i64()));
    match seconds {
        Some(seconds) => match mutate_switches(
            &state,
            &format!("motion_reset_seconds={seconds}"),
            "controls.motion_reset_seconds",
            |doc| {
                doc.set_motion_reset_seconds(seconds)?;
                Ok(json!({"status": "ok", "motion_reset_seconds": seconds}))
            },
        ) {
            Ok(value) => Json(value).into_response(),
            Err(resp) => resp,
        },
        None => {
            let switches = lock(&state.switches);
            Json(json!({"motion_reset_seconds": switches.motion_reset_seconds()})).into_response()
        }
    }
}

async fn get_schedule(State(state): State<AppState>, Path(slug): Path<String>) -> Response {
    let switches = lock(&state.switches);
    if switches.switch_row(&slug).is_none() {
        return error_response(StatusCode::NOT_FOUND, "not_found", "switch not found");
    }
    Json(json!({"slug": slug, "schedule": switches.switch_schedule(&slug)})).into_response()
}

async fn post_schedule(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Json(body): Json<JsonValue>,
) -> Response {
    let entries: Vec<fnp_store::ScheduleEntry> = body
        .get("schedule")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|e| fnp_store::ScheduleEntry {
                    days: e
                        .get("days")
                        .and_then(|v| v.as_array())
                        .map(|a| a.iter().filter_map(|d| d.as_i64()).collect())
                        .unwrap_or_default(),
                    time: e
                        .get("time")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    enabled: e.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true),
                    active: e.get("active").and_then(|v| v.as_bool()).unwrap_or(true),
                })
                .collect()
        })
        .unwrap_or_default();
    match mutate_switches(
        &state,
        &format!("switch {slug} schedule saved"),
        &format!("controls.schedule.{slug}"),
        |doc| {
            doc.set_switch_schedule(&slug, &entries, &fnp_store::now_rfc3339())?;
            Ok(json!({"status": "ok", "slug": slug, "schedule": doc.switch_schedule(&slug)}))
        },
    ) {
        Ok(value) => Json(value).into_response(),
        Err(resp) => resp,
    }
}
