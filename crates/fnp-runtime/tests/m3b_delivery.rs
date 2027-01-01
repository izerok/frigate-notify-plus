//! M3-B fault injection: redelivery queue / standby reroute /
//! MQTT backfill / disconnect alerts / external heartbeat against
//! a scripted in-process HTTP mock (5xx, 429+Retry-After, connect
//! refused). No real Frigate/broker/channel is touched.

use serde_json::{Value as Json, json};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

type Routes = HashMap<String, VecDeque<(u16, String, String)>>;

#[derive(Clone)]
struct Script {
    // path prefix -> queued (status, extra headers, body)
    routes: Arc<Mutex<Routes>>,
    hits: Arc<Mutex<Vec<String>>>,
}

impl Script {
    fn new() -> Self {
        Self {
            routes: Arc::new(Mutex::new(HashMap::new())),
            hits: Arc::new(Mutex::new(Vec::new())),
        }
    }
    fn push(&self, path: &str, status: u16, body: &str) {
        self.push_headers(path, status, "", body);
    }
    fn push_headers(&self, path: &str, status: u16, headers: &str, body: &str) {
        self.routes
            .lock()
            .unwrap()
            .entry(path.to_string())
            .or_default()
            .push_back((status, headers.to_string(), body.to_string()));
    }
    fn hits(&self, prefix: &str) -> usize {
        self.hits
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.starts_with(prefix))
            .count()
    }
}

async fn spawn_mock(script: Script) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let script = script.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                // Read head, then body per content-length.
                let head_end;
                loop {
                    let n = socket.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        head_end = pos + 4;
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let path = head
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .split('?')
                    .next()
                    .unwrap_or("/")
                    .to_string();
                let content_length: usize = head
                    .lines()
                    .find_map(|l| {
                        l.to_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|v| v.trim().parse().ok())
                    })
                    .unwrap_or(0);
                while buf.len() < head_end + content_length {
                    let n = socket.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                script.hits.lock().unwrap().push(path.clone());
                let (status, headers, body) = {
                    let mut routes = script.routes.lock().unwrap();
                    let key = routes
                        .keys()
                        .filter(|k| path.starts_with(k.as_str()))
                        .max_by_key(|k| k.len())
                        .cloned();
                    match key.and_then(|k| routes.get_mut(&k).and_then(|q| q.pop_front())) {
                        Some(resp) => resp,
                        None => (200, String::new(), "{}".to_string()),
                    }
                };
                let reason = match status {
                    200 => "OK",
                    404 => "Not Found",
                    429 => "Too Many Requests",
                    500 => "Internal Server Error",
                    503 => "Service Unavailable",
                    _ => "Status",
                };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n{headers}\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    format!("http://{addr}")
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("fnp-m3b-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn mk_engine(dir: &std::path::Path, yaml: &str) -> Arc<fnp_runtime::Engine> {
    let config = Arc::new(Mutex::new(
        fnp_config::ConfigDoc::load_str(yaml, &[]).unwrap(),
    ));
    let switches = Arc::new(Mutex::new(fnp_store::SwitchesDoc::fresh()));
    fnp_runtime::Engine::new(config, switches, dir.to_path_buf(), "advanced").unwrap()
}

fn review(id: &str, camera: &str) -> fnp_core::judge::ReviewEvent {
    fnp_core::judge::ReviewEvent {
        review_id: id.into(),
        camera: camera.into(),
        severity: "alert".into(),
        message_type: "new".into(),
        detections: vec![fnp_core::judge::Detection {
            id: format!("ev-{id}"),
            label: "person".into(),
            score: Some(0.95),
            has_snapshot: true,
            media_known: true,
            ..Default::default()
        }],
        zones: vec![],
        audio: vec![],
        start_time: now() as f64,
        end_time: None,
        thumb_path: String::new(),
        genai: None,
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn ledger_rows(engine: &fnp_runtime::Engine) -> Vec<Json> {
    engine.ledger.lock().unwrap().entries().to_vec()
}

fn rows_of_kind<'a>(rows: &'a [Json], kind: &str) -> Vec<&'a Json> {
    rows.iter()
        .filter(|r| r.get("kind").and_then(|v| v.as_str()) == Some(kind))
        .collect()
}

async fn wait_until<F: Fn() -> bool>(what: &str, check: F) {
    for _ in 0..100 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for {what}");
}

fn base_yaml(mock: &str, extra_alerts: &str, channels: &str) -> String {
    format!(
        r#"
frigate:
  server: {mock}
  mqtt:
    enabled: false
alerts:
  general:
    language: zh
    attach_snapshot: false
    cooldown: 0
    visit_merge: "off"
{extra_alerts}
{channels}
"#
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queue_5xx_retry_now_and_redelivered_ledger() {
    let script = Script::new();
    let mock = spawn_mock(script.clone()).await;
    script.push("/webhook", 500, "{}");
    script.push("/webhook", 200, "{}");
    let dir = temp_dir("queue5xx");
    let yaml = base_yaml(
        &mock,
        "    delivery_retry: {enabled: true, max_age_hours: 6, max_entries: 100}",
        &format!("  webhook:\n    - enabled: true\n      server: {mock}/webhook"),
    );
    let engine = mk_engine(&dir, &yaml);
    engine.handle_review(review("r1", "front")).await;
    // Failed transiently -> queued, marked in the ledger row.
    let snap = engine.delivery_queue_snapshot();
    assert_eq!(snap["delivery_queue"]["pending"], json!(1), "{snap}");
    assert_eq!(snap["delivery_queue"]["enabled"], json!(true));
    let entry_id = snap["delivery_queue"]["entries"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let rows = ledger_rows(&engine);
    let alert = rows_of_kind(&rows, "alert")[0].clone();
    assert_eq!(alert["decision"], json!("failed"));
    assert_eq!(alert["deliveries"][0]["queued"], json!(true));
    assert!(alert["deliveries"][0]["next_attempt_at"].as_i64().unwrap() > now());
    // Queue file persisted 0600.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("delivery_queue.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // Retry now -> worker redelivers (mock now 200), queue drains,
    // redelivery ledger row chains to the alert row.
    engine.start();
    engine.delivery_queue_retry(&entry_id).unwrap();
    wait_until("queue drained", || {
        engine.delivery_queue_snapshot()["delivery_queue"]["pending"] == json!(0)
    })
    .await;
    let rows = ledger_rows(&engine);
    let redelivered = rows_of_kind(&rows, "redelivery");
    assert_eq!(redelivered.len(), 1, "{rows:?}");
    assert_eq!(redelivered[0]["decision"], json!("sent"));
    assert_eq!(
        redelivered[0]["parent_id"].as_str(),
        alert["id"].as_str(),
        "parent chain"
    );
    assert_eq!(
        script.hits("/webhook"),
        2,
        "one failure + one redelivery, no storm"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queue_429_retry_after_and_connect_refused() {
    let script = Script::new();
    let mock = spawn_mock(script.clone()).await;
    // 425 is queue-retryable but not in-request retryable, so the
    // Retry-After lands directly in the queue backoff.
    script.push_headers("/webhook", 425, "retry-after: 300\r\n", "{}");
    let dir = temp_dir("queue429");
    let yaml = base_yaml(
        &mock,
        "    delivery_retry: {enabled: true}",
        &format!("  webhook:\n    - enabled: true\n      server: {mock}/webhook"),
    );
    let engine = mk_engine(&dir, &yaml);
    let before = now();
    engine.handle_review(review("r429", "front")).await;
    let snap = engine.delivery_queue_snapshot();
    assert_eq!(snap["delivery_queue"]["pending"], json!(1), "{snap}");
    let next_at = snap["delivery_queue"]["entries"][0]["next_attempt_at"]
        .as_i64()
        .unwrap();
    // Retry-After 300 wins over the 30s base backoff (±20% jitter).
    assert!(next_at - before >= 200, "next_at-now={}", next_at - before);
    assert_eq!(
        snap["delivery_queue"]["entries"][0]["last_http_status"],
        json!(425)
    );
    // Cancel records manual_cancelled, never silent.
    let id = snap["delivery_queue"]["entries"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    engine.delivery_queue_cancel(&id).unwrap();
    let rows = ledger_rows(&engine);
    let redelivered = rows_of_kind(&rows, "redelivery");
    assert_eq!(redelivered.len(), 1);
    assert_eq!(redelivered[0]["reason_code"], json!("manual_cancelled"));

    // Connect refused (network class) also queues.
    let dir2 = temp_dir("queue-refused");
    let yaml = base_yaml(
        &mock,
        "    delivery_retry: {enabled: true}",
        "  webhook:\n    - enabled: true\n      server: http://127.0.0.1:9/webhook",
    );
    let engine2 = mk_engine(&dir2, &yaml);
    engine2.handle_review(review("rnet", "front")).await;
    let snap = engine2.delivery_queue_snapshot();
    assert_eq!(snap["delivery_queue"]["pending"], json!(1), "{snap}");
    assert_eq!(
        snap["delivery_queue"]["entries"][0]["last_category"],
        json!("network")
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&dir2).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fallback_reroute_rescues_and_is_not_queued() {
    let script = Script::new();
    let mock = spawn_mock(script.clone()).await;
    script.push("/webhook", 500, "{}");
    script.push("/bark", 200, r#"{"code":200,"message":"success"}"#);
    let dir = temp_dir("fallback");
    let yaml = base_yaml(
        &mock,
        "    delivery_retry: {enabled: true}",
        &format!(
            "  webhook:\n    - enabled: true\n      server: {mock}/webhook\n      fallback: {{provider: bark, index: 0}}\n  bark:\n    - enabled: false\n      server: {mock}/bark\n      device_key: goodkey"
        ),
    );
    let engine = mk_engine(&dir, &yaml);
    engine.handle_review(review("rfb", "front")).await;
    let rows = ledger_rows(&engine);
    let alert = rows_of_kind(&rows, "alert")[0].clone();
    assert_eq!(alert["decision"], json!("partial"), "{alert}");
    let deliveries = alert["deliveries"].as_array().unwrap();
    let standby = deliveries
        .iter()
        .find(|d| d["provider"] == json!("bark"))
        .expect("standby delivery recorded");
    assert_eq!(standby["status"], json!("sent"));
    assert_eq!(standby["fallback"], json!(true));
    assert_eq!(standby["fallback_from"], json!("webhook#0"));
    assert_eq!(standby["fallback_reason"], json!("http_500"));
    // Rescued primary is not queued: user already got the alert.
    assert_eq!(
        engine.delivery_queue_snapshot()["delivery_queue"]["pending"],
        json!(0)
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fallback_duplicate_and_missing_recorded() {
    let script = Script::new();
    let mock = spawn_mock(script.clone()).await;
    script.push("/webhook", 500, "{}");
    script.push("/webhook", 500, "{}");
    let dir = temp_dir("fallback-dup");
    // Both primaries fail; both name webhook#1 (already attempted)
    // as standby -> fallback_duplicate rows, no extra sends.
    let yaml = base_yaml(
        &mock,
        "",
        &format!(
            "  webhook:\n    - enabled: true\n      server: {mock}/webhook\n      fallback: {{provider: webhook, index: 1}}\n    - enabled: true\n      server: {mock}/webhook\n      fallback: {{provider: webhook, index: 1}}"
        ),
    );
    let engine = mk_engine(&dir, &yaml);
    engine.handle_review(review("rdup", "front")).await;
    let rows = ledger_rows(&engine);
    let alert = rows_of_kind(&rows, "alert")[0].clone();
    let dups: Vec<&Json> = alert["deliveries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["detail"] == json!("fallback_duplicate"))
        .collect();
    assert_eq!(dups.len(), 2, "{alert}");
    assert_eq!(script.hits("/webhook"), 2, "no duplicate standby sends");

    // Missing standby profile -> fallback_missing row.
    let script2 = Script::new();
    let mock2 = spawn_mock(script2.clone()).await;
    script2.push("/webhook", 500, "{}");
    let dir2 = temp_dir("fallback-missing");
    let yaml = base_yaml(
        &mock2,
        "",
        &format!(
            "  webhook:\n    - enabled: true\n      server: {mock2}/webhook\n      fallback: {{provider: ntfy, index: 9}}"
        ),
    );
    let engine2 = mk_engine(&dir2, &yaml);
    engine2.handle_review(review("rmiss", "front")).await;
    let rows = ledger_rows(&engine2);
    let alert = rows_of_kind(&rows, "alert")[0].clone();
    assert!(
        alert["deliveries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["detail"] == json!("fallback_missing")
                && d["fallback_from"] == json!("webhook#0")),
        "{alert}"
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&dir2).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queue_overflow_evicts_with_ledger_and_restart_recovers() {
    let script = Script::new();
    let mock = spawn_mock(script.clone()).await;
    for _ in 0..3 {
        script.push("/webhook", 500, "{}");
    }
    let dir = temp_dir("overflow");
    let yaml = base_yaml(
        &mock,
        "    delivery_retry: {enabled: true, max_entries: 2}",
        &format!("  webhook:\n    - enabled: true\n      server: {mock}/webhook"),
    );
    {
        let engine = mk_engine(&dir, &yaml);
        for id in ["o1", "o2", "o3"] {
            engine.handle_review(review(id, "front")).await;
        }
        assert_eq!(
            engine.delivery_queue_snapshot()["delivery_queue"]["pending"],
            json!(2),
            "cap holds under storm"
        );
        assert_eq!(script.hits("/webhook"), 3, "no amplification");
        let rows = ledger_rows(&engine);
        let dropped: Vec<&Json> = rows_of_kind(&rows, "redelivery")
            .into_iter()
            .filter(|r| r["reason_code"] == json!("queue_full"))
            .collect();
        assert_eq!(dropped.len(), 1, "evicted entry ledger-recorded: {rows:?}");
    }
    // Restart: queued entries recover from disk and redeliver.
    script.push("/webhook", 200, "{}");
    script.push("/webhook", 200, "{}");
    let engine = mk_engine(&dir, &yaml);
    assert_eq!(
        engine.delivery_queue_snapshot()["delivery_queue"]["pending"],
        json!(2)
    );
    engine.start();
    let ids: Vec<String> = engine.delivery_queue_snapshot()["delivery_queue"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap().to_string())
        .collect();
    for id in &ids {
        engine.delivery_queue_retry(id).unwrap();
    }
    wait_until("restart queue drained", || {
        engine.delivery_queue_snapshot()["delivery_queue"]["pending"] == json!(0)
    })
    .await;
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queue_toggle_off_pauses_and_retry_refused() {
    // Pre-seed a queue file, boot with the toggle OFF: entries are
    // kept untouched, retry-now is refused, cancel still works.
    let script = Script::new();
    let mock = spawn_mock(script.clone()).await;
    let dir = temp_dir("toggle-off");
    let yaml_on = base_yaml(
        &mock,
        "    delivery_retry: {enabled: true}",
        "  webhook:\n    - enabled: true\n      server: http://127.0.0.1:9/webhook",
    );
    {
        let engine = mk_engine(&dir, &yaml_on);
        engine.handle_review(review("off1", "front")).await;
        assert_eq!(
            engine.delivery_queue_snapshot()["delivery_queue"]["pending"],
            json!(1)
        );
    }
    let yaml_off = base_yaml(
        &mock,
        "",
        "  webhook:\n    - enabled: true\n      server: http://127.0.0.1:9/webhook",
    );
    let engine = mk_engine(&dir, &yaml_off);
    let snap = engine.delivery_queue_snapshot();
    assert_eq!(
        snap["delivery_queue"]["pending"],
        json!(1),
        "kept untouched"
    );
    assert_eq!(snap["delivery_queue"]["enabled"], json!(false));
    let id = snap["delivery_queue"]["entries"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        engine.delivery_queue_retry(&id).unwrap_err(),
        fnp_runtime::QueueApiError::RetryOff
    );
    engine.delivery_queue_cancel(&id).unwrap();
    assert_eq!(
        engine.delivery_queue_snapshot()["delivery_queue"]["pending"],
        json!(0)
    );
    std::fs::remove_dir_all(&dir).ok();
}

fn backfill_reviews_body(n_recent: usize) -> String {
    let t = now();
    let mut rows = Vec::new();
    // One expired (50 min old).
    rows.push(json!({
        "id": "old1", "camera": "front", "severity": "alert",
        "start_time": t - 3000, "end_time": t - 2990,
        "data": {"detections": ["ev-old"], "objects": ["person"], "zones": [], "audio": []}
    }));
    for i in 0..n_recent {
        rows.push(json!({
            "id": format!("bf{i}"), "camera": "front", "severity": "alert",
            "start_time": t - 120 + i as i64, "end_time": t - 110 + i as i64,
            "data": {"detections": [format!("ev-bf{i}")], "objects": ["person"], "zones": [], "audio": []}
        }));
    }
    serde_json::to_string(&rows).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn backfill_replays_caps_overflows_and_summarises() {
    let script = Script::new();
    let mock = spawn_mock(script.clone()).await;
    script.push("/api/review", 200, &backfill_reviews_body(8));
    // Enrichment lookups for replayed detections.
    for _ in 0..8 {
        script.push(
            "/api/events/",
            200,
            r#"{"camera":"front","label":"person","start_time":0,"data":{"score":0.95},"has_snapshot":true,"has_clip":false,"zones":[]}"#,
        );
    }
    let dir = temp_dir("backfill");
    let yaml = format!(
        r#"
frigate:
  server: {mock}
  mqtt:
    enabled: true
    server: 127.0.0.1
alerts:
  general:
    language: zh
    attach_snapshot: false
    cooldown: 0
    visit_merge: "off"
    mqtt_backfill: {{enabled: true}}
  webhook:
    - enabled: true
      server: {mock}/webhook
"#
    );
    let engine = mk_engine(&dir, &yaml);
    engine.run_backfill_now().await;
    let status = engine.backfill_status_json();
    assert_eq!(status["enabled"], json!(true), "{status}");
    assert_eq!(status["effective"], json!(true));
    assert_eq!(status["recovered"], json!(5), "{status}");
    assert_eq!(status["expired"], json!(1));
    assert_eq!(status["overflow"], json!(3));
    // 5 replays + 1 overflow summary ring; overflow never rings
    // per-review.
    assert_eq!(script.hits("/webhook"), 6);
    let rows = ledger_rows(&engine);
    let overflow_rows: Vec<&Json> = rows
        .iter()
        .filter(|r| r["reason_code"] == json!("backfill_overflow"))
        .collect();
    assert_eq!(overflow_rows.len(), 3, "overflow ledger-visible");
    assert!(
        rows.iter()
            .any(|r| r["detail_code"] == json!("mqtt_backfill")),
        "result sentence recorded"
    );
    assert!(
        rows.iter()
            .any(|r| r["detail_code"] == json!("mqtt_backfill_overflow")
                && r["decision"] == json!("sent")),
        "overflow summary sent + recorded"
    );
    // Replayed alerts are marked recovered, not live.
    let replayed: Vec<&Json> = rows_of_kind(&rows, "alert")
        .into_iter()
        .filter(|r| r["backfill"] == json!(true) && r["decision"] == json!("sent"))
        .collect();
    assert_eq!(replayed.len(), 5);
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn backfill_overflow_summary_silent_in_quiet_hours() {
    let script = Script::new();
    let mock = spawn_mock(script.clone()).await;
    script.push("/api/review", 200, &backfill_reviews_body(8));
    for _ in 0..8 {
        script.push(
            "/api/events/",
            200,
            r#"{"camera":"front","label":"person","data":{"score":0.95},"has_snapshot":true}"#,
        );
    }
    let dir = temp_dir("backfill-quiet");
    // Quiet window covering the whole day.
    let yaml = format!(
        r#"
frigate:
  server: {mock}
  mqtt:
    enabled: true
    server: 127.0.0.1
alerts:
  general:
    language: zh
    attach_snapshot: false
    cooldown: 0
    visit_merge: "off"
    mqtt_backfill: {{enabled: true}}
  quiet:
    start: "00:00"
    end: "23:59"
  webhook:
    - enabled: true
      server: {mock}/webhook
"#
    );
    let engine = mk_engine(&dir, &yaml);
    engine.run_backfill_now().await;
    assert_eq!(script.hits("/webhook"), 0, "quiet period must not ring");
    let rows = ledger_rows(&engine);
    assert!(
        rows.iter().any(|r| {
            r["detail_code"] == json!("mqtt_backfill_overflow")
                && r["decision"] == json!("suppressed")
                && r["reason_code"] == json!("quiet_global")
        }),
        "overflow summary suppressed by unified silence gate: {rows:?}"
    );
    assert_eq!(
        rows.iter()
            .filter(|r| r["reason_code"] == json!("backfill_overflow"))
            .count(),
        3,
        "overflow still ledger-visible while silent"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn backfill_overflow_summary_silent_when_all_cameras_muted() {
    // Wiring regression: the overflow summary must pass its real
    // camera list to the unified silence gate, so a timed mute
    // covering every overflow camera holds the summary back
    // (per-camera gate), not just global switch/quiet.
    let script = Script::new();
    let mock = spawn_mock(script.clone()).await;
    script.push("/api/review", 200, &backfill_reviews_body(8));
    for _ in 0..8 {
        script.push(
            "/api/events/",
            200,
            r#"{"camera":"front","label":"person","data":{"score":0.95},"has_snapshot":true}"#,
        );
    }
    let dir = temp_dir("backfill-muted");
    // Timed mute on the only overflow camera, seeded before start.
    std::fs::write(
        dir.join("mute.json"),
        json!({"cameras": {"front": now() + 3600}}).to_string(),
    )
    .unwrap();
    let yaml = format!(
        r#"
frigate:
  server: {mock}
  mqtt:
    enabled: true
    server: 127.0.0.1
alerts:
  general:
    language: zh
    attach_snapshot: false
    cooldown: 0
    visit_merge: "off"
    mqtt_backfill: {{enabled: true}}
  webhook:
    - enabled: true
      server: {mock}/webhook
"#
    );
    let engine = mk_engine(&dir, &yaml);
    engine.run_backfill_now().await;
    assert_eq!(script.hits("/webhook"), 0, "muted camera must not ring");
    let rows = ledger_rows(&engine);
    assert!(
        rows.iter().any(|r| {
            r["detail_code"] == json!("mqtt_backfill_overflow")
                && r["decision"] == json!("suppressed")
                && r["reason_code"] == json!("muted_camera")
        }),
        "overflow summary suppressed by per-camera mute gate: {rows:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnect_alert_recovery_and_sentinel() {
    let script = Script::new();
    let mock = spawn_mock(script.clone()).await;
    // Frigate up, camera fps 0 (dead camera), then fps back.
    script.push("/api/version", 200, "0.16.0");
    script.push(
        "/api/stats",
        200,
        r#"{"cameras":{"front":{"camera_fps":0.0}}}"#,
    );
    script.push("/api/version", 200, "0.16.0");
    script.push(
        "/api/stats",
        200,
        r#"{"cameras":{"front":{"camera_fps":0.0}}}"#,
    );
    script.push("/api/version", 200, "0.16.0");
    script.push(
        "/api/stats",
        200,
        r#"{"cameras":{"front":{"camera_fps":5.0}}}"#,
    );
    let dir = temp_dir("disconnect");
    let yaml = base_yaml(
        &mock,
        "    disconnect_alerts: {enabled: true, threshold_minutes: 5, reminder_minutes: 0}",
        &format!("  webhook:\n    - enabled: true\n      server: {mock}/webhook"),
    );
    let engine = mk_engine(&dir, &yaml);
    let t0 = now() + 1000; // past the 90s startup grace
    engine.run_disconnect_tick(t0).await;
    // Sentinel shows the down camera before any alert fires.
    let sentinel = engine.sentinel_json();
    let cam = sentinel["sentinel"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["key"] == json!("camera:front"))
        .expect("camera sentinel")
        .clone();
    assert_eq!(cam["state"], json!("down"), "{sentinel}");
    assert_eq!(script.hits("/webhook"), 0, "threshold not reached");
    // Threshold crossed -> one outage alert.
    engine.run_disconnect_tick(t0 + 301).await;
    assert_eq!(script.hits("/webhook"), 1);
    // Recovery -> one recovery alert, sentinel ok.
    engine.run_disconnect_tick(t0 + 601).await;
    assert_eq!(script.hits("/webhook"), 2);
    let sentinel = engine.sentinel_json();
    assert!(
        sentinel["sentinel"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["state"] == json!("ok")),
        "{sentinel}"
    );
    let rows = ledger_rows(&engine);
    let system: Vec<&Json> = rows_of_kind(&rows, "system")
        .into_iter()
        .filter(|r| r["source"] == json!("disconnect"))
        .collect();
    assert_eq!(system.len(), 2, "{rows:?}");
    assert!(
        system.iter().all(|r| r["decision"] == json!("sent")),
        "{system:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnect_alert_bypasses_profile_filters() {
    // System alerts check the global switch only: a profile whose
    // ordinary filters (camera/label allow-lists, per-profile
    // quiet) would exclude every disconnect event must still
    // receive the outage alert.
    let script = Script::new();
    let mock = spawn_mock(script.clone()).await;
    for _ in 0..2 {
        script.push("/api/version", 200, "0.16.0");
        script.push(
            "/api/stats",
            200,
            r#"{"cameras":{"front":{"camera_fps":0.0}}}"#,
        );
    }
    let dir = temp_dir("disconnect-filtered");
    let yaml = base_yaml(
        &mock,
        "    disconnect_alerts: {enabled: true, threshold_minutes: 5, reminder_minutes: 0}",
        &format!(
            "  webhook:\n    - enabled: true\n      server: {mock}/webhook\n      filters:\n        cameras: [other_cam]\n        labels: [car]\n        quiet: {{start: \"00:00\", end: \"23:59\"}}"
        ),
    );
    let engine = mk_engine(&dir, &yaml);
    let t0 = now() + 1000;
    engine.run_disconnect_tick(t0).await;
    assert_eq!(script.hits("/webhook"), 0, "threshold not reached");
    engine.run_disconnect_tick(t0 + 301).await;
    assert_eq!(
        script.hits("/webhook"),
        1,
        "disconnect alert must bypass profile filters"
    );
    let rows = ledger_rows(&engine);
    let system: Vec<&Json> = rows_of_kind(&rows, "system")
        .into_iter()
        .filter(|r| r["source"] == json!("disconnect"))
        .collect();
    assert_eq!(system.len(), 1, "{rows:?}");
    assert_eq!(system[0]["decision"], json!("sent"), "{system:?}");
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn monitor_ping_failure_then_success_url_never_exposed() {
    let script = Script::new();
    let mock = spawn_mock(script.clone()).await;
    script.push("/ping-secret-token", 500, "{}");
    script.push("/ping-secret-token", 500, "{}");
    script.push("/ping-secret-token", 200, "{}");
    let dir = temp_dir("monitor");
    let yaml = format!(
        r#"
frigate:
  server: {mock}
  mqtt:
    enabled: false
monitor:
  enabled: true
  url: {mock}/ping-secret-token
  interval: 60
alerts:
  general:
    language: zh
"#
    );
    let engine = mk_engine(&dir, &yaml);
    // First test ping: 500 + one retry 500 -> classified failure.
    let out = engine.monitor_test_ping().await.unwrap();
    assert_eq!(out["ok"], json!(false), "{out}");
    assert_eq!(out["monitor"]["consecutive_failures"], json!(1));
    assert_eq!(out["monitor"]["last_error_category"], json!("http_500"));
    assert_eq!(script.hits("/ping-secret-token"), 2, "exactly one retry");
    // Second: 200 -> ok, failures reset.
    let out = engine.monitor_test_ping().await.unwrap();
    assert_eq!(out["ok"], json!(true));
    assert_eq!(out["monitor"]["consecutive_failures"], json!(0));
    assert_eq!(out["monitor"]["state"], json!("ok"));
    // The secret URL never appears in status output.
    let status = engine.monitor_status_json().to_string();
    assert!(!status.contains("ping-secret-token"), "{status}");
    assert_eq!(engine.monitor_status_json()["url_configured"], json!(true));
    std::fs::remove_dir_all(&dir).ok();
}
