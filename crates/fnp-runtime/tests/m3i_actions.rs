//! M3 integration: actions_secret lifecycle, signed action tokens
//! through the real Engine ActionApplier, and the Telegram
//! getUpdates poller against a scripted Bot API mock (drop-first
//! batch, chat whitelist, answer+edit, webhook conflict). No real
//! Telegram/Frigate/channel is touched.

use serde_json::{Value as Json, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fnp-m3i-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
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

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

const BASE_YAML: &str = r#"
frigate:
  server: http://127.0.0.1:1
  mqtt:
    enabled: false
alerts:
  general:
    language: zh
    attach_snapshot: false
    cooldown: 0
    visit_merge: "off"
"#;

#[test]
fn actions_secret_created_0600_go_hex_and_reused() {
    let dir = temp_dir("secret");
    let engine = mk_engine(&dir, BASE_YAML);
    let secret = engine.actions_secret().expect("secret created");
    assert!(secret.len() >= 32);
    let path = dir.join("actions_secret");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.ends_with('\n'), "Go format is hex + newline");
    assert_eq!(text.trim().len(), secret.len() * 2);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // Second engine over the same dir reuses the same secret
    // (buttons minted before a restart keep working).
    let engine2 = mk_engine(&dir, BASE_YAML);
    assert_eq!(engine2.actions_secret().unwrap(), secret);
    assert!(engine2.actions_secret_ready());
}

#[test]
fn actions_secret_go_existing_file_reused() {
    let dir = temp_dir("secret-go");
    // A Go-written secret: 32 bytes hex + newline.
    let go_secret: Vec<u8> = (0u8..32).collect();
    let hex: String = go_secret.iter().map(|b| format!("{b:02x}")).collect();
    std::fs::write(dir.join("actions_secret"), format!("{hex}\n")).unwrap();
    // Legacy loose permissions are tightened to 0600 on load.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            dir.join("actions_secret"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
    }
    let engine = mk_engine(&dir, BASE_YAML);
    assert_eq!(engine.actions_secret().unwrap(), go_secret);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("actions_secret"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "existing secret tightened");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn signed_token_ack_silence_restore_feedback_and_replay() {
    use fnp_channels::actions::{Action, ActionKind, sign_action_token};
    let dir = temp_dir("signed");
    let engine = mk_engine(&dir, BASE_YAML);
    let secret = engine.actions_secret().unwrap();
    let mint = |kind: ActionKind, camera: &str, review: &str| {
        sign_action_token(
            &secret,
            &Action {
                kind,
                camera: camera.into(),
                review_id: review.into(),
                via: "ntfy".into(),
            },
            now(),
        )
        .unwrap()
    };

    // Ack applies once; replay of the same token is already=true
    // and changes nothing.
    let ack = mint(ActionKind::Ack, "front", "rev-1");
    let out = engine.apply_signed_action_token(&ack).await.unwrap();
    assert!(out.acked && !out.already, "{out:?}");
    let replay = engine.apply_signed_action_token(&ack).await.unwrap();
    assert!(replay.already, "{replay:?}");
    // ack.json persisted for Go rollback compatibility.
    assert!(dir.join("ack.json").is_file());

    // Silence lands on the timed-mute layer.
    let silence = mint(ActionKind::Silence, "front", "rev-1");
    let out = engine.apply_signed_action_token(&silence).await.unwrap();
    assert!(out.muted_until_unix.unwrap() > now() + 3000, "{out:?}");
    let status = engine.actions_status_json();
    assert_eq!(status["secret_ready"], json!(true));

    // Restore clears it.
    let restore = mint(ActionKind::Restore, "front", "");
    let out = engine.apply_signed_action_token(&restore).await.unwrap();
    assert!(out.muted_until_unix.is_none(), "{out:?}");

    // Feedback records a verdict, never acks/mutes.
    let useful = mint(ActionKind::Useful, "front", "rev-2");
    let out = engine.apply_signed_action_token(&useful).await.unwrap();
    assert_eq!(out.feedback, "useful");
    assert!(!out.acked);

    // Tampered token rejected.
    let mut bad = mint(ActionKind::Ack, "front", "rev-3");
    bad.push('x');
    assert!(engine.apply_signed_action_token(&bad).await.is_err());

    // Every applied action is in the ledger as kind=action.
    let rows = engine.ledger.lock().unwrap().entries().to_vec();
    let actions: Vec<&Json> = rows
        .iter()
        .filter(|r| r.get("kind").and_then(|v| v.as_str()) == Some("action"))
        .collect();
    assert!(actions.len() >= 4, "{rows:?}");
}

// ---- scripted Bot API mock ----

#[derive(Clone, Default)]
struct BotMock {
    updates: Arc<Mutex<VecDeque<Json>>>,
    calls: Arc<Mutex<Vec<(String, Json)>>>,
    webhook_url: Arc<Mutex<String>>,
}

impl BotMock {
    fn calls_of(&self, method: &str) -> Vec<Json> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == method)
            .map(|(_, body)| body.clone())
            .collect()
    }
}

async fn spawn_bot_mock(mock: BotMock) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mock = mock.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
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
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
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
                let body: Json = serde_json::from_slice(&buf[head_end..head_end + content_length])
                    .unwrap_or_else(|_| json!({}));
                let method = path.rsplit('/').next().unwrap_or("").to_string();
                mock.calls.lock().unwrap().push((method.clone(), body));
                let result = match method.as_str() {
                    "getWebhookInfo" => {
                        json!({"url": mock.webhook_url.lock().unwrap().clone()})
                    }
                    "getUpdates" => {
                        let batch = mock
                            .updates
                            .lock()
                            .unwrap()
                            .pop_front()
                            .unwrap_or_else(|| json!([]));
                        if batch.as_array().is_some_and(|a| a.is_empty()) {
                            // Avoid a busy loop in the poller.
                            tokio::time::sleep(Duration::from_millis(80)).await;
                        }
                        batch
                    }
                    _ => json!(true),
                };
                let resp_body = json!({"ok": true, "result": result}).to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    format!("http://{addr}")
}

fn callback_update(update_id: i64, chat_id: i64, data: &str) -> Json {
    json!([{
        "update_id": update_id,
        "callback_query": {
            "id": format!("cb-{update_id}"),
            "data": data,
            "message": {"message_id": 42, "chat": {"id": chat_id}}
        }
    }])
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

fn telegram_yaml() -> String {
    format!(
        "{BASE_YAML}  telegram:\n    - enabled: true\n      token: TESTTOKEN\n      chatid: 111\n      buttons_enabled: true\n"
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn telegram_poller_drop_first_then_apply_and_whitelist() {
    let dir = temp_dir("poller");
    // Pre-seed offset so the backlog drain is skipped; the first
    // live batch must still be dropped (restart taps).
    let mock = BotMock::default();
    let base = spawn_bot_mock(mock.clone()).await;
    // Seed the offset (key = sha256(token)[..16] hex, Go format)
    // so no backlog drain eats the first scripted batch.
    std::fs::write(
        dir.join("telegram_state.json"),
        r#"{"offsets":{"ed0e76fb771c0a97d8b5fec6da0fb09b":10}}"#,
    )
    .unwrap();
    let engine = mk_engine(&dir, &telegram_yaml());
    *engine.telegram_api_base.lock().unwrap() = Some(base);
    *engine.telegram_poll_timeout.lock().unwrap() = Duration::from_secs(1);
    let secret = engine.actions_secret().unwrap();
    let ack_data =
        fnp_channels::telegram_buttons::encode_callback("a:rev-9", Some(&secret)).unwrap();
    let silence_data =
        fnp_channels::telegram_buttons::encode_callback("m:c:1h:front", Some(&secret)).unwrap();
    {
        let mut q = mock.updates.lock().unwrap();
        // Batch 1 (dropped): authorized ack must NOT apply.
        q.push_back(callback_update(10, 111, &ack_data));
        // Batch 2: unauthorized chat silence must NOT apply.
        q.push_back(callback_update(11, 999, &silence_data));
        // Batch 3: authorized silence applies.
        q.push_back(callback_update(12, 111, &silence_data));
    }
    engine.start();
    // Wait for three answerCallbackQuery calls (drop, reject, apply).
    wait_until("three answers", || {
        mock.calls_of("answerCallbackQuery").len() >= 3
    })
    .await;
    let answers = mock.calls_of("answerCallbackQuery");
    let texts: Vec<String> = answers
        .iter()
        .map(|a| {
            a.get("text")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string()
        })
        .collect();
    assert!(texts[0].contains("重启"), "{texts:?}");
    assert!(texts[1].contains("不适用于"), "{texts:?}");
    // Applied silence edited the keyboard and hit the ledger.
    wait_until("edit markup", || {
        !mock.calls_of("editMessageReplyMarkup").is_empty()
    })
    .await;
    let rows = engine.ledger.lock().unwrap().entries().to_vec();
    let silence_rows: Vec<&Json> = rows
        .iter()
        .filter(|r| {
            r.get("kind").and_then(|v| v.as_str()) == Some("action")
                && r.get("action").and_then(|v| v.as_str()) == Some("silence")
        })
        .collect();
    assert_eq!(silence_rows.len(), 1, "{rows:?}");
    // Dropped ack never applied: no ack action row for rev-9.
    assert!(
        !rows.iter().any(|r| {
            r.get("review_id").and_then(|v| v.as_str()) == Some("rev-9")
                && r.get("kind").and_then(|v| v.as_str()) == Some("action")
        }),
        "{rows:?}"
    );
    // Offset persisted past the last update (persist is async
    // relative to the edit-markup call, so wait for it).
    wait_until("offset persisted", || {
        std::fs::read_to_string(dir.join("telegram_state.json"))
            .map(|t| t.contains("13"))
            .unwrap_or(false)
    })
    .await;
    let statuses = engine.telegram_button_statuses();
    assert_eq!(statuses[0]["state"], json!("polling"), "{statuses:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn telegram_poller_webhook_conflict_never_polls() {
    let dir = temp_dir("webhook");
    let mock = BotMock::default();
    *mock.webhook_url.lock().unwrap() = "https://example.invalid/hook".to_string();
    let base = spawn_bot_mock(mock.clone()).await;
    let engine = mk_engine(&dir, &telegram_yaml());
    *engine.telegram_api_base.lock().unwrap() = Some(base);
    *engine.telegram_poll_timeout.lock().unwrap() = Duration::from_secs(1);
    *engine.telegram_conflict_backoff.lock().unwrap() = Duration::from_secs(30);
    engine.start();
    wait_until("webhook_conflict state", || {
        engine.telegram_button_statuses()[0]["state"] == json!("webhook_conflict")
    })
    .await;
    assert!(
        mock.calls_of("getUpdates").is_empty(),
        "webhook conflict must not poll"
    );
}
