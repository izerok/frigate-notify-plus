//! M4 integration: the HomeKit bridge assembles with the engine,
//! setup material only crosses the authenticated detail endpoint,
//! dynamic accessory changes move c# exactly when structure does,
//! and the `homekit_enabled` fuse / a broken pairing store never
//! take the console or engine down.

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use serde_json::{Value as Json, json};
use tower::ServiceExt;

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fnp-m4-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn call(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Option<Json>,
    bearer: Option<&str>,
) -> (StatusCode, Json) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(token) = bearer {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let req = builder
        .body(Body::from(body.unwrap_or_else(|| json!({})).to_string()))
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

fn load(dir: &std::path::Path) -> fnp_runtime::Loaded {
    fnp_runtime::load(&fnp_runtime::RuntimeOptions {
        data_dir: Some(dir.to_path_buf()),
        homekit_port: Some(0),
        homekit_mdns: Some(false),
        ..Default::default()
    })
    .unwrap()
}

/// Bridge start is async (spawned by reconcile); poll the detail
/// endpoint until the setup code appears or we give up.
async fn wait_detail(app: &axum::Router) -> Json {
    for _ in 0..100 {
        let (status, body) = call(app.clone(), "GET", "/api/v1/controls/homekit", None, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        if body["setup_code"].is_string() {
            return body;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("homekit bridge did not start in time");
}

fn entry<'a>(detail: &'a Json, slug: &str) -> &'a Json {
    detail["accessories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["slug"] == json!(slug))
        .unwrap_or_else(|| panic!("no accessory {slug} in {detail}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bridge_starts_with_engine_and_setup_material_stays_authenticated() {
    let dir = temp_dir("bridge");
    let loaded = load(&dir);
    let engine = loaded.engine.clone();
    engine.start();
    let app = fnp_api::router(loaded.state);

    let detail = wait_detail(&app).await;
    assert_eq!(detail["status"], json!("unpaired"), "{detail}");
    assert_eq!(detail["available"], json!(true));
    assert_eq!(detail["pairings"], json!(0));
    let setup_code = detail["setup_code"].as_str().unwrap().to_string();
    assert!(detail["setup_uri"].as_str().unwrap().starts_with("X-HM://"));
    assert!(detail["port"].as_u64().unwrap() > 0);
    // Bridge + global switch from a fresh switches doc.
    assert_eq!(entry(&detail, "bridge")["aid"], json!(1));
    assert_eq!(entry(&detail, "global")["aid"], json!(2));
    let c0 = detail["config_number"].as_u64().unwrap();

    // Capabilities/status are public: real state, zero setup material.
    for uri in ["/api/v1/capabilities", "/api/v1/status"] {
        let (status, body) = call(app.clone(), "GET", uri, None, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        let hk = &body["homekit"];
        assert_eq!(hk["status"], json!("unpaired"), "{uri}: {hk}");
        assert_eq!(hk["available"], json!(true), "{uri}: {hk}");
        for key in ["setup_code", "setup_uri", "bridge_id", "setup_id"] {
            assert!(hk.get(key).is_none(), "{uri} leaks {key}: {hk}");
        }
        assert!(
            !body.to_string().contains(&setup_code),
            "{uri} leaks the setup code value"
        );
    }
    let (_, caps) = call(app.clone(), "GET", "/api/v1/capabilities", None, None).await;
    assert_eq!(caps["features"]["homekit_protocol"], json!(true));
    assert!(
        !caps["known_limitations"]
            .to_string()
            .contains("homekit_protocol_not_delivered"),
        "{caps}"
    );

    // Dynamic structure: create bumps c#, value flip does not,
    // rename bumps, hiding bumps and unpublishes.
    let (status, body) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/switches",
        Some(json!({"slug": "porch", "name": "Porch", "target_kind": "all", "enabled": true})),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, detail) = call(app.clone(), "GET", "/api/v1/controls/homekit", None, None).await;
    let porch_aid = entry(&detail, "porch")["aid"].as_u64().unwrap();
    assert!(porch_aid >= 100, "{detail}");
    assert_eq!(entry(&detail, "porch")["visible"], json!(true));
    let c1 = detail["config_number"].as_u64().unwrap();
    assert_eq!(c1, c0 + 1, "create must bump c# once: {detail}");

    let (status, _) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/switches/porch",
        Some(json!({"enabled": false})),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, detail) = call(app.clone(), "GET", "/api/v1/controls/homekit", None, None).await;
    assert_eq!(
        detail["config_number"].as_u64().unwrap(),
        c1,
        "value flip bumped c#"
    );
    assert_eq!(entry(&detail, "porch")["on"], json!(false));

    let (status, _) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/porch/rename",
        Some(json!({"name": "Porch Light"})),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, detail) = call(app.clone(), "GET", "/api/v1/controls/homekit", None, None).await;
    assert_eq!(
        detail["config_number"].as_u64().unwrap(),
        c1 + 1,
        "rename must bump c#"
    );
    assert_eq!(entry(&detail, "porch")["name"], json!("Porch Light"));

    let (status, _) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/porch/homekit-hidden",
        Some(json!({"hidden": true})),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, detail) = call(app.clone(), "GET", "/api/v1/controls/homekit", None, None).await;
    assert_eq!(
        detail["config_number"].as_u64().unwrap(),
        c1 + 2,
        "hide must bump c#"
    );
    assert_eq!(entry(&detail, "porch")["visible"], json!(false));
    assert_eq!(entry(&detail, "porch")["held_back"], json!("hidden"));

    // Deleting an already-unpublished row changes no published
    // structure: the delete double-notify must not bump c#.
    let (status, _) = call(app.clone(), "DELETE", "/api/v1/controls/porch", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let (_, detail) = call(app.clone(), "GET", "/api/v1/controls/homekit", None, None).await;
    assert_eq!(
        detail["config_number"].as_u64().unwrap(),
        c1 + 2,
        "hidden delete bumped c#"
    );
    assert!(
        detail["accessories"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["slug"] != json!("porch")),
        "{detail}"
    );

    // Forget/reset need explicit confirmation.
    for uri in [
        "/api/v1/controls/homekit/forget-pairings",
        "/api/v1/controls/homekit/reset-identity",
    ] {
        let (status, body) = call(app.clone(), "POST", uri, Some(json!({})), None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {body}");
        assert_eq!(body["code"], json!("confirmation_required"), "{body}");
    }
    let bridge_id = detail["bridge_id"].as_str().unwrap().to_string();
    let (status, body) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/homekit/forget-pairings",
        Some(json!({"confirm": true})),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pairings"], json!(0));
    assert_eq!(
        body["bridge_id"],
        json!(bridge_id),
        "forget must keep identity"
    );

    let (status, body) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/homekit/reset-identity",
        Some(json!({"confirm": true})),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_ne!(
        body["bridge_id"],
        json!(bridge_id),
        "reset must mint a new identity"
    );
    assert!(body["setup_code"].is_string());

    // With a console password set, the detail endpoint is gated
    // while capabilities stay public and PIN-free.
    let (status, body) = call(
        app.clone(),
        "POST",
        "/api/v1/auth/password",
        Some(json!({"new": "long-enough-1"})),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let token = body["token"].as_str().unwrap().to_string();
    let (status, _) = call(app.clone(), "GET", "/api/v1/controls/homekit", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/homekit/reset-identity",
        Some(json!({"confirm": true})),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = call(
        app.clone(),
        "GET",
        "/api/v1/controls/homekit",
        None,
        Some(&token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, caps) = call(app.clone(), "GET", "/api/v1/capabilities", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(caps["homekit"].get("setup_code").is_none(), "{caps}");

    engine.shutdown_homekit().await;
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mqtt_controls_off_homekit_still_syncs() {
    // Integration-audit pitfall 1: the HomeKit diff must not sit
    // behind the controls_mqtt_enabled gate.
    let dir = temp_dir("mqtt-off");
    std::fs::write(
        dir.join("config.yml"),
        "alerts:\n  controls:\n    mqtt_enabled: false\n",
    )
    .unwrap();
    let loaded = load(&dir);
    let engine = loaded.engine.clone();
    engine.start();
    let app = fnp_api::router(loaded.state);
    let detail = wait_detail(&app).await;
    let c0 = detail["config_number"].as_u64().unwrap();

    let (status, body) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/switches",
        Some(json!({"slug": "gate", "name": "Gate", "target_kind": "all", "enabled": false})),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, detail) = call(app.clone(), "GET", "/api/v1/controls/homekit", None, None).await;
    assert_eq!(entry(&detail, "gate")["visible"], json!(true), "{detail}");
    assert_eq!(detail["config_number"].as_u64().unwrap(), c0 + 1);

    engine.shutdown_homekit().await;
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn homekit_disabled_never_touches_pairing_dir() {
    // Absent dir stays absent.
    let dir = temp_dir("disabled-absent");
    std::fs::write(
        dir.join("config.yml"),
        "alerts:\n  controls:\n    homekit_enabled: false\n",
    )
    .unwrap();
    let loaded = load(&dir);
    let engine = loaded.engine.clone();
    engine.start();
    let app = fnp_api::router(loaded.state);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let (status, detail) = call(app.clone(), "GET", "/api/v1/controls/homekit", None, None).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["status"], json!("disabled"), "{detail}");
    assert_eq!(detail["enabled"], json!(false));
    assert!(detail["setup_code"].is_null(), "{detail}");
    assert!(
        !dir.join("homekit").exists(),
        "disabled bridge created homekit/"
    );
    let (_, caps) = call(app.clone(), "GET", "/api/v1/capabilities", None, None).await;
    assert_eq!(caps["homekit"]["status"], json!("disabled"), "{caps}");
    assert_eq!(caps["homekit"]["enabled"], json!(false));
    engine.shutdown_homekit().await;
    std::fs::remove_dir_all(&dir).ok();

    // Existing pairing data is byte-identical afterwards.
    let dir = temp_dir("disabled-existing");
    std::fs::write(
        dir.join("config.yml"),
        "alerts:\n  controls:\n    homekit_enabled: false\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("homekit")).unwrap();
    std::fs::write(dir.join("homekit/identity.json"), "{\"sentinel\":true}").unwrap();
    let loaded = load(&dir);
    let engine = loaded.engine.clone();
    engine.start();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(
        std::fs::read_to_string(dir.join("homekit/identity.json")).unwrap(),
        "{\"sentinel\":true}"
    );
    let names: Vec<String> = std::fs::read_dir(dir.join("homekit"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        vec!["identity.json".to_string()],
        "disabled bridge wrote files"
    );
    engine.shutdown_homekit().await;
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bridge_start_failure_degrades_to_error_status_not_dead_engine() {
    let dir = temp_dir("broken");
    // homekit/ as a regular file: the store cannot open.
    std::fs::write(dir.join("homekit"), "not a directory").unwrap();
    let loaded = load(&dir);
    let engine = loaded.engine.clone();
    engine.start();
    let app = fnp_api::router(loaded.state);

    let mut detail = Json::Null;
    for _ in 0..100 {
        let (_, body) = call(app.clone(), "GET", "/api/v1/controls/homekit", None, None).await;
        if body["status"] == json!("error") {
            detail = body;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(detail["status"], json!("error"), "{detail}");
    assert!(detail["error"].is_string(), "{detail}");
    assert!(detail["setup_code"].is_null(), "{detail}");

    // Engine and console keep serving.
    for uri in [
        "/api/v1/status",
        "/api/v1/capabilities",
        "/api/v1/cameras",
        "/api/v1/controls",
    ] {
        let (status, body) = call(app.clone(), "GET", uri, None, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    }
    let (_, caps) = call(app.clone(), "GET", "/api/v1/capabilities", None, None).await;
    assert_eq!(caps["homekit"]["status"], json!("error"), "{caps}");
    assert!(caps["homekit"].get("setup_code").is_none());
    // Public error is status-level only: no local paths or store
    // file names leak to unauthenticated callers (P2-3); the
    // authenticated detail keeps the specifics.
    let public_error = caps["homekit"]["error"].as_str().unwrap_or_default();
    assert!(
        !public_error.contains(&dir.display().to_string()),
        "public error leaks path: {public_error}"
    );
    assert!(detail["error"].as_str().unwrap_or_default().len() > public_error.len());

    engine.shutdown_homekit().await;
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bridge_start_failure_reset_identity_recovers_offline() {
    // P1-3: truncated keypair refuses startup; the console reset
    // action must work in that error state and bring the bridge
    // back with a fresh identity (no SSH file surgery).
    let dir = temp_dir("broken-reset");
    std::fs::create_dir_all(dir.join("homekit")).unwrap();
    std::fs::write(dir.join("homekit/uuid"), "AA:BB:CC:DD:EE:FF").unwrap();
    std::fs::write(dir.join("homekit/keypair"), "{\"Public\":\"x\"}").unwrap();
    let loaded = load(&dir);
    let engine = loaded.engine.clone();
    engine.start();
    let app = fnp_api::router(loaded.state);

    let mut detail = Json::Null;
    for _ in 0..100 {
        let (_, body) = call(app.clone(), "GET", "/api/v1/controls/homekit", None, None).await;
        if body["status"] == json!("error") {
            detail = body;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(detail["status"], json!("error"), "{detail}");
    assert!(detail["setup_code"].is_null(), "{detail}");

    let (status, body) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/homekit/reset-identity",
        Some(json!({"confirm": true})),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "offline reset rejected: {body}");

    let detail = wait_detail(&app).await;
    assert_eq!(detail["status"], json!("unpaired"), "{detail}");
    assert_eq!(detail["pairings"], json!(0));
    assert_ne!(
        detail["bridge_id"],
        json!("AA:BB:CC:DD:EE:FF"),
        "identity was not regenerated"
    );
    engine.shutdown_homekit().await;
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disabled_forget_and_reset_work_offline() {
    // P1-3 disabled leg: explicit forget/reset act on the store
    // even while the fuse is off; passive reconcile still never
    // touches it (covered by the sentinel test above).
    let dir = temp_dir("disabled-recovery");
    std::fs::write(
        dir.join("config.yml"),
        "alerts:\n  controls:\n    homekit_enabled: false\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("homekit")).unwrap();
    std::fs::write(
        dir.join("homekit/identity.json"),
        "{\"pin\":\"31415926\",\"setup_id\":\"AB12\"}",
    )
    .unwrap();
    std::fs::write(
        dir.join("homekit/61646d696e.pairing"),
        "{\"Name\":\"admin\"}",
    )
    .unwrap();
    let loaded = load(&dir);
    let engine = loaded.engine.clone();
    engine.start();
    let app = fnp_api::router(loaded.state);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    let (status, body) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/homekit/forget-pairings",
        Some(json!({"confirm": true})),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "disabled forget rejected: {body}");
    assert_eq!(body["status"], json!("disabled"), "{body}");
    assert!(
        !dir.join("homekit/61646d696e.pairing").exists(),
        "pairing not forgotten"
    );
    assert!(
        dir.join("homekit/identity.json").exists(),
        "forget must keep identity"
    );

    let (status, body) = call(
        app.clone(),
        "POST",
        "/api/v1/controls/homekit/reset-identity",
        Some(json!({"confirm": true})),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "disabled reset rejected: {body}");
    assert_eq!(body["status"], json!("disabled"), "{body}");
    let identity = std::fs::read_to_string(dir.join("homekit/identity.json")).unwrap();
    assert!(
        !identity.contains("31415926"),
        "identity not regenerated: {identity}"
    );
    assert!(dir.join("homekit/uuid").exists());
    assert!(dir.join("homekit/keypair").exists());
    engine.shutdown_homekit().await;
    std::fs::remove_dir_all(&dir).ok();
}
