use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use serde_json::{Value as Json, json};
use std::path::PathBuf;
use tower::ServiceExt;

fn fixture(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(rel);
    std::fs::read_to_string(&path).unwrap()
}

fn app_with(config_text: &str, switches_text: &str, default_mode: &'static str) -> axum::Router {
    let config = fnp_config::ConfigDoc::load_str(config_text, &[]).unwrap();
    let switches = fnp_store::SwitchesDoc::load_str(switches_text).unwrap();
    let auth = fnp_store::AuthStore::fresh();
    fnp_api::router(fnp_api::AppState::new(config, switches, auth, default_mode))
}

async fn call(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Option<Json>,
    headers: Vec<(&str, &str)>,
) -> (StatusCode, Json) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(k, v);
    }
    let req = match body {
        Some(b) => builder
            .header("content-type", "application/json")
            .body(Body::from(b.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    let value = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
    (status, value)
}

#[tokio::test]
async fn capabilities_default_mode_and_risk_warning() {
    let app = app_with(
        "frigate:\n  server: http://f:5000\n",
        &fixture("switches/sample-data.json"),
        "simple",
    );
    let (status, body) = call(app.clone(), "GET", "/api/capabilities", None, vec![]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["default_mode"], json!("simple"));
    assert_eq!(body["version"], json!("v1.0.0-rc.1"));
    assert_eq!(body["auth"]["password_set"], json!(false));
    assert!(
        body["auth"]["risk_warning"]
            .as_str()
            .unwrap()
            .contains("未设置控制台密码")
    );
    assert_eq!(body["channels"].as_array().unwrap().len(), 12);
    assert_eq!(body["homekit"]["available"], json!(false));

    let app = app_with(
        &fixture("config/full-298.yml"),
        &fixture("switches/sample-data.json"),
        "advanced",
    );
    let (_, body) = call(app, "GET", "/api/capabilities", None, vec![]).await;
    assert_eq!(body["default_mode"], json!("advanced"));
}

#[tokio::test]
async fn config_get_patch_409_400_flow() {
    let app = app_with(
        &fixture("config/full-298.yml"),
        &fixture("switches/instant-multi.json"),
        "advanced",
    );
    let (status, body) = call(app.clone(), "GET", "/api/v1/config", None, vec![]).await;
    assert_eq!(status, StatusCode::OK);
    let version = body["version"].as_str().unwrap().to_string();
    assert!(!body.to_string().contains("sample-token"), "secret leaked");
    assert!(body["unknown_keys"].as_array().unwrap().len() >= 3);

    // Missing version -> 400.
    let (status, _) = call(
        app.clone(),
        "PATCH",
        "/api/v1/config/simple",
        Some(json!({"changes": {"alerts.general.language": "en"}})),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Stale version -> 409 with current token.
    let (status, body) = call(
        app.clone(),
        "PATCH",
        "/api/v1/config/simple",
        Some(json!({"version": "stale", "changes": {"alerts.general.language": "en"}})),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["current_version"], json!(version));

    // Out of whitelist -> 400 whole request.
    let (status, body) = call(
        app.clone(),
        "PATCH",
        "/api/v1/config/simple",
        Some(json!({"version": version, "changes": {"alerts.routing.no_match": "none"}})),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], json!("out_of_whitelist"));

    // Happy path via If-Match.
    let (status, body) = call(
        app.clone(),
        "PATCH",
        "/api/v1/config/simple",
        Some(json!({"changes": {"alerts.general.language": "en"}})),
        vec![("if-match", &version)],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["changed_paths"], json!(["alerts.general.language"]));
    assert_ne!(body["version"].as_str().unwrap(), version);
}

#[tokio::test]
async fn config_get_never_leaks_monitor_url() {
    // The heartbeat URL is a credential (ping key in the path):
    // neither the typed view nor the masked file DOM of
    // GET /api/v1/config may carry it in plaintext.
    let app = app_with(
        "frigate:\n  server: http://f:5000\nmonitor:\n  enabled: true\n  url: https://hc.example.invalid/SECRET-PING-KEY\n",
        &fixture("switches/sample-data.json"),
        "advanced",
    );
    let (status, body) = call(app, "GET", "/api/v1/config", None, vec![]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !body.to_string().contains("SECRET-PING-KEY"),
        "monitor url leaked in full config response: {body}"
    );
    assert_eq!(body["config"]["monitor"]["url"], json!({"set": true}));
}

#[tokio::test]
async fn migration_report_and_controls() {
    let app = app_with(
        &fixture("config/cutface.yml"),
        &fixture("switches/instant-multi.json"),
        "advanced",
    );
    let (status, body) = call(app.clone(), "GET", "/api/v1/migration-report", None, vec![]).await;
    assert_eq!(status, StatusCode::OK);
    let codes: Vec<&str> = body["cut_face_hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["code"].as_str().unwrap())
        .collect();
    assert!(codes.contains(&"events_mode") && codes.contains(&"webapi_polling"));
    // Queue drop count is a migration fact; without an engine
    // snapshot it is null (unknown), never a faked zero.
    assert!(body.get("queue_dropped_on_load").is_some(), "{body}");
    assert_eq!(body["queue_dropped_on_load"], Json::Null);

    let (status, body) = call(app.clone(), "GET", "/api/v1/controls", None, vec![]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["instant"]["enabled"], json!(false));
    assert_eq!(
        body["instant"]["other_instant_off"],
        json!(["instant_night"])
    );

    let (status, body) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/instant",
        Some(json!({"enabled": false})),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["instant"]["canonical_enabled"], json!(false));
}

#[tokio::test]
async fn auth_gate_login_flow() {
    let app = app_with(
        "frigate:\n  server: http://f:5000\n",
        &fixture("switches/sample-data.json"),
        "simple",
    );
    // Set first password (open), then API is gated.
    let (status, body) = call(
        app.clone(),
        "POST",
        "/api/v1/auth/password",
        Some(json!({"new": "long-enough-1"})),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let token = body["token"].as_str().unwrap().to_string();

    let (status, _) = call(app.clone(), "GET", "/api/v1/config", None, vec![]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let bearer = format!("Bearer {token}");
    let (status, _) = call(
        app.clone(),
        "GET",
        "/api/v1/config",
        None,
        vec![("authorization", &bearer)],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // Health + capabilities stay open.
    let (status, _) = call(app.clone(), "GET", "/api/v1/healthz", None, vec![]).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(app.clone(), "GET", "/api/capabilities", None, vec![]).await;
    assert_eq!(status, StatusCode::OK);
    // Wrong login 401, right login 200.
    let (status, _) = call(
        app.clone(),
        "POST",
        "/api/v1/auth/login",
        Some(json!({"password": "wrong-password"})),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(
        app.clone(),
        "POST",
        "/api/v1/auth/login",
        Some(json!({"password": "long-enough-1"})),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn config_get_never_leaks_credential_classes() {
    let app = app_with(
        "alerts:\n  apprise_api:\n    - enabled: false\n      server: http://a:8000\n      urls: ['tgram://BOTSECRET/1']\n  webhook:\n    - enabled: false\n      server: https://hooks.example.com/SECRETPath\n      headers: [{Authorization: 'Bearer HOOKSECRET'}]\n  ntfy:\n    - enabled: false\n      server: https://ntfy.sh\n      topic: TOPICSECRET\n",
        &fixture("switches/sample-data.json"),
        "advanced",
    );
    let (status, body) = call(app, "GET", "/api/v1/config", None, vec![]).await;
    assert_eq!(status, StatusCode::OK);
    let text = body.to_string();
    for secret in ["BOTSECRET", "SECRETPath", "HOOKSECRET", "TOPICSECRET"] {
        assert!(!text.contains(secret), "{secret} leaked via GET config");
    }
}

#[tokio::test]
async fn csrf_origin_mismatch_rejected() {
    let app = app_with(
        "frigate:\n  server: http://f:5000\n",
        &fixture("switches/sample-data.json"),
        "simple",
    );
    // Cross-origin state change: 403 even with no password set.
    let (status, _) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/instant",
        Some(json!({"enabled": false})),
        vec![
            ("origin", "http://evil.example"),
            ("host", "nas.local:8000"),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Same origin passes; no Origin (curl) passes.
    let (status, _) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/instant",
        Some(json!({"enabled": false})),
        vec![
            ("origin", "http://nas.local:8000"),
            ("host", "nas.local:8000"),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        app,
        "POST",
        "/api/v1/controls/instant",
        Some(json!({"enabled": true})),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn reconcile_ignores_client_list_and_creates_nothing_without_engine() {
    // R2: reconcile authority is the server-side Frigate camera
    // list; a client-supplied list is ignored (aid-burn guard).
    // With no engine attached the honest answer is 503, and no
    // switch rows appear.
    let app = app_with(
        "frigate:\n  server: http://f:5000\n",
        &fixture("switches/sample-data.json"),
        "advanced",
    );
    let (status, _) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/cameras/reconcile",
        Some(json!({"camera_ids": ["good_cam", "bad cam!"]})),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (_, body) = call(app, "GET", "/api/v1/controls", None, vec![]).await;
    assert!(
        body["switches"]["switches"]
            .get("camera_good_cam")
            .is_none(),
        "client list leaked into switches: {body}"
    );
}

async fn call_raw(
    app: axum::Router,
    uri: &str,
    headers: Vec<(&str, &str)>,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method("GET").uri(uri);
    for (k, v) in headers {
        builder = builder.header(k, v);
    }
    let resp = app
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = axum::body::to_bytes(resp.into_body(), 4 << 20)
        .await
        .unwrap()
        .to_vec();
    (status, headers, bytes)
}

#[tokio::test]
async fn spa_shell_fallback_cache_and_csp() {
    let app = app_with(
        "frigate:\n  server: http://f:5000\n",
        &fixture("switches/sample-data.json"),
        "simple",
    );
    for uri in [
        "/",
        "/simple/home",
        "/simple/channels",
        "/advanced",
        "/wizard/2",
    ] {
        let (status, headers, bytes) = call_raw(app.clone(), uri, vec![]).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(headers["cache-control"], "no-cache", "{uri}");
        let csp = headers["content-security-policy"].to_str().unwrap();
        assert!(csp.contains("default-src 'self'"), "{csp}");
        assert!(!csp.contains("unsafe-eval"), "{csp}");
        let html = String::from_utf8_lossy(&bytes);
        assert!(html.contains("/assets/"), "{uri} serves SPA shell");
    }
    // Unknown API paths are JSON 404, never the SPA shell.
    let (status, _, bytes) = call_raw(app.clone(), "/api/v1/nope", vec![]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(String::from_utf8_lossy(&bytes).contains("not_found"));
    // Hashed asset: immutable cache + gzip variant when accepted.
    let (_, _, index) = call_raw(app.clone(), "/", vec![]).await;
    let html = String::from_utf8_lossy(&index).into_owned();
    let start = html.find("/assets/").unwrap();
    let asset = &html[start..html[start..].find('"').unwrap() + start];
    let (status, headers, _) = call_raw(app.clone(), asset, vec![]).await;
    assert_eq!(status, StatusCode::OK, "{asset}");
    assert_eq!(
        headers["cache-control"],
        "public, max-age=31536000, immutable"
    );
    let (status, headers, gz) =
        call_raw(app.clone(), asset, vec![("accept-encoding", "gzip")]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-encoding"], "gzip");
    assert_eq!(&gz[..2], &[0x1f, 0x8b], "gzip magic");
}

#[tokio::test]
async fn m2_controls_crud_scene_sensor_schedule() {
    let app = app_with(
        "frigate:\n  server: http://f:5000\n",
        &fixture("switches/sample-data.json"),
        "advanced",
    );
    // Custom switch CRUD + slug rules.
    let (status, body) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/switches",
        Some(json!({"slug": "night_custom", "name": "Night", "target_kind": "instant"})),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/switches",
        Some(json!({"slug": "camera_front", "target_kind": "instant"})),
        vec![],
    )
    .await;
    assert_ne!(status, StatusCode::OK, "camera_ prefix is reserved");
    let (status, body) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/night_custom/set",
        Some(json!({"enabled": false})),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Schedule plan (days 1=Mon..7=Sun).
    let (status, body) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/schedule/night_custom",
        Some(json!({"schedule": [{"days": [1,2,3,4,5], "time": "07:00", "enabled": true}]})),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Scene over the custom switch; activate ON applies, OFF no-op.
    let (status, body) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/scenes",
        Some(json!({"slug": "home_custom", "name": "Home",
            "actions": [{"slug": "night_custom", "enabled": true}]})),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], json!(false));
    let (status, body) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/scenes/home_custom/activate",
        Some(json!({"enabled": true})),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = call(app.clone(), "GET", "/api/v1/controls/scenes", None, vec![]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body["scenes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["slug"] == json!("home_custom") && s["state"] == json!(true)),
        "{body}"
    );
    // Channel + scheduled switches.
    let (status, body) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/channel",
        Some(json!({"provider": "webhook", "index": 0, "enabled": false})),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/scheduled",
        Some(json!({"enabled": false})),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["scheduled_enabled"], json!(false));
    // Sensor + reset seconds.
    let (status, body) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/sensors/front/enabled",
        Some(json!({"enabled": true})),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/sensors/reset",
        Some(json!({"seconds": 120})),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Ledger surface answers honestly without an engine.
    let (status, body) = call(
        app.clone(),
        "GET",
        "/api/v1/ledger?kind=alert",
        None,
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], json!(0));
    // Delete custom switch.
    let (status, _) = call(app, "DELETE", "/api/v1/controls/night_custom", None, vec![]).await;
    assert_eq!(status, StatusCode::OK);
}
