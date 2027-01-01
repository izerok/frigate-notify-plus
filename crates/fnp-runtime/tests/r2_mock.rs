//! R2 mock integration: 7/7 channels, connection six pitfalls,
//! MQTT -> judgement -> channel full chain, summary, records,
//! thumbnail, server-side reconcile. Uses the vendored Python
//! mocks (fixtures/connect-test) on their fixed ports; one test
//! function so ports never collide.

use serde_json::{Map, Value as Json, json};
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

fn fixture(rel: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(rel)
}

fn wait_port(port: u16) {
    for _ in 0..100 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("port {port} never came up");
}

fn control(cmd: &str) -> Json {
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", 11884)).unwrap();
    stream.write_all(format!("{cmd}\n").as_bytes()).unwrap();
    let mut buf = String::new();
    let mut byte = [0u8; 1];
    loop {
        let n = stream.read(&mut byte).unwrap();
        if n == 0 || byte[0] == b'\n' {
            break;
        }
        buf.push(byte[0] as char);
    }
    serde_json::from_str(&buf).unwrap_or(Json::Null)
}

fn profile(provider: &str, fields: Json) -> fnp_channels::Profile {
    let fields: Map<String, Json> = fields.as_object().cloned().unwrap_or_default();
    fnp_channels::Profile {
        provider: provider.to_string(),
        index: 0,
        enabled: true,
        fields,
    }
}

fn message() -> fnp_channels::Message {
    fnp_channels::Message {
        title: "front_door · person".into(),
        body: "front_door detected person".into(),
        snapshot: Some(vec![0xff, 0xd8, 0xff, 0xd9]),
        snapshot_url: Some("http://127.0.0.1:15000/api/events/ev1/snapshot.jpg".into()),
        link_url: "http://127.0.0.1:15000/review?id=r1".into(),
        review_id: "r1".into(),
        event_id: "ev1".into(),
        camera: "front_door".into(),
        labels: vec!["person".into()],
        is_test: false,
        template_context: None,
        general_title: String::new(),
        language: "zh".into(),
        attach_snapshot: true,
        priority: None,
        webhook_extra: Map::new(),
    }
}

struct Children(Vec<Child>);
impl Drop for Children {
    fn drop(&mut self) {
        for child in &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r2_mock_full_chain() {
    // Pitfall 3 setup: poisoned env proxy must never be inherited.
    // SAFETY: set before any client is built in this test process.
    unsafe {
        std::env::set_var("HTTP_PROXY", "http://127.0.0.1:9");
        std::env::set_var("http_proxy", "http://127.0.0.1:9");
        std::env::set_var("HTTPS_PROXY", "http://127.0.0.1:9");
    }

    // Spawn with retry: mock sockets lack SO_REUSEADDR, a fast
    // rerun can hit TIME_WAIT bind failures.
    let mut children = Vec::new();
    for attempt in 0..10 {
        children.clear();
        let mocks = Command::new("python3")
            .arg(fixture("connect-test/mocks.py"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn mocks.py");
        let broker = Command::new("python3")
            .arg(fixture("connect-test/mini_broker.py"))
            .arg("11883")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn mini_broker.py");
        children.push(mocks);
        children.push(broker);
        std::thread::sleep(Duration::from_millis(800));
        let alive = children
            .iter_mut()
            .all(|c| matches!(c.try_wait(), Ok(None)));
        if alive {
            break;
        }
        for child in &mut children {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert!(attempt < 9, "mocks failed to start after retries");
        std::thread::sleep(Duration::from_secs(3));
    }
    let _children = Children(children);
    for port in [15000, 18080, 18081, 12525, 11883, 11884] {
        wait_port(port);
    }

    // ---- 7/7 channels send with snapshot (mock) ----
    let opts = fnp_channels::SendOptions {
        telegram_api_base: "http://127.0.0.1:18080".into(),
        ..Default::default()
    };
    let cases: Vec<(&str, Json)> = vec![
        ("telegram", json!({"token": "goodtoken", "chatid": 123})),
        (
            "bark",
            json!({"server": "http://127.0.0.1:18080/bark", "device_key": "goodkey"}),
        ),
        (
            "ntfy",
            json!({"server": "http://127.0.0.1:18080/ntfy", "topic": "alerts"}),
        ),
        (
            "gotify",
            json!({"server": "http://127.0.0.1:18080/gotify", "token": "goodkey"}),
        ),
        (
            "discord",
            json!({"webhook": "http://127.0.0.1:18080/discord/api/webhooks/111/goodtoken"}),
        ),
        (
            "webhook",
            json!({"server": "http://127.0.0.1:18080/webhook"}),
        ),
        (
            "smtp",
            json!({
                "server": "127.0.0.1", "port": 12525, "tls": false,
                "from": "notify@example.com", "recipient": "user@example.com",
                "user": "good", "password": "secret", "authtype": "plain"
            }),
        ),
    ];
    for (provider, fields) in &cases {
        let outcome =
            fnp_channels::send(&profile(provider, fields.clone()), &message(), &opts).await;
        assert_eq!(
            format!("{:?}", outcome.status),
            "Sent",
            "{provider} failed: {:?}",
            outcome.failure
        );
    }
    // Unsupported channel: explicit, never fake-sent.
    let outcome = fnp_channels::send(&profile("pushover", json!({})), &message(), &opts).await;
    assert_eq!(format!("{:?}", outcome.status), "UnsupportedM1");
    assert!(outcome.detail.contains("未发送"));

    // Auth failure stops retry even with delivery_retry on.
    let retry_opts = fnp_channels::SendOptions {
        delivery_retry_enabled: true,
        max_attempts: 4,
        backoff_base: Duration::from_millis(10),
        telegram_api_base: "http://127.0.0.1:18080".into(),
        ..Default::default()
    };
    let outcome = fnp_channels::send(
        &profile("telegram", json!({"token": "BADTOKEN", "chatid": 123})),
        &message(),
        &retry_opts,
    )
    .await;
    assert_eq!(format!("{:?}", outcome.status), "Failed");
    assert_eq!(outcome.attempts, 1, "auth must stop retry");
    assert!(!outcome.failure.unwrap().retryable);

    // 429 in-request retry.
    let outcome = fnp_channels::send(
        &profile(
            "webhook",
            json!({"server": "http://127.0.0.1:18080/webhook?fault=429"}),
        ),
        &message(),
        &retry_opts,
    )
    .await;
    assert_eq!(outcome.attempts, 4, "429 retries in-request");
    let failure = outcome.failure.unwrap();
    assert!(failure.retryable && failure.http_status == Some(429));

    // SMTP 535 auth / 550 provider.
    let outcome = fnp_channels::send(
        &profile(
            "smtp",
            json!({
                "server": "127.0.0.1", "port": 12525, "tls": false,
                "from": "notify@example.com", "recipient": "user@example.com",
                "user": "bad", "password": "secret", "authtype": "plain"
            }),
        ),
        &message(),
        &opts,
    )
    .await;
    let failure = outcome.failure.expect("smtp bad auth fails");
    assert_eq!(failure.code, "smtp_535");
    assert!(!failure.retryable);
    let outcome = fnp_channels::send(
        &profile(
            "smtp",
            json!({
                "server": "127.0.0.1", "port": 12525, "tls": false,
                "from": "notify@example.com", "recipient": "nobody@example.com",
                "user": "good", "password": "secret", "authtype": "plain"
            }),
        ),
        &message(),
        &opts,
    )
    .await;
    assert_eq!(outcome.failure.unwrap().code, "smtp_550");

    // ---- Frigate API + probe + late snapshot ----
    let frigate_cfg = fnp_frigate::FrigateConfig {
        server: "http://127.0.0.1:15000".into(),
        ..Default::default()
    };
    let client = fnp_frigate::FrigateClient::new(frigate_cfg.clone()).unwrap();
    assert_eq!(client.version().await.unwrap(), "0.18.2-mock");
    let (cameras, hint) = client.cameras_and_hint().await.unwrap();
    assert_eq!(cameras.len(), 2);
    assert_eq!(hint.unwrap().host, "mosquitto");
    let snap = client
        .snapshot("late1", "", 5, Duration::from_millis(50))
        .await
        .unwrap();
    assert!(!snap.is_empty(), "late-ready snapshot eventually loads");
    assert!(
        client
            .snapshot("missing", "", 1, Duration::from_millis(10))
            .await
            .is_err()
    );

    // Probe: hint trial fails (mosquitto unresolvable) -> human form.
    let result = fnp_frigate::probe(frigate_cfg.clone(), &[], |host, port| async move {
        fnp_frigate::mqtt::trial_connect(&host, port, "", "", Duration::from_secs(3)).await
    })
    .await;
    assert!(result.reachable);
    assert!(result.human_form_needed);
    assert!(result.fill.is_empty());
    // Probe fill-only-missing with a successful trial.
    let result = fnp_frigate::probe(
        frigate_cfg.clone(),
        &["frigate.mqtt.server".to_string()],
        |_host, _port| async { Ok(()) },
    )
    .await;
    assert!(!result.human_form_needed);
    assert!(
        !result.fill.contains_key("frigate.mqtt.server"),
        "existing key must not be overwritten: {:?}",
        result.fill
    );
    assert!(result.message.contains("缺失") || result.message.contains("自动"));

    // ---- MQTT six pitfalls (adapter level) ----
    let (tx, mut rx) = tokio::sync::mpsc::channel::<fnp_frigate::mqtt::MqttEvent>(64);
    let mqtt_cfg = fnp_frigate::mqtt::MqttConfig {
        host: "127.0.0.1".into(),
        port: 11883,
        client_id: "r2-test-adapter".into(),
        keepalive_secs: 3,
        ..Default::default()
    };
    let handle = fnp_frigate::mqtt::spawn(
        mqtt_cfg,
        vec![("frigate-notify-plus/available".into(), b"online".to_vec())],
        tx,
    );
    // Wait connected.
    let mut connected = false;
    for _ in 0..50 {
        if let Ok(event) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
            if matches!(event, Some(fnp_frigate::mqtt::MqttEvent::Connected { .. })) {
                connected = true;
                break;
            }
        }
    }
    assert!(connected, "adapter connects");
    // Pitfall 1: >10KiB review payload is received (1MiB cap).
    let pad = "x".repeat(20_000);
    let big_review = format!(
        r#"{{"type":"new","after":{{"id":"big1","camera":"front_door","severity":"alert","start_time":1700000000,"data":{{"objects":["person"],"detections":["ev1"],"zones":[],"pad":"{pad}"}}}}}}"#
    );
    control(&format!("publish frigate/reviews {big_review}"));
    let mut got_big = false;
    for _ in 0..50 {
        if let Ok(Some(fnp_frigate::mqtt::MqttEvent::Message { topic, payload })) =
            tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
        {
            if topic == "frigate/reviews" && payload.len() > 10_000 {
                got_big = true;
                break;
            }
        }
    }
    assert!(got_big, "20KiB review received (max packet 1MiB)");
    // Pitfall 2: drop -> reconnect -> resubscribe -> receive again;
    // retained available republished.
    control("drop r2-test-adapter");
    let mut reconnected = false;
    for _ in 0..100 {
        if let Ok(Some(fnp_frigate::mqtt::MqttEvent::Connected { reconnects })) =
            tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
        {
            if reconnects >= 1 {
                reconnected = true;
                break;
            }
        }
    }
    assert!(reconnected, "adapter reconnects after drop");
    tokio::time::sleep(Duration::from_millis(300)).await;
    control(
        "publish frigate/reviews {\"type\":\"new\",\"after\":{\"id\":\"r-after\",\"camera\":\"front_door\",\"severity\":\"alert\",\"start_time\":1700000000,\"data\":{\"objects\":[\"person\"],\"detections\":[\"ev1\"],\"zones\":[]}}}",
    );
    let mut got_after = false;
    for _ in 0..50 {
        if let Ok(Some(fnp_frigate::mqtt::MqttEvent::Message { payload, .. })) =
            tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
        {
            if String::from_utf8_lossy(&payload).contains("r-after") {
                got_after = true;
                break;
            }
        }
    }
    assert!(got_after, "resubscribed after ConnAck");
    let stats = control("stats");
    assert!(
        stats["retained"]
            .as_array()
            .map(|a| a.iter().any(|v| v == "frigate-notify-plus/available"))
            .unwrap_or(false),
        "retained available present: {stats}"
    );
    handle.abort();

    // Pitfall 6: auth rc4 stops retry.
    let before = control("stats")["auth_fail"].as_u64().unwrap_or(0);
    let (tx2, mut rx2) = tokio::sync::mpsc::channel::<fnp_frigate::mqtt::MqttEvent>(16);
    let bad_cfg = fnp_frigate::mqtt::MqttConfig {
        host: "127.0.0.1".into(),
        port: 11883,
        client_id: "r2-test-bad".into(),
        username: "frigate".into(),
        password: "wrong".into(),
        keepalive_secs: 3,
        ..Default::default()
    };
    let bad_handle = fnp_frigate::mqtt::spawn(bad_cfg, vec![], tx2);
    let mut auth_failed = false;
    for _ in 0..50 {
        if let Ok(Some(fnp_frigate::mqtt::MqttEvent::AuthFailed { .. })) =
            tokio::time::timeout(Duration::from_millis(200), rx2.recv()).await
        {
            auth_failed = true;
            break;
        }
    }
    assert!(auth_failed, "auth failure surfaced");
    tokio::time::sleep(Duration::from_secs(3)).await;
    let after = control("stats")["auth_fail"].as_u64().unwrap_or(0);
    assert_eq!(after, before + 1, "auth failure must not retry-loop");
    bad_handle.abort();

    // ---- Engine full chain ----
    let dir = std::env::temp_dir().join(format!("fnp-r2-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.yml"),
        r#"
frigate:
  server: http://127.0.0.1:15000
  mqtt:
    enabled: true
    server: 127.0.0.1
    port: 11883
    clientid: r2-engine
    topic_prefix: frigate
alerts:
  general:
    language: zh
    attach_snapshot: true
    max_snap_retry: 5
    scheduled_summaries:
      - id: daily
        enabled: true
        times: ["23:59"]
        repeat: {type: daily}
        content: {counts: true, snapshots: false, heartbeat: true}
        targets: []
  labels:
    block: [cat]
  webhook:
    - enabled: true
      server: http://127.0.0.1:18080/webhook
"#,
    )
    .unwrap();
    let loaded = fnp_runtime::load(&fnp_runtime::RuntimeOptions {
        data_dir: Some(dir.clone()),
        config_file: None,
        port: Some(18099),
    })
    .unwrap();
    *loaded.engine.snapshot_retry_interval.lock().unwrap() = Duration::from_millis(50);
    loaded.engine.start();
    // Wait MQTT connected via status.
    let mut engine_connected = false;
    for _ in 0..50 {
        let status = loaded.engine.status().await.unwrap();
        if status["connection"]["mqtt"]["state"] == json!("connected") {
            engine_connected = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(engine_connected, "engine MQTT connected");
    tokio::time::sleep(Duration::from_millis(300)).await;

    control(
        "publish frigate/reviews {\"type\":\"new\",\"after\":{\"id\":\"rev-person\",\"camera\":\"front_door\",\"severity\":\"alert\",\"start_time\":1700000000,\"data\":{\"objects\":[\"person\"],\"detections\":[\"late9\"],\"zones\":[]}}}",
    );
    control(
        "publish frigate/reviews {\"type\":\"new\",\"after\":{\"id\":\"rev-cat\",\"camera\":\"front_door\",\"severity\":\"alert\",\"start_time\":1700000000,\"data\":{\"objects\":[\"cat\"],\"detections\":[\"ev2\"],\"zones\":[]}}}",
    );
    let mut sent = false;
    let mut suppressed = false;
    for _ in 0..75 {
        let records = loaded
            .engine
            .records(json!({"kind": "alert", "limit": 10}))
            .await
            .unwrap();
        for record in records["records"].as_array().unwrap() {
            if record["review_id"] == json!("rev-person") && record["decision"] == json!("sent") {
                sent = true;
            }
            if record["review_id"] == json!("rev-cat")
                && record["decision"] == json!("suppressed")
                && record["reason_code"] == json!("label_blocked")
            {
                suppressed = true;
                assert_eq!(record["why_not_pushed"]["source"], json!("advanced_rule"));
            }
        }
        if sent && suppressed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(sent, "person review sent through webhook");
    assert!(suppressed, "cat review suppressed with reason+gates");

    // Summary manual run counts raw events incl. blocked (2).
    let summary = loaded.engine.run_summary("daily".into()).await.unwrap();
    assert_eq!(summary["status"], json!("sent"));
    assert_eq!(summary["total_events"], json!(2));

    // Recent + thumbnail (real snapshot proxy).
    let recent = loaded.engine.recent(10).await.unwrap();
    let person = recent["recent"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["review_id"] == json!("rev-person"))
        .expect("person in recent")
        .clone();
    let (ctype, bytes) = loaded
        .engine
        .thumbnail(person["id"].as_str().unwrap().to_string())
        .await
        .unwrap();
    assert_eq!(ctype, "image/jpeg");
    assert!(!bytes.is_empty());

    // Server-side reconcile creates both camera switches.
    let reconciled = loaded.engine.reconcile_cameras().await.unwrap();
    assert_eq!(reconciled["source"], json!("frigate"));
    let created = reconciled["created"].as_array().unwrap();
    assert_eq!(created.len(), 2, "created: {created:?}");

    // Ledger file landed with gates + ParentID-compatible rows.
    let ledger_text = std::fs::read_to_string(dir.join("history.jsonl")).unwrap();
    assert!(ledger_text.contains("\"kind\":\"alert\""));
    assert!(ledger_text.contains("\"gates\""));
    assert!(ledger_text.contains("\"kind\":\"summary\""));
    assert!(ledger_text.contains("\"kind\":\"system\""));

    let _ = std::fs::remove_dir_all(&dir);
}

use fnp_api::Services as _;
