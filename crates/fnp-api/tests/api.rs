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
    assert_eq!(body["version"], json!("v1.0.0-rs.1"));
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
