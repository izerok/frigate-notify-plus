//! M3 integration: E-lane frontend contract aliases over the
//! canonical Go-shaped endpoints (channels meta/create, retry
//! queue dual mount, backup alias family, update-check error
//! alias, diagnostics bundle, signed action callback CORS/auth
//! exemption). Stub services stand in for the engine; the real
//! engine paths are covered in fnp-runtime tests.

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use serde_json::{Value as Json, json};
use std::path::PathBuf;
use std::sync::Arc;
use tower::ServiceExt;

use fnp_api::services::{ServiceError, ServiceFuture, Services, ThumbnailFuture};

struct StubServices;

impl Services for StubServices {
    fn status(&self) -> ServiceFuture<'_> {
        Box::pin(async { Ok(json!({})) })
    }
    fn connection_test(&self, _body: Json) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("stub")) })
    }
    fn channel_test(&self, _provider: String, _body: Json) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("stub")) })
    }
    fn records(&self, _query: Json) -> ServiceFuture<'_> {
        Box::pin(async { Ok(json!({"records": [], "total": 0})) })
    }
    fn record_detail(&self, _id: String) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::not_found("stub")) })
    }
    fn recent(&self, _limit: usize) -> ServiceFuture<'_> {
        Box::pin(async { Ok(json!({"recent": []})) })
    }
    fn thumbnail(&self, _record_id: String) -> ThumbnailFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("stub")) })
    }
    fn cameras(&self) -> ServiceFuture<'_> {
        Box::pin(async { Ok(json!({"cameras": []})) })
    }
    fn reconcile_cameras(&self) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("stub")) })
    }
    fn run_summary(&self, _task_id: String, _body: Json) -> ServiceFuture<'_> {
        Box::pin(async { Err(ServiceError::unavailable("stub")) })
    }
    fn summaries(&self) -> ServiceFuture<'_> {
        Box::pin(async { Ok(json!({"summaries": []})) })
    }
    fn record_system(&self, _source: &str, _detail: &str, _changed: Vec<String>) {}
    fn config_changed(&self) {}
    fn switches_changed(&self) {}

    fn delivery_queue(&self) -> ServiceFuture<'_> {
        Box::pin(async {
            Ok(json!({
                "delivery_queue": {
                    "enabled": true, "pending": 1, "total": 1,
                    "oldest_at": 100, "dropped_on_load": 0,
                    "entries": [{
                        "id": "q1", "provider": "webhook", "index": 0,
                        "camera": "front", "label": "person",
                        "title": "front · person", "attempts": 2,
                        "created_at": 100, "next_retry_at": 200,
                        "expires_at": 9999, "last_error": "http_5xx",
                        "status": "pending"
                    }]
                },
                "mqtt_backfill": {"enabled": false, "effective": false}
            }))
        })
    }
    fn delivery_queue_retry(&self, id: String) -> ServiceFuture<'_> {
        Box::pin(async move {
            match id.as_str() {
                "q1" => Ok(json!({"status": "ok", "id": id})),
                "busy" => Err(ServiceError::new(409, "queue_entry_in_flight", "in flight")),
                _ => Err(ServiceError::new(
                    404,
                    "queue_entry_not_found",
                    "no such entry",
                )),
            }
        })
    }
    fn delivery_queue_cancel(&self, id: String) -> ServiceFuture<'_> {
        Box::pin(async move {
            match id.as_str() {
                "q1" => Ok(json!({"status": "ok", "id": id})),
                _ => Err(ServiceError::new(
                    404,
                    "queue_entry_not_found",
                    "no such entry",
                )),
            }
        })
    }
    fn monitor_test(&self) -> ServiceFuture<'_> {
        Box::pin(async {
            Err(ServiceError::new(
                400,
                "monitor_not_configured",
                "monitor url not configured",
            ))
        })
    }
    fn action_callback(&self, token: String) -> ServiceFuture<'_> {
        Box::pin(async move {
            if token == "good-token" {
                Ok(json!({"kind": "ack", "acked": true, "already": false, "state": "acked"}))
            } else {
                Err(ServiceError::new(401, "invalid_action_token", "bad token"))
            }
        })
    }
    fn actions_status(&self) -> ServiceFuture<'_> {
        Box::pin(async { Ok(json!({"secret_ready": true, "channels": {}})) })
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fnp-api-m3i-{tag}-{}-{}",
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
  mqtt:
    enabled: false
alerts:
  general:
    update_check_enabled: false
  telegram:
    - token: TG-TOKEN-AAA
      chatid: 123456
"#;

fn app_in(dir: &std::path::Path) -> axum::Router {
    std::fs::write(dir.join("config.yml"), CONFIG).unwrap();
    std::fs::write(
        dir.join("switches.json"),
        r#"{"version":1,"switches":{"global":{"enabled":true}},"scenes":{},"sensors":{}}"#,
    )
    .unwrap();
    std::fs::write(dir.join("mute.json"), "{}").unwrap();
    std::fs::create_dir_all(dir.join("homekit")).unwrap();
    std::fs::write(dir.join("homekit/identity.json"), r#"{"private":"HK"}"#).unwrap();
    let config = fnp_config::ConfigDoc::load_file(&dir.join("config.yml")).unwrap();
    let switches = fnp_store::SwitchesDoc::load_file(&dir.join("switches.json")).unwrap();
    let auth = fnp_store::AuthStore::load_file(&dir.join("auth.json")).unwrap();
    fnp_api::router(
        fnp_api::AppState::new(config, switches, auth, "advanced")
            .with_services(Arc::new(StubServices))
            .with_data_dir(dir.to_path_buf()),
    )
}

async fn call_raw(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Vec<u8>,
    headers: Vec<(&str, &str)>,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(k, v);
    }
    let req = builder.body(Body::from(body)).unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = axum::body::to_bytes(resp.into_body(), 8 << 20)
        .await
        .unwrap()
        .to_vec();
    (status, headers, bytes)
}

async fn call_json(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Option<Json>,
) -> (StatusCode, Json) {
    let (status, _, bytes) = call_raw(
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
async fn channels_meta_twelve_supported_and_create_appends_disabled() {
    let dir = temp_dir("channels");
    let app = app_in(&dir);
    let (status, body) = call_json(app.clone(), "GET", "/api/v1/channels", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let channels = body["channels"].as_array().unwrap();
    assert_eq!(channels.len(), 12);
    assert!(
        channels.iter().all(|c| c["supported"] == json!(true)),
        "{body}"
    );
    // Create a Matrix profile (one of the five M3 channels).
    let (status, body) = call_json(
        app.clone(),
        "POST",
        "/api/v1/channels",
        Some(json!({"provider": "matrix"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["provider"], json!("matrix"));
    assert_eq!(body["enabled"], json!(false));
    let (status, body) = call_json(app.clone(), "GET", "/api/v1/channels", None).await;
    assert_eq!(status, StatusCode::OK);
    let matrix = body["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["provider"] == json!("matrix"))
        .unwrap();
    assert_eq!(matrix["profiles"].as_array().unwrap().len(), 1);
    assert_eq!(matrix["profiles"][0]["supported"], json!(true));
    // Unknown provider rejected.
    let (status, _) = call_json(
        app.clone(),
        "POST",
        "/api/v1/channels",
        Some(json!({"provider": "nope"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn capabilities_no_five_channel_limitation() {
    let dir = temp_dir("caps");
    let app = app_in(&dir);
    let (status, body) = call_json(app, "GET", "/api/v1/capabilities", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let text = body.to_string();
    assert!(!text.contains("five_channels_unsupported"), "{text}");
    assert_eq!(body["features"]["delivery_queue"], json!(true));
    assert_eq!(body["version"], json!("v1.0.0-rc.1"));
    let channels = body["channels"].as_array().unwrap();
    assert_eq!(channels.len(), 12);
    assert!(channels.iter().all(|c| c["supported"] == json!(true)));
}

#[tokio::test]
async fn queue_dual_mount_and_error_mapping() {
    let dir = temp_dir("queue");
    let app = app_in(&dir);
    // Canonical Go shape.
    let (status, body) = call_json(app.clone(), "GET", "/api/v1/delivery_queue", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["delivery_queue"]["pending"], json!(1));
    // E-lane frontend shape.
    let (status, body) = call_json(app.clone(), "GET", "/api/v1/delivery/retry-queue", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], json!(true));
    assert_eq!(body["total"], json!(1));
    assert_eq!(body["entries"][0]["title"], json!("front · person"));
    assert!(body["backfill"]["state"].is_string(), "{body}");
    // Retry/cancel both mounts + 404/409 mapping.
    let (status, _) = call_json(
        app.clone(),
        "POST",
        "/api/v1/delivery_queue/retry",
        Some(json!({"id": "q1"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call_json(
        app.clone(),
        "POST",
        "/api/v1/delivery/retry-queue/q1/retry",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call_json(
        app.clone(),
        "POST",
        "/api/v1/delivery_queue/retry",
        Some(json!({"id": "missing"})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call_json(
        app.clone(),
        "POST",
        "/api/v1/delivery/retry-queue/busy/retry",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = call_json(
        app.clone(),
        "DELETE",
        "/api/v1/delivery/retry-queue/q1",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call_json(
        app.clone(),
        "POST",
        "/api/v1/delivery_queue/cancel",
        Some(json!({"id": "missing"})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Monitor test: no URL configured -> 400, request URL ignored.
    let (status, _) = call_json(
        app.clone(),
        "POST",
        "/api/v1/monitor/test",
        Some(json!({"url": "https://evil.invalid/"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn backup_alias_family_and_encrypted_export_password_alias() {
    let dir = temp_dir("backup");
    let app = app_in(&dir);
    let (status, body) = call_json(app.clone(), "POST", "/api/v1/backup", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = call_json(app.clone(), "GET", "/api/v1/backup", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let backups = body["backups"].as_array().unwrap();
    assert_eq!(backups.len(), 1);
    assert!(backups[0]["size_bytes"].as_u64().unwrap() > 0);
    assert_eq!(backups[0]["includes_secrets"], json!(false));
    let name = backups[0]["name"].as_str().unwrap().to_string();
    // Download via alias path.
    let (status, _, bytes) = call_raw(
        app.clone(),
        "GET",
        &format!("/api/v1/backup/{name}"),
        vec![],
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(&bytes[..2], b"PK");
    // Restore by JSON name.
    let (status, body) = call_json(
        app.clone(),
        "POST",
        "/api/v1/backup/restore",
        Some(json!({"name": name})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Restore by multipart file upload.
    let boundary = "----fnp-test-boundary";
    let mut multipart = Vec::new();
    multipart.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"b.zip\"\r\nContent-Type: application/zip\r\n\r\n"
        )
        .as_bytes(),
    );
    multipart.extend_from_slice(&bytes);
    multipart.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let (status, _, resp) = call_raw(
        app.clone(),
        "POST",
        "/api/v1/backup/restore",
        multipart,
        vec![(
            "content-type",
            &format!("multipart/form-data; boundary={boundary}"),
        )],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&resp));
    // Encrypted export with the frontend's `password` field name.
    let (status, _, bytes) = call_raw(
        app.clone(),
        "POST",
        "/api/v1/backup/export-encrypted",
        json!({"password": "correct horse battery", "include_auth": false})
            .to_string()
            .into_bytes(),
        vec![("content-type", "application/json")],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!bytes.is_empty());
    // Delete via alias.
    let (status, _) = call_json(
        app.clone(),
        "DELETE",
        &format!("/api/v1/backup/{name}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn update_check_error_alias_and_diagnostics_bundle() {
    let dir = temp_dir("update");
    let app = app_in(&dir);
    let (status, body) = call_json(app.clone(), "GET", "/api/v1/update-check", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["current"], json!("v1.0.0-rc.1"));
    assert!(body.get("error").is_some(), "{body}");
    assert_eq!(body["error"], body["check_error"]);
    let (status, _, bytes) = call_raw(
        app.clone(),
        "GET",
        "/api/v1/diagnostics/bundle",
        vec![],
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!bytes.is_empty());
}

#[tokio::test]
async fn action_callback_cors_auth_exempt_and_token_gate() {
    let dir = temp_dir("callback");
    let app = app_in(&dir);
    // Preflight.
    let (status, headers, _) = call_raw(
        app.clone(),
        "OPTIONS",
        "/api/v1/actions/callback",
        vec![],
        vec![("origin", "https://ntfy.example")],
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(headers.get("access-control-allow-origin").unwrap(), "*");
    // Cross-origin POST with header token (no console session).
    let (status, headers, bytes) = call_raw(
        app.clone(),
        "POST",
        "/api/v1/actions/callback",
        vec![],
        vec![
            ("origin", "https://ntfy.example"),
            ("x-fn-action-token", "good-token"),
        ],
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(headers.get("access-control-allow-origin").unwrap(), "*");
    let body: Json = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["ok"], json!(true));
    assert_eq!(body["state"]["acked"], json!(true));
    // Body token form.
    let (status, body) = call_json(
        app.clone(),
        "POST",
        "/api/v1/actions/callback",
        Some(json!({"token": "good-token"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Missing/bad token -> 401 {ok:false}.
    let (status, body) = call_json(app.clone(), "POST", "/api/v1/actions/callback", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["ok"], json!(false));
    let (status, body) = call_json(
        app.clone(),
        "POST",
        "/api/v1/actions/callback",
        Some(json!({"token": "bad"})),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["ok"], json!(false));
    // Status endpoint.
    let (status, body) = call_json(app.clone(), "GET", "/api/v1/actions/status", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["secret_ready"], json!(true));
}
