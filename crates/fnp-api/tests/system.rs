//! M3-C system surface tests: backup/restore/rehearse, sealed
//! export/import, diagnostics redaction, profile validation,
//! update check, and the auth gate over /docs-class surfaces.

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use serde_json::{Value as Json, json};
use std::path::PathBuf;
use tower::ServiceExt;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fnp-api-system-test-{}-{tag}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const CONFIG: &str = r#"
frigate:
  server: http://frigate:5000
  password: FRIGATE-PASS-123
  mqtt:
    enabled: true
    server: broker
    password: MQTT-PASS-789
alerts:
  general:
    update_check_enabled: false
  telegram:
    - token: TG-TOKEN-AAA
      chatid: 123456
"#;

fn seed(dir: &std::path::Path) {
    std::fs::write(dir.join("config.yml"), CONFIG).unwrap();
    std::fs::write(
        dir.join("switches.json"),
        r#"{"version":1,"switches":{"global":{"enabled":true}},"scenes":{},"sensors":{}}"#,
    )
    .unwrap();
    std::fs::write(dir.join("mute.json"), "{}").unwrap();
    std::fs::create_dir_all(dir.join("homekit")).unwrap();
    std::fs::write(
        dir.join("homekit/identity.json"),
        r#"{"private":"HK-PRIVATE-KEY"}"#,
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("logs")).unwrap();
    std::fs::write(
        dir.join("logs/frigate-notify.log"),
        "boot ok\ntelegram failed token=TG-TOKEN-AAA\nmqtt password MQTT-PASS-789 rejected\n",
    )
    .unwrap();
}

fn app_in(dir: &std::path::Path) -> axum::Router {
    let config = fnp_config::ConfigDoc::load_file(&dir.join("config.yml")).unwrap();
    let switches = fnp_store::SwitchesDoc::load_file(&dir.join("switches.json")).unwrap();
    let auth = fnp_store::AuthStore::load_file(&dir.join("auth.json")).unwrap();
    fnp_api::router(
        fnp_api::AppState::new(config, switches, auth, "advanced").with_data_dir(dir.to_path_buf()),
    )
}

async fn call_raw(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Vec<u8>,
    headers: Vec<(&str, &str)>,
) -> (StatusCode, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(k, v);
    }
    let req = builder.body(Body::from(body)).unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 8 << 20)
        .await
        .unwrap()
        .to_vec();
    (status, bytes)
}

async fn call_json(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Option<Json>,
) -> (StatusCode, Json) {
    let (status, bytes) = call_raw(
        app,
        method,
        uri,
        body.map(|b| b.to_string().into_bytes()).unwrap_or_default(),
        vec![("content-type", "application/json")],
    )
    .await;
    (status, serde_json::from_slice(&bytes).unwrap_or(Json::Null))
}

#[tokio::test]
async fn backup_create_rehearse_restore_flow() {
    let dir = temp_dir("backup");
    seed(&dir);
    let app = app_in(&dir);

    let (status, body) = call_json(app.clone(), "POST", "/api/v1/backups", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let name = body["backup"]["name"].as_str().unwrap().to_string();
    assert!(
        body["backup"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "config.yml")
    );

    let (status, body) = call_json(app.clone(), "GET", "/api/v1/backups", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["retention"], json!(20));
    assert!(body["warning"].as_str().unwrap().contains("不含 HomeKit"));

    // Download: no pairing/auth secrets inside.
    let (status, bytes) = call_raw(
        app.clone(),
        "GET",
        &format!("/api/v1/backups/download?name={name}"),
        vec![],
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let text = String::from_utf8_lossy(&bytes);
    assert!(!text.contains("HK-PRIVATE-KEY"));

    // Redacted download: config secrets stripped, restore refused.
    let (status, redacted) = call_raw(
        app.clone(),
        "GET",
        &format!("/api/v1/backups/download?name={name}&redacted=1"),
        vec![],
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call_raw(
        app.clone(),
        "POST",
        "/api/v1/backups/import",
        redacted,
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(String::from_utf8_lossy(&body).contains("redacted"));

    // Rehearse the stored backup.
    let (status, body) = call_json(
        app.clone(),
        "POST",
        &format!("/api/v1/backups/{name}/rehearse"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["report"]["restorable"], json!(true), "{body}");
    assert_eq!(body["report"]["secrets"]["state"], json!("present"));
    assert!(
        body["report"]["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["code"] == "action_buttons_invalidated")
    );

    // Mutate config on disk, restore, in-memory config follows.
    std::fs::write(
        dir.join("config.yml"),
        "frigate:\n  server: http://changed:5000\n",
    )
    .unwrap();
    let (status, body) = call_json(
        app.clone(),
        "POST",
        &format!("/api/v1/backups/{name}/restore"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["reloaded"]["config"], json!(true));
    assert!(
        body["pre_restore_backup"]
            .as_str()
            .unwrap()
            .contains("pre-restore")
    );
    assert!(
        std::fs::read_to_string(dir.join("config.yml"))
            .unwrap()
            .contains("TG-TOKEN-AAA")
    );

    // Garbage import fails explicitly, nothing changes.
    let (status, _) = call_raw(
        app.clone(),
        "POST",
        "/api/v1/backups/import",
        b"junk".to_vec(),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // Delete.
    let (status, _) = call_json(
        app.clone(),
        "DELETE",
        &format!("/api/v1/backups/{name}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call_json(app, "DELETE", &format!("/api/v1/backups/{name}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn sealed_export_import_flow() {
    let dir = temp_dir("sealed");
    seed(&dir);
    let app = app_in(&dir);

    let (status, body) = call_json(app.clone(), "GET", "/api/v1/backups/sealed/info", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["homekit_present"], json!(true));
    assert!(body["warning"].as_str().unwrap().contains("私钥"));

    // Short passphrase refused.
    let (status, _) = call_json(
        app.clone(),
        "POST",
        "/api/v1/backups/sealed/export",
        Some(json!({"passphrase": "short"})),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, sealed) = call_raw(
        app.clone(),
        "POST",
        "/api/v1/backups/sealed/export",
        json!({"passphrase": "a-long-passphrase", "include_auth": false})
            .to_string()
            .into_bytes(),
        vec![("content-type", "application/json")],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!String::from_utf8_lossy(&sealed).contains("HK-PRIVATE-KEY"));

    // Wrong passphrase: explicit error, identity untouched.
    let (status, body) = call_raw(
        app.clone(),
        "POST",
        "/api/v1/backups/sealed/import",
        sealed.clone(),
        vec![("x-fnp-passphrase", "wrong-passphrase")],
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(String::from_utf8_lossy(&body).contains("口令错误"));

    // Missing passphrase header.
    let (status, _) = call_raw(
        app.clone(),
        "POST",
        "/api/v1/backups/sealed/import",
        sealed.clone(),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Correct round-trip.
    let (status, body) = call_raw(
        app,
        "POST",
        "/api/v1/backups/sealed/import",
        sealed,
        vec![("x-fnp-passphrase", "a-long-passphrase")],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let body: Json = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["status"], json!("ok"));
    assert!(body["preserved_previous_homekit"].is_string());
    assert_eq!(
        std::fs::read_to_string(dir.join("homekit/identity.json")).unwrap(),
        r#"{"private":"HK-PRIVATE-KEY"}"#
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn diagnostics_bundle_is_redacted() {
    let dir = temp_dir("diag");
    seed(&dir);
    let app = app_in(&dir);

    let (status, bytes) = call_raw(
        app.clone(),
        "GET",
        "/api/v1/diagnostics/download",
        vec![],
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let bundle = String::from_utf8_lossy(&bytes).to_string();
    for secret in [
        "TG-TOKEN-AAA",
        "MQTT-PASS-789",
        "FRIGATE-PASS-123",
        "HK-PRIVATE-KEY",
    ] {
        assert!(
            !bundle.contains(secret),
            "bundle leaked {secret}:\n{bundle}"
        );
    }
    assert!(bundle.contains("version: v1.0.0-rc.1"), "{bundle}");
    assert!(bundle.contains("log tail"), "{bundle}");

    let (status, body) = call_json(app, "GET", "/api/v1/diagnostics", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["log_exists"], json!(true));
    let text = body.to_string();
    for secret in ["TG-TOKEN-AAA", "MQTT-PASS-789", "FRIGATE-PASS-123"] {
        assert!(!text.contains(secret), "diagnostics JSON leaked {secret}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn profile_and_version_check_surface() {
    let dir = temp_dir("profile");
    seed(&dir);
    let app = app_in(&dir);

    // Invalid profile name refused before any network work.
    let (status, body) = call_json(
        app.clone(),
        "POST",
        "/api/v1/frigate/profile",
        Some(json!({"name": "a/b"})),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], json!("invalid_profile_name"));

    // Profiles read degrades honestly (Frigate unreachable here):
    // source manual, no fake available list.
    let (status, body) = call_json(app.clone(), "GET", "/api/v1/frigate/profiles", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], json!(true));
    assert!(matches!(
        body["source"].as_str(),
        Some("manual") | Some("api")
    ));

    // Update check disabled in config: no outbound call, explicit.
    let (status, body) = call_json(app, "GET", "/api/v1/version/check", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["enabled"], json!(false));
    assert_eq!(body["update_available"], json!(false));
    assert_eq!(body["self_update"], json!(false));
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn auth_gate_covers_docs_and_system_surface() {
    let dir = temp_dir("authgate");
    seed(&dir);
    // Set a console password on disk, then load.
    let mut auth = fnp_store::AuthStore::load_file(&dir.join("auth.json")).unwrap();
    auth.set_password(None, "console-password").unwrap();
    let config = fnp_config::ConfigDoc::load_file(&dir.join("config.yml")).unwrap();
    let switches = fnp_store::SwitchesDoc::load_file(&dir.join("switches.json")).unwrap();
    let app = fnp_api::router(
        fnp_api::AppState::new(config, switches, auth, "advanced").with_data_dir(dir.to_path_buf()),
    );
    for uri in [
        "/api/v1/backups",
        "/api/v1/diagnostics/download",
        "/api/v1/backups/sealed/info",
        "/api/v1/frigate/profiles",
        "/api/v1/version/check",
        "/docs",
        "/openapi.json",
        "/openapi.yaml",
        "/schemas/Config.json",
        "/metrics",
    ] {
        let (status, _) = call_raw(app.clone(), "GET", uri, vec![], vec![]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri} must be gated");
    }
    // Open surfaces stay open: healthz + auth status + SPA shell.
    for uri in ["/api/v1/healthz", "/api/v1/auth/status"] {
        let (status, _) = call_raw(app.clone(), "GET", uri, vec![], vec![]).await;
        assert_eq!(status, StatusCode::OK, "{uri} must stay open");
    }
    // Login then gated surface opens.
    let (status, body) = call_json(
        app.clone(),
        "POST",
        "/api/v1/auth/login",
        Some(json!({"password": "console-password"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let token = body["token"].as_str().unwrap().to_string();
    let (status, _) = call_raw(
        app,
        "GET",
        "/api/v1/backups",
        vec![],
        vec![("authorization", &format!("Bearer {token}"))],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    std::fs::remove_dir_all(&dir).ok();
}
