//! rc.1 field bug regression: GET /api/v1/cameras must join the
//! switch system. The SPA reads switch_slug / switch_enabled /
//! enabled_in_frigate / excluded; without them the camera toggle
//! POSTed /switches/undefined, 404'd into a fake "saved" toast,
//! and the on-count pinned at 0/n with object chips disabled.

use axum::{
    Json as AxumJson, Router,
    body::Body,
    http::{Request, StatusCode},
    routing::get,
};
use serde_json::{Value as Json, json};
use tower::ServiceExt;

async fn call(app: Router, method: &str, uri: &str, body: Json) -> (StatusCode, Json) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = tokio::time::timeout(std::time::Duration::from_secs(15), app.oneshot(req))
        .await
        .unwrap_or_else(|_| panic!("request hung: {method} {uri}"))
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 4 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Json::Null))
}

fn cam<'a>(body: &'a Json, id: &str) -> &'a Json {
    body["cameras"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == json!(id))
        .unwrap_or_else(|| panic!("no camera {id} in {body}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cameras_join_switch_state_and_toggle_round_trips() {
    // Mock Frigate /api/config: woshi on, garage on, backyard off
    // in Frigate itself.
    let frigate = Router::new().route(
        "/api/config",
        get(|| async {
            AxumJson(json!({
                "cameras": {
                    "woshi": {"enabled": true, "objects": {"track": ["person"]}},
                    "garage": {"enabled": true, "objects": {"track": ["car"]}},
                    "backyard": {"enabled": false, "objects": {"track": ["cat"]}}
                },
                "mqtt": {"host": "mosquitto", "port": 1883, "topic_prefix": "frigate"}
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, frigate).await.unwrap() });

    let dir = std::env::temp_dir().join(format!(
        "fnp-camera-contract-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.yml"),
        format!(
            "frigate:\n  server: http://{addr}\n  mqtt:\n    enabled: false\n  cameras:\n    exclude: [garage]\n"
        ),
    )
    .unwrap();
    // Existing dedicated row for woshi (the field report shape);
    // garage/backyard have none yet.
    std::fs::write(
        dir.join("switches.json"),
        json!({
            "version": 1, "next_camera_aid": 11, "next_custom_aid": 100,
            "switches": {
                "global": {"name": "全局通知", "type": "global",
                    "target": {"kind": "all", "id": ""}, "enabled": true, "aid": 2},
                "camera_woshi": {"name": "woshi", "type": "camera",
                    "target": {"kind": "camera", "id": "woshi"}, "enabled": true, "aid": 10}
            },
            "scenes": {}, "sensors": {}, "motion_reset_seconds": 60
        })
        .to_string(),
    )
    .unwrap();

    let loaded = fnp_runtime::load(&fnp_runtime::RuntimeOptions {
        data_dir: Some(dir.clone()),
        homekit_port: Some(0),
        homekit_mdns: Some(false),
        ..Default::default()
    })
    .unwrap();
    let app = fnp_api::router(loaded.state);

    // 1. Every camera carries the four contract fields, joined.
    let (status, body) = call(app.clone(), "GET", "/api/v1/cameras", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let woshi = cam(&body, "woshi");
    assert_eq!(woshi["switch_slug"], json!("camera_woshi"), "{woshi}");
    assert_eq!(woshi["switch_enabled"], json!(true), "{woshi}");
    assert_eq!(woshi["enabled_in_frigate"], json!(true), "{woshi}");
    assert_eq!(woshi["enabled"], json!(true), "legacy alias kept: {woshi}");
    assert_eq!(woshi["excluded"], json!(false), "{woshi}");
    // No dedicated row: deterministic slug + creation default.
    let garage = cam(&body, "garage");
    assert_eq!(garage["switch_slug"], json!("camera_garage"), "{garage}");
    assert_eq!(garage["switch_enabled"], json!(true), "{garage}");
    assert_eq!(garage["excluded"], json!(true), "{garage}");
    let backyard = cam(&body, "backyard");
    assert_eq!(backyard["enabled_in_frigate"], json!(false), "{backyard}");
    assert_eq!(
        backyard["switch_slug"],
        json!("camera_backyard"),
        "{backyard}"
    );

    // 3. Count + object-chip inputs the SPA derives are sane:
    // 3/3 switch-enabled, labels collectable from enabled rows.
    let rows = body["cameras"].as_array().unwrap();
    assert_eq!(
        rows.iter()
            .filter(|c| c["switch_enabled"] == json!(true))
            .count(),
        3
    );
    let labels: Vec<&str> = rows
        .iter()
        .filter(|c| c["switch_enabled"] == json!(true) && c["enabled_in_frigate"] != json!(false))
        .flat_map(|c| c["track_labels"].as_array().unwrap().iter())
        .filter_map(|l| l.as_str())
        .collect();
    assert!(
        labels.contains(&"person") && labels.contains(&"car"),
        "{labels:?}"
    );

    // 2. Toggle woshi off through its slug; state persists in
    // the joined response (cache must not freeze switch state)
    // and in switches.json.
    let slug = woshi["switch_slug"].as_str().unwrap().to_string();
    let (status, _) = call(
        app.clone(),
        "POST",
        &format!("/api/v1/controls/switches/{slug}"),
        json!({"enabled": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, body) = call(app.clone(), "GET", "/api/v1/cameras", json!({})).await;
    assert_eq!(
        cam(&body, "woshi")["switch_enabled"],
        json!(false),
        "{body}"
    );
    let on_disk: Json =
        serde_json::from_str(&std::fs::read_to_string(dir.join("switches.json")).unwrap()).unwrap();
    assert_eq!(on_disk["switches"]["camera_woshi"]["enabled"], json!(false));

    // 4. Back on; reconcile creates the missing rows and its
    // response is joined too.
    let (status, _) = call(
        app.clone(),
        "POST",
        &format!("/api/v1/controls/switches/{slug}"),
        json!({"enabled": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/cameras/reconcile",
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let created = body["created"].as_array().unwrap();
    assert!(created.contains(&json!("camera_garage")), "{body}");
    assert!(created.contains(&json!("camera_backyard")), "{body}");
    assert_eq!(
        cam(&body, "garage")["switch_enabled"],
        json!(true),
        "{body}"
    );
    let (_, body) = call(app.clone(), "GET", "/api/v1/cameras", json!({})).await;
    assert_eq!(cam(&body, "woshi")["switch_enabled"], json!(true), "{body}");

    std::fs::remove_dir_all(&dir).ok();
}
