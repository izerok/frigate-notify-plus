//! HTTP API (axum). R1 surface: capabilities/default_mode, config
//! read + field-level patch, auth, migration report, health/version,
//! and the M1 switch write boundary. The full 77+15 legacy route
//! surface is restored across M2/M3 (SPEC §3.1); R1 does not fake it.

use axum::{
    Json, Router,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, patch, post},
};
use serde::Deserialize;
use serde_json::{Value as JsonValue, json};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Mutex<fnp_config::ConfigDoc>>,
    pub switches: Arc<Mutex<fnp_store::SwitchesDoc>>,
    pub auth: Arc<Mutex<fnp_store::AuthStore>>,
    /// `simple` for a fresh data dir, `advanced` when legacy data was
    /// detected (SPEC §1.2). The frontend persists its own choice.
    pub default_mode: &'static str,
    pub homekit: Arc<fnp_homekit::NullHomeKit>,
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
            homekit: Arc::new(fnp_homekit::NullHomeKit),
        }
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(root))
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
    let path = req.uri().path().to_string();
    if path.starts_with("/api/") && !open_path(&path) {
        let token = token_from(req.headers());
        let ok = state.auth.lock().unwrap().authenticated(&token);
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

async fn root() -> impl IntoResponse {
    (
        StatusCode::OK,
        [("content-type", "text/plain; charset=utf-8")],
        format!(
            "frigate-notify-plus {} (Rust rewrite, M1 R1: API only, frontend lands in R3)\n",
            fnp_core::VERSION
        ),
    )
}

async fn healthz() -> impl IntoResponse {
    Json(json!({"status": "ok", "version": fnp_core::VERSION}))
}

async fn version() -> impl IntoResponse {
    Json(json!({"version": fnp_core::VERSION, "line": "rust-rewrite"}))
}

async fn capabilities(State(state): State<AppState>, headers: HeaderMap) -> impl IntoResponse {
    use fnp_homekit::HomeKitBridge;
    let token = token_from(&headers);
    let (auth_enabled, authenticated) = {
        let mut auth = state.auth.lock().unwrap();
        (auth.enabled(), auth.authenticated(&token))
    };
    let config = state.config.lock().unwrap();
    let typed = config.typed();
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
                json!("未设置控制台密码：同一局域网内任何人都能打开控制台。建议在设置中设置密码。")
            },
        },
        "channels": fnp_channels::catalogue(),
        "enabled_profiles": enabled_profiles,
        "homekit": state.homekit.status(),
        "features": {
            "config_patch_simple": true,
            "config_patch_advanced": true,
            "migration_report": true,
            "switches_m1_boundary": true,
            "frontend": false,
            "mqtt_ingest": false,
            "channel_send": false,
            "homekit_protocol": false,
        },
    }))
}

async fn get_config(State(state): State<AppState>) -> impl IntoResponse {
    let config = state.config.lock().unwrap();
    Json(json!({
        "version": config.version_token(),
        "config": config.masked_file(),
        "typed": config.typed(),
        "env_managed": config.env_overrides,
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
    let mut config = state.config.lock().unwrap();
    let result = if simple {
        config.apply_simple_patch(req)
    } else {
        config.apply_advanced_patch(req)
    };
    match result {
        Ok(outcome) => Json(json!({
            "status": "ok",
            "version": outcome.new_version,
            "changed_paths": outcome.changed_paths,
            "skipped_paths": outcome.skipped_paths,
            "write_mode": outcome.write_mode,
            "fallback_reason": outcome.fallback_reason,
            "warnings": outcome.warnings,
        }))
        .into_response(),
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

async fn migration_report(State(state): State<AppState>) -> impl IntoResponse {
    let config = state.config.lock().unwrap();
    Json(serde_json::to_value(config.migration_report()).unwrap_or(JsonValue::Null))
}

async fn auth_status(State(state): State<AppState>, headers: HeaderMap) -> impl IntoResponse {
    let token = token_from(&headers);
    let mut auth = state.auth.lock().unwrap();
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

async fn auth_login(State(state): State<AppState>, Json(body): Json<LoginBody>) -> Response {
    let mut auth = state.auth.lock().unwrap();
    match auth.login(&body.password, "api") {
        Ok(token) => session_response(&token),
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

fn session_response(token: &str) -> Response {
    let cookie = format!(
        "fn_session={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}",
        7 * 24 * 3600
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
    state.auth.lock().unwrap().logout(&token);
    (
        StatusCode::OK,
        [(
            header::SET_COOKIE,
            "fn_session=; Path=/; HttpOnly; SameSite=Lax; Max-Age=-1".to_string(),
        )],
        Json(json!({"status": "ok"})),
    )
}

#[derive(Deserialize)]
struct PasswordBody {
    current: Option<String>,
    new: String,
}

async fn auth_password(State(state): State<AppState>, Json(body): Json<PasswordBody>) -> Response {
    // Setting the first password is allowed unauthenticated (that is the
    // point); changing it requires the current password, enforced in
    // the store. The auth gate already requires a session when enabled.
    let mut auth = state.auth.lock().unwrap();
    match auth.set_password(body.current.as_deref(), &body.new) {
        Ok(token) => session_response(&token),
        Err(e) => error_response(StatusCode::BAD_REQUEST, "password_failed", &e.to_string()),
    }
}

#[derive(Deserialize)]
struct DisableBody {
    current: String,
}

async fn auth_disable(State(state): State<AppState>, Json(body): Json<DisableBody>) -> Response {
    let mut auth = state.auth.lock().unwrap();
    match auth.disable(&body.current) {
        Ok(()) => Json(json!({"status": "ok", "enabled": false})).into_response(),
        Err(e) => error_response(StatusCode::BAD_REQUEST, "disable_failed", &e.to_string()),
    }
}

async fn get_controls(State(state): State<AppState>) -> impl IntoResponse {
    let switches = state.switches.lock().unwrap();
    Json(json!({
        "switches": switches.root,
        "instant": switches.instant_state(),
    }))
}

#[derive(Deserialize)]
struct EnabledBody {
    enabled: bool,
}

async fn set_instant(State(state): State<AppState>, Json(body): Json<EnabledBody>) -> Response {
    let mut switches = state.switches.lock().unwrap();
    match switches.set_instant_notify(body.enabled, &fnp_store::now_rfc3339()) {
        Ok(changed) => {
            if changed {
                if let Err(e) = switches.save() {
                    return error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "save_failed",
                        &e.to_string(),
                    );
                }
            }
            Json(json!({"status": "ok", "changed": changed, "instant": switches.instant_state()}))
                .into_response()
        }
        Err(e) => error_response(StatusCode::CONFLICT, "instant_conflict", &e.to_string()),
    }
}

async fn set_switch(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Json(body): Json<EnabledBody>,
) -> Response {
    let mut switches = state.switches.lock().unwrap();
    match switches.set_enabled(&slug, body.enabled, &fnp_store::now_rfc3339()) {
        Ok(()) => {
            if let Err(e) = switches.save() {
                return error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "save_failed",
                    &e.to_string(),
                );
            }
            Json(json!({"status": "ok", "slug": slug, "enabled": body.enabled})).into_response()
        }
        Err(e) => error_response(StatusCode::NOT_FOUND, "unknown_switch", &e.to_string()),
    }
}

#[derive(Deserialize)]
struct ReconcileBody {
    camera_ids: Vec<String>,
}

async fn reconcile_cameras(
    State(state): State<AppState>,
    Json(body): Json<ReconcileBody>,
) -> Response {
    let mut switches = state.switches.lock().unwrap();
    match switches.reconcile_cameras(&body.camera_ids, &fnp_store::now_rfc3339()) {
        Ok(created) => {
            if !created.is_empty() {
                if let Err(e) = switches.save() {
                    return error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "save_failed",
                        &e.to_string(),
                    );
                }
            }
            Json(json!({"status": "ok", "created": created})).into_response()
        }
        Err(e) => error_response(StatusCode::BAD_REQUEST, "reconcile_failed", &e.to_string()),
    }
}
