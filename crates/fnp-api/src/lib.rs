//! HTTP API (axum). R1 surface plus R2: connection test/probe,
//! channel test send, status, simple records, recent changes with
//! real thumbnail proxy, server-side camera reconcile and scheduled
//! summary run. The full 77+15 legacy route surface is restored
//! across M2/M3 (SPEC §3.1); nothing here fakes a result.

pub mod services;
pub use services::{NoopServices, ServiceError, Services};

use axum::{
    Extension, Json, Router,
    extract::{ConnectInfo, Path, Query, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, patch, post},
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
    pub homekit: Arc<fnp_homekit::NullHomeKit>,
    pub services: Arc<dyn Services>,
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
            services: Arc::new(NoopServices),
        }
    }

    pub fn with_services(mut self, services: Arc<dyn Services>) -> Self {
        self.services = services;
        self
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
    // CSRF: SameSite=Lax stops cross-site POST cookies in modern
    // browsers, but same-site subdomains / LAN http setups can still
    // ride the cookie. A state-changing request carrying an Origin
    // (or Sec-Fetch-Site: cross-site) that does not match our Host
    // is rejected; non-browser clients send no Origin and pass.
    if matches!(
        *req.method(),
        axum::http::Method::POST
            | axum::http::Method::PATCH
            | axum::http::Method::PUT
            | axum::http::Method::DELETE
    ) {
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
    if path.starts_with("/api/") && !open_path(&path) {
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

async fn root() -> impl IntoResponse {
    (
        StatusCode::OK,
        [("content-type", "text/plain; charset=utf-8")],
        format!(
            "frigate-notify-plus {} (Rust rewrite, M1 R2: API only, frontend lands in R3)\n",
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
        let mut auth = lock(&state.auth);
        (auth.enabled(), auth.authenticated(&token))
    };
    let config = lock(&state.config);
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
                json!("未设置控制台密码：同一局域网内任何人都能打开控制台，包括用测试发送向任意地址发请求。建议在设置中设置密码。")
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
            "mqtt_ingest": true,
            "channel_send": true,
            "ledger": true,
            "scheduled_summaries": true,
            "template_subset": true,
            "homekit_protocol": false,
        },
        "known_limitations": [
            "frontend_not_delivered_r3",
            "homekit_protocol_not_delivered",
            "advanced_funnel_m2_quiet_mute_cooldown_routing",
            "five_channels_unsupported_m1",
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

async fn migration_report(State(state): State<AppState>) -> impl IntoResponse {
    let config = lock(&state.config);
    Json(serde_json::to_value(config.migration_report()).unwrap_or(JsonValue::Null))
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
    Json(json!({
        "switches": switches.root,
        "instant": switches.instant_state(),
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

async fn run_summary(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.services.run_summary(id).await {
        Ok(value) => Json(value).into_response(),
        Err(e) => service_error_response(e),
    }
}
