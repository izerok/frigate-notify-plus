//! First-run regression (rc.1 field report): a fresh, completely
//! unconfigured install must open straight into the setup wizard.
//! Zero configuration is a normal state, not an error: every
//! endpoint the console loads at boot answers 200, and the camera
//! list reports `source: "unconfigured"` with an empty list
//! instead of failing the whole boot with `unavailable`
//! ("服务还没准备好，请稍后再试").

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use serde_json::{Value as Json, json};
use tower::ServiceExt;

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fnp-first-run-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn call(app: axum::Router, method: &str, uri: &str) -> (StatusCode, Json) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .unwrap();
    let resp = tokio::time::timeout(std::time::Duration::from_secs(15), app.oneshot(req))
        .await
        .unwrap_or_else(|_| panic!("request hung: {method} {uri}"))
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 4 << 20)
        .await
        .unwrap();
    let value = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
    (status, value)
}

/// The exact boot set `loadAll()` in the SPA fetches in parallel,
/// plus the advanced pages' first reads. None may error just
/// because nothing is configured yet.
const BOOT_GETS: &[&str] = &[
    "/api/v1/capabilities",
    "/api/v1/config",
    "/api/v1/status",
    "/api/v1/controls",
    "/api/v1/cameras",
    "/api/v1/recent?limit=8",
    "/api/v1/summaries",
    "/api/v1/channels",
    "/api/v1/controls/mqtt",
    "/api/v1/controls/scenes",
    "/api/v1/controls/sensors",
    "/api/v1/records?limit=5",
    "/api/v1/ledger/summary",
    "/api/v1/mute",
    "/api/v1/delivery_queue",
    "/api/v1/actions/status",
    "/api/v1/backups",
    "/api/v1/backups/sealed/info",
];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_data_dir_boots_to_wizard_state() {
    let dir = temp_dir("empty");
    let loaded = fnp_runtime::load(&fnp_runtime::RuntimeOptions {
        data_dir: Some(dir.clone()),
        ..Default::default()
    })
    .unwrap();
    // Fresh install: simple mode, no legacy data, wizard territory.
    assert!(!loaded.legacy_data_detected);
    let app = fnp_api::router(loaded.state);

    for uri in BOOT_GETS {
        let (status, body) = call(app.clone(), "GET", uri).await;
        assert_eq!(status, StatusCode::OK, "GET {uri} on first run: {body}");
    }

    let (_, caps) = call(app.clone(), "GET", "/api/v1/capabilities").await;
    assert_eq!(caps["default_mode"], json!("simple"));

    let (_, cams) = call(app.clone(), "GET", "/api/v1/cameras").await;
    assert_eq!(cams["cameras"], json!([]), "{cams}");
    assert_eq!(cams["source"], json!("unconfigured"), "{cams}");
    assert_eq!(cams["configured"], json!(false), "{cams}");

    // Reconcile with nothing configured is a no-op report, not an
    // error the wizard has to swallow.
    let (status, body) = call(app.clone(), "POST", "/api/v1/controls/cameras/reconcile").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["configured"], json!(false), "{body}");
    assert_eq!(body["created"], json!([]), "{body}");

    let (_, status_body) = call(app.clone(), "GET", "/api/v1/status").await;
    assert_eq!(
        status_body["connection"]["frigate_server_configured"],
        json!(false)
    );
    assert_eq!(status_body["connection"]["healthy"], json!(false));

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn configured_but_unreachable_frigate_does_not_block_boot() {
    let dir = temp_dir("unreachable");
    std::fs::write(
        dir.join("config.yml"),
        "frigate:\n  server: http://127.0.0.1:1\n  mqtt:\n    enabled: false\n",
    )
    .unwrap();
    let loaded = fnp_runtime::load(&fnp_runtime::RuntimeOptions {
        data_dir: Some(dir.clone()),
        ..Default::default()
    })
    .unwrap();
    let app = fnp_api::router(loaded.state);

    // The camera list degrades to an honest unavailable marker;
    // the console still opens and can show the fix-it state.
    let (status, cams) = call(app.clone(), "GET", "/api/v1/cameras").await;
    assert_eq!(status, StatusCode::OK, "{cams}");
    assert_eq!(cams["cameras"], json!([]), "{cams}");
    assert_eq!(cams["source"], json!("unavailable"), "{cams}");
    assert_eq!(cams["configured"], json!(true), "{cams}");

    for uri in BOOT_GETS {
        if *uri == "/api/v1/cameras" {
            continue;
        }
        let (status, body) = call(app.clone(), "GET", uri).await;
        assert_eq!(status, StatusCode::OK, "GET {uri} unreachable: {body}");
    }
    std::fs::remove_dir_all(&dir).ok();
}
