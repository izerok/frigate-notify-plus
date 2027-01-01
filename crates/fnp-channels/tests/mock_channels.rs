//! Channel mock gate (SPEC §4.5/§7): M3 requires 12/12 channels
//! sending against mocks, with fault injection (5xx / 429 / auth /
//! timeout / bad success shape) classified the same way for the
//! five new channels as for the M1 seven. No real provider is
//! contacted; real-channel sends stay unverified.

use fnp_channels::{
    DeliveryStatus, Message, Profile, SendOptions, catalogue, send, send_test,
    telegram_buttons::parse_callback,
};
use serde_json::{Value as Json, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

// ---------- tiny HTTP mock ----------

#[derive(Debug, Clone)]
struct Recorded {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl Recorded {
    fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }
    fn body_json(&self) -> Json {
        serde_json::from_slice(&self.body).unwrap_or(Json::Null)
    }
}

struct MockResponse {
    status: u16,
    body: String,
    headers: Vec<(String, String)>,
    delay: Duration,
}

impl MockResponse {
    fn json(status: u16, body: Json) -> Self {
        Self {
            status,
            body: body.to_string(),
            headers: vec![("Content-Type".into(), "application/json".into())],
            delay: Duration::ZERO,
        }
    }
    fn text(status: u16, body: &str) -> Self {
        Self {
            status,
            body: body.to_string(),
            headers: vec![],
            delay: Duration::ZERO,
        }
    }
    fn delayed(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

struct MockServer {
    addr: String,
    requests: Arc<Mutex<Vec<Recorded>>>,
}

type Handler = Arc<dyn Fn(&Recorded) -> MockResponse + Send + Sync>;

async fn start_mock(handler: Handler) -> MockServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded = requests.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let handler = handler.clone();
            let recorded = recorded.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                let header_end = loop {
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                    if buf.len() > 1_000_000 {
                        return;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
                let mut lines = head.lines();
                let request_line = lines.next().unwrap_or_default().to_string();
                let mut parts = request_line.split_whitespace();
                let method = parts.next().unwrap_or_default().to_string();
                let path = parts.next().unwrap_or_default().to_string();
                let mut headers = HashMap::new();
                for line in lines {
                    if let Some((k, v)) = line.split_once(':') {
                        headers.insert(k.trim().to_lowercase(), v.trim().to_string());
                    }
                }
                let content_length: usize = headers
                    .get("content-length")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                let mut body = buf[header_end..].to_vec();
                while body.len() < content_length {
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => body.extend_from_slice(&chunk[..n]),
                    }
                }
                body.truncate(content_length);
                let req = Recorded {
                    method,
                    path,
                    headers,
                    body,
                };
                recorded.lock().unwrap().push(req.clone());
                let resp = handler(&req);
                if !resp.delay.is_zero() {
                    tokio::time::sleep(resp.delay).await;
                }
                let mut out = format!(
                    "HTTP/1.1 {} X\r\nContent-Length: {}\r\nConnection: close\r\n",
                    resp.status,
                    resp.body.len()
                );
                for (k, v) in &resp.headers {
                    out.push_str(&format!("{k}: {v}\r\n"));
                }
                out.push_str("\r\n");
                out.push_str(&resp.body);
                let _ = socket.write_all(out.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    MockServer { addr, requests }
}

impl MockServer {
    fn requests(&self) -> Vec<Recorded> {
        self.requests.lock().unwrap().clone()
    }
    fn count_path_contains(&self, needle: &str) -> usize {
        self.requests()
            .iter()
            .filter(|r| r.path.contains(needle))
            .count()
    }
}

// ---------- fake SMTP ----------

struct FakeSmtp {
    port: u16,
    commands: Arc<Mutex<Vec<String>>>,
}

async fn start_smtp(auth_reply: &'static str, greeting_delay: Duration) -> FakeSmtp {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let commands = Arc::new(Mutex::new(Vec::new()));
    let recorded = commands.clone();
    tokio::spawn(async move {
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                break;
            };
            let recorded = recorded.clone();
            tokio::spawn(async move {
                let (read_half, mut write_half) = socket.into_split();
                let mut reader = BufReader::new(read_half);
                if !greeting_delay.is_zero() {
                    tokio::time::sleep(greeting_delay).await;
                }
                let _ = write_half.write_all(b"220 mock ESMTP\r\n").await;
                let mut in_data = false;
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                    let trimmed = line.trim_end().to_string();
                    if in_data {
                        if trimmed == "." {
                            in_data = false;
                            let _ = write_half.write_all(b"250 queued\r\n").await;
                        }
                        continue;
                    }
                    recorded.lock().unwrap().push(trimmed.clone());
                    let upper = trimmed.to_uppercase();
                    let reply: &[u8] = if upper.starts_with("EHLO") || upper.starts_with("HELO") {
                        b"250-mock\r\n250 AUTH PLAIN LOGIN XOAUTH2\r\n"
                    } else if upper.starts_with("AUTH LOGIN")
                        && !upper.contains(char::is_numeric)
                        && upper.split_whitespace().count() == 2
                    {
                        // AUTH LOGIN without initial response: challenge flow.
                        let _ = write_half.write_all(b"334 VXNlcm5hbWU6\r\n").await;
                        let mut user = String::new();
                        let _ = reader.read_line(&mut user).await;
                        recorded.lock().unwrap().push(user.trim_end().to_string());
                        let _ = write_half.write_all(b"334 UGFzc3dvcmQ6\r\n").await;
                        let mut pass = String::new();
                        let _ = reader.read_line(&mut pass).await;
                        recorded.lock().unwrap().push(pass.trim_end().to_string());
                        auth_reply.as_bytes()
                    } else if upper.starts_with("AUTH") {
                        auth_reply.as_bytes()
                    } else if upper.starts_with("DATA") {
                        in_data = true;
                        b"354 end with .\r\n"
                    } else if upper.starts_with("QUIT") {
                        let _ = write_half.write_all(b"221 bye\r\n").await;
                        break;
                    } else {
                        b"250 ok\r\n"
                    };
                    let _ = write_half.write_all(reply).await;
                }
            });
        }
    });
    FakeSmtp { port, commands }
}

// ---------- helpers ----------

fn profile(provider: &str, fields: Json) -> Profile {
    Profile {
        provider: provider.to_string(),
        index: 0,
        enabled: true,
        fields: fields.as_object().cloned().unwrap_or_default(),
    }
}

fn message() -> Message {
    Message {
        title: "Frigate Alert".into(),
        body: "person detected on front_door".into(),
        snapshot: Some(vec![0xff, 0xd8, 0xff, 0xe0, 1, 2, 3]),
        snapshot_url: Some("https://frigate.example.com/api/events/evt-1/snapshot.jpg".into()),
        link_url: "https://frigate.example.com/review/rev-1".into(),
        review_id: "rev-1".into(),
        event_id: "evt-1".into(),
        camera: "front_door".into(),
        labels: vec!["person".into()],
        attach_snapshot: true,
        language: "en".into(),
        ..Default::default()
    }
}

fn opts() -> SendOptions {
    SendOptions {
        timeout: Duration::from_secs(2),
        actions_secret: Some((0u8..32).collect()),
        ..Default::default()
    }
}

const PUSHOVER_TOKEN: &str = "abcdefghijklmnopqrstuvwxyz1234";
const PUSHOVER_USER: &str = "1234abcdefghijklmnopqrstuvwxyz";

fn matrix_profile(addr: &str) -> Profile {
    profile(
        "matrix",
        json!({
            "server": addr,
            "username": "bot",
            "password": "hunter2",
            "roomid": "!room:example.org",
        }),
    )
}

fn matrix_handler(encrypted: bool) -> Handler {
    Arc::new(move |req: &Recorded| {
        if req.path.ends_with("/login") {
            MockResponse::json(
                200,
                json!({"access_token": "tok123", "user_id": "@bot:example.org", "device_id": "DEV"}),
            )
        } else if req.path.contains("/join/") {
            MockResponse::json(200, json!({"room_id": "!room:example.org"}))
        } else if req.path.contains("/state/m.room.encryption") {
            if encrypted {
                MockResponse::json(200, json!({"algorithm": "m.megolm.v1.aes-sha2"}))
            } else {
                MockResponse::json(404, json!({"errcode": "M_NOT_FOUND", "error": "no state"}))
            }
        } else if req.path.contains("/media/v3/upload") {
            MockResponse::json(200, json!({"content_uri": "mxc://example.org/abc"}))
        } else if req.path.contains("/send/m.room.message/") {
            MockResponse::json(200, json!({"event_id": "$evt1"}))
        } else {
            MockResponse::json(404, json!({"errcode": "M_NOT_FOUND"}))
        }
    })
}

// ---------- 12/12 gate ----------

#[tokio::test]
async fn twelve_of_twelve_channels_send_against_mocks() {
    let cat = catalogue();
    assert_eq!(cat.len(), 12);
    assert_eq!(
        cat.iter().filter(|c| c.supported).count(),
        12,
        "catalogue gate: 12/12 supported"
    );

    let matrix = matrix_handler(false);
    let server = start_mock(Arc::new(move |req: &Recorded| {
        let path = req.path.as_str();
        if path.starts_with("/_matrix/") {
            return matrix(req);
        }
        if path.contains("/sendPhoto") || path.contains("/sendMessage") {
            MockResponse::json(200, json!({"ok": true, "result": {"message_id": 42}}))
        } else if path.starts_with("/bark/") {
            MockResponse::json(200, json!({"code": 200, "message": "success"}))
        } else if path.starts_with("/ntfy/") {
            MockResponse::json(200, json!({"id": "n1"}))
        } else if path == "/gotify/message" {
            MockResponse::json(200, json!({"id": 7}))
        } else if path.starts_with("/discord") {
            MockResponse::json(200, json!({"id": "d1"}))
        } else if path == "/webhook" {
            MockResponse::json(200, json!({}))
        } else if path == "/pushover/messages.json" {
            MockResponse::json(200, json!({"status": 1, "request": "req-1"}))
        } else if path == "/apprise/notify/cfg-token" {
            MockResponse::json(200, json!({}))
        } else if path == "/mattermost" {
            MockResponse::text(200, "ok")
        } else if path == "/signal/v2/send" {
            MockResponse::json(201, json!({"timestamp": 1700000000000u64}))
        } else {
            MockResponse::json(404, json!({"error": "no mock route"}))
        }
    }))
    .await;
    let smtp = start_smtp("235 authenticated\r\n", Duration::ZERO).await;
    let addr = &server.addr;
    let mut send_opts = opts();
    send_opts.telegram_api_base = addr.clone();
    send_opts.pushover_api_base = format!("{addr}/pushover");

    let cases: Vec<Profile> = vec![
        profile(
            "telegram",
            json!({"token": "123:abc", "chatid": 42, "buttons_enabled": true}),
        ),
        profile(
            "bark",
            json!({"server": format!("{addr}/bark"), "device_key": "key1"}),
        ),
        profile(
            "ntfy",
            json!({"server": format!("{addr}/ntfy"), "topic": "alerts"}),
        ),
        profile(
            "gotify",
            json!({"server": format!("{addr}/gotify"), "token": "tok"}),
        ),
        profile("discord", json!({"webhook": format!("{addr}/discord")})),
        profile("webhook", json!({"server": format!("{addr}/webhook")})),
        profile(
            "smtp",
            json!({
                "server": "127.0.0.1", "port": smtp.port, "tls": false,
                "authtype": "plain-noenc", "user": "u@example.com", "password": "pw",
                "from": "frigate@example.com", "recipient": "me@example.com",
            }),
        ),
        profile(
            "pushover",
            json!({"token": PUSHOVER_TOKEN, "userkey": PUSHOVER_USER, "devices": "phone, tablet"}),
        ),
        profile(
            "apprise_api",
            json!({
                "server": format!("{addr}/apprise"), "token": "cfg-token",
                "tags": ["alerts", "home"], "urls": ["ntfy://ntfy.example.com/frigate"],
            }),
        ),
        profile(
            "mattermost",
            json!({
                "webhook": format!("{addr}/mattermost"), "channel": "alerts",
                "username": "frigate", "priority": "important",
                "headers": [{"Authorization": "Bearer x"}],
            }),
        ),
        matrix_profile(addr),
        profile(
            "signal",
            json!({
                "server": format!("{addr}/signal"), "account": "15550001111",
                "recipients": ["15550002222", "+15550003333", "group-id"],
            }),
        ),
    ];
    assert_eq!(cases.len(), 12);

    let mut sent = 0;
    for case in &cases {
        let outcome = send(case, &message(), &send_opts).await;
        assert_eq!(
            outcome.status,
            DeliveryStatus::Sent,
            "{} must send against its mock: {:?}",
            case.provider,
            outcome.failure
        );
        sent += 1;
    }
    assert_eq!(sent, 12, "mock gate: 12/12 sent");

    // Wire-shape spot checks for the five new channels + buttons.
    let reqs = server.requests();
    let find = |needle: &str| {
        reqs.iter()
            .find(|r| r.path.contains(needle))
            .unwrap_or_else(|| panic!("no request containing {needle}"))
    };

    let telegram = find("/sendPhoto");
    assert_eq!(telegram.method, "POST");
    assert!(
        telegram.body_text().contains("reply_markup"),
        "buttons_enabled telegram send carries the keyboard"
    );
    assert!(
        telegram.body_text().contains("fn2:"),
        "signed fn2 callbacks when a secret is wired"
    );

    let pushover = find("/pushover/messages.json");
    assert!(pushover.body_text().contains(PUSHOVER_TOKEN));
    assert!(pushover.body_text().contains("attachment"));
    assert!(pushover.body_text().contains("phone,tablet"));

    let apprise = find("/apprise/notify/cfg-token");
    let payload = apprise.body_json();
    assert_eq!(payload["tags"], "alerts,home");
    assert_eq!(payload["urls"], "ntfy://ntfy.example.com/frigate");
    assert_eq!(payload["attachment"][0]["filename"], "snapshot.jpg");

    let mattermost = find("/mattermost");
    let payload = mattermost.body_json();
    assert_eq!(payload["channel"], "alerts");
    assert_eq!(payload["priority"]["priority"], "important");
    assert!(
        payload["attachments"][0]["image_url"]
            .as_str()
            .unwrap()
            .contains("snapshot.jpg")
    );
    assert_eq!(
        mattermost.headers.get("authorization").map(String::as_str),
        Some("Bearer x")
    );

    let signal = find("/signal/v2/send");
    let payload = signal.body_json();
    assert_eq!(payload["number"], "+15550001111");
    assert_eq!(
        payload["recipients"],
        json!(["+15550002222", "+15550003333", "group-id"])
    );
    assert!(payload["base64_attachments"][0].is_string());

    // Matrix: login, join, encryption check, upload, image, text —
    // authenticated after login.
    assert_eq!(server.count_path_contains("/login"), 1);
    assert_eq!(server.count_path_contains("/join/"), 1);
    assert_eq!(server.count_path_contains("/media/v3/upload"), 1);
    assert_eq!(server.count_path_contains("/send/m.room.message/"), 2);
    let sends: Vec<&Recorded> = reqs
        .iter()
        .filter(|r| r.path.contains("/send/m.room.message/"))
        .collect();
    assert_eq!(sends[0].body_json()["msgtype"], "m.image");
    assert_eq!(sends[1].body_json()["msgtype"], "m.text");
    assert_eq!(
        sends[1].headers.get("authorization").map(String::as_str),
        Some("Bearer tok123")
    );

    // SMTP really authenticated over the fake server.
    let commands = smtp.commands.lock().unwrap().clone();
    assert!(
        commands
            .iter()
            .any(|c| c.to_uppercase().starts_with("AUTH PLAIN")),
        "smtp commands: {commands:?}"
    );
}

// ---------- fault matrix for the five new channels ----------

fn new_channel_profile(provider: &str, addr: &str) -> (Profile, SendOptions) {
    let mut send_opts = opts();
    let profile = match provider {
        "pushover" => {
            send_opts.pushover_api_base = format!("{addr}/pushover");
            profile(
                "pushover",
                json!({"token": PUSHOVER_TOKEN, "userkey": PUSHOVER_USER}),
            )
        }
        "apprise_api" => profile(
            "apprise_api",
            json!({"server": addr, "urls": ["ntfy://ntfy.example.com/frigate"]}),
        ),
        "mattermost" => profile(
            "mattermost",
            json!({"webhook": format!("{addr}/hooks/abc")}),
        ),
        "signal" => profile(
            "signal",
            json!({"server": addr, "account": "+15550001111", "recipients": ["+15550002222"]}),
        ),
        "matrix" => matrix_profile(addr),
        other => panic!("{other}"),
    };
    (profile, send_opts)
}

/// Fault handler: Matrix login/join/state succeed so the fault
/// lands on the send; every other channel faults on its only call.
fn fault_handler(status: u16, body: &'static str, delay: Duration) -> Handler {
    Arc::new(move |req: &Recorded| {
        if req.path.ends_with("/login") {
            return MockResponse::json(200, json!({"access_token": "tok123"}));
        }
        if req.path.contains("/join/") {
            return MockResponse::json(200, json!({"room_id": "!room:example.org"}));
        }
        if req.path.contains("/state/m.room.encryption") {
            return MockResponse::json(404, json!({"errcode": "M_NOT_FOUND"}));
        }
        let mut resp = MockResponse::text(status, body).delayed(delay);
        if status == 429 {
            resp.headers.push(("Retry-After".into(), "1".into()));
        }
        resp
    })
}

#[tokio::test]
async fn new_channels_fault_classification() {
    for provider in ["pushover", "apprise_api", "mattermost", "signal", "matrix"] {
        // 5xx: http class, retryable.
        let server = start_mock(fault_handler(503, "upstream down", Duration::ZERO)).await;
        let (profile, send_opts) = new_channel_profile(provider, &server.addr);
        let outcome = send(&profile, &message(), &send_opts).await;
        let failure = outcome.failure.expect("503 must fail");
        assert_eq!(outcome.status, DeliveryStatus::Failed, "{provider}");
        assert_eq!(failure.http_status, Some(503), "{provider}");
        assert!(failure.retryable, "{provider} 503 retryable");
        assert_eq!(failure.code, "http_503", "{provider}");

        // 429: retryable, Retry-After honoured, in-request retry —
        // except Pushover, which sends exactly once (Go Once).
        let server = start_mock(fault_handler(429, "slow down", Duration::ZERO)).await;
        let (profile, mut send_opts) = new_channel_profile(provider, &server.addr);
        send_opts.delivery_retry_enabled = true;
        send_opts.max_attempts = 3;
        send_opts.backoff_base = Duration::from_millis(5);
        let outcome = send(&profile, &message(), &send_opts).await;
        let failure = outcome.failure.expect("429 must fail");
        assert_eq!(failure.http_status, Some(429), "{provider}");
        assert!(failure.retryable, "{provider} 429 retryable");
        if provider == "pushover" {
            assert_eq!(outcome.attempts, 1, "pushover never retries in-request");
        } else {
            assert_eq!(outcome.attempts, 3, "{provider} 429 retries in-request");
        }

        // Auth failure: provider class, never retried.
        let server = start_mock(fault_handler(
            401,
            r#"{"errcode":"M_FORBIDDEN","errors":["bad token"]}"#,
            Duration::ZERO,
        ))
        .await;
        let (profile, mut send_opts) = new_channel_profile(provider, &server.addr);
        send_opts.delivery_retry_enabled = true;
        send_opts.max_attempts = 3;
        send_opts.backoff_base = Duration::from_millis(5);
        let outcome = send(&profile, &message(), &send_opts).await;
        let failure = outcome.failure.expect("401 must fail");
        assert_eq!(failure.http_status, Some(401), "{provider}");
        assert!(!failure.retryable, "{provider} 401 must not retry");
        assert_eq!(outcome.attempts, 1, "{provider} auth stops retry");

        // Timeout: timeout class, retryable.
        let server = start_mock(fault_handler(200, "{}", Duration::from_millis(900))).await;
        let (profile, mut send_opts) = new_channel_profile(provider, &server.addr);
        send_opts.timeout = Duration::from_millis(200);
        let outcome = send(&profile, &message(), &send_opts).await;
        let failure = outcome.failure.expect("timeout must fail");
        assert_eq!(
            failure.class,
            fnp_core::failure::FailureClass::Timeout,
            "{provider}: {failure:?}"
        );
        assert!(failure.retryable, "{provider} timeout retryable");
    }
}

#[tokio::test]
async fn new_channels_bad_success_shape_is_not_delivery() {
    // 2xx without the provider's success shape must fail explicitly
    // (R2 P1-1), for each new channel in its own dialect.
    let cases: Vec<(&str, &'static str)> = vec![
        ("pushover", r#"{"status":0,"errors":["invalid token"]}"#),
        ("apprise_api", r#"{"error":"no urls delivered"}"#),
        ("mattermost", "not-ok"),
        ("signal", r#"{}"#),
        ("matrix", r#"{}"#),
    ];
    for (provider, body) in cases {
        let server = start_mock(fault_handler(200, body, Duration::ZERO)).await;
        let (profile, send_opts) = new_channel_profile(provider, &server.addr);
        let outcome = send(&profile, &message(), &send_opts).await;
        assert_eq!(
            outcome.status,
            DeliveryStatus::Failed,
            "{provider} bad shape must not count as sent"
        );
        assert!(!outcome.failure.unwrap().retryable, "{provider}");
    }
}

// ---------- Matrix specifics ----------

#[tokio::test]
async fn matrix_encrypted_room_fails_explicitly_never_sends() {
    let server = start_mock(matrix_handler(true)).await;
    let outcome = send(&matrix_profile(&server.addr), &message(), &opts()).await;
    assert_eq!(outcome.status, DeliveryStatus::Failed);
    let failure = outcome.failure.unwrap();
    assert_eq!(failure.code, "matrix_e2ee_unsupported");
    assert!(!failure.retryable);
    assert!(failure.message.contains("加密房间不支持"), "{failure:?}");
    assert_eq!(
        server.count_path_contains("/send/m.room.message/"),
        0,
        "nothing may be sent into an encrypted room"
    );
    assert_eq!(server.count_path_contains("/media/v3/upload"), 0);
}

#[tokio::test]
async fn matrix_malformed_encryption_state_fails_closed_never_sends() {
    // A 2xx encryption-state response that does not positively
    // carry an algorithm string is indeterminate: only an explicit
    // 404 proves the room unencrypted. Malformed / missing /
    // non-string algorithm must fail closed with zero send/upload.
    for state_body in [
        "{}",
        "not json",
        r#"{"algorithm":123}"#,
        r#"{"algorithm":""}"#,
    ] {
        let handler: Handler = Arc::new(move |req: &Recorded| {
            if req.path.ends_with("/login") {
                MockResponse::json(200, json!({"access_token": "tok123"}))
            } else if req.path.contains("/join/") {
                MockResponse::json(200, json!({"room_id": "!room:example.org"}))
            } else if req.path.contains("/state/m.room.encryption") {
                MockResponse::text(200, state_body)
            } else if req.path.contains("/send/m.room.message/") {
                MockResponse::json(200, json!({"event_id": "$evt1"}))
            } else {
                MockResponse::json(404, json!({"errcode": "M_NOT_FOUND"}))
            }
        });
        let server = start_mock(handler).await;
        let outcome = send(&matrix_profile(&server.addr), &message(), &opts()).await;
        assert_eq!(
            outcome.status,
            DeliveryStatus::Failed,
            "state body {state_body:?} must not send"
        );
        let failure = outcome.failure.unwrap();
        assert_eq!(
            failure.code, "matrix_encryption_state_unknown",
            "state body {state_body:?}"
        );
        assert_eq!(
            server.count_path_contains("/send/m.room.message/"),
            0,
            "state body {state_body:?}: nothing may be sent"
        );
        assert_eq!(server.count_path_contains("/media/v3/upload"), 0);
    }
}

#[tokio::test]
async fn matrix_token_cache_and_unknown_token_relogin() {
    let logins = Arc::new(AtomicUsize::new(0));
    let reject_next_send = Arc::new(AtomicUsize::new(0));
    let handler: Handler = {
        let logins = logins.clone();
        let reject_next_send = reject_next_send.clone();
        Arc::new(move |req: &Recorded| {
            if req.path.ends_with("/login") {
                logins.fetch_add(1, Ordering::SeqCst);
                MockResponse::json(200, json!({"access_token": "tok123"}))
            } else if req.path.contains("/join/") {
                MockResponse::json(200, json!({"room_id": "!room:example.org"}))
            } else if req.path.contains("/state/m.room.encryption") {
                MockResponse::json(404, json!({"errcode": "M_NOT_FOUND"}))
            } else if req.path.contains("/send/m.room.message/") {
                if reject_next_send.swap(0, Ordering::SeqCst) == 1 {
                    MockResponse::json(
                        401,
                        json!({"errcode": "M_UNKNOWN_TOKEN", "error": "token expired"}),
                    )
                } else {
                    MockResponse::json(200, json!({"event_id": "$evt1"}))
                }
            } else {
                MockResponse::json(404, json!({"errcode": "M_NOT_FOUND"}))
            }
        })
    };
    let server = start_mock(handler).await;
    let profile = matrix_profile(&server.addr);
    let mut msg = message();
    msg.attach_snapshot = false;
    msg.snapshot = None;

    for _ in 0..2 {
        let outcome = send(&profile, &msg, &opts()).await;
        assert_eq!(
            outcome.status,
            DeliveryStatus::Sent,
            "{:?}",
            outcome.failure
        );
    }
    assert_eq!(
        logins.load(Ordering::SeqCst),
        1,
        "second send reuses cached token"
    );

    // Token revoked server-side: one re-login, request retried once.
    reject_next_send.store(1, Ordering::SeqCst);
    let outcome = send(&profile, &msg, &opts()).await;
    assert_eq!(
        outcome.status,
        DeliveryStatus::Sent,
        "{:?}",
        outcome.failure
    );
    assert_eq!(
        logins.load(Ordering::SeqCst),
        2,
        "M_UNKNOWN_TOKEN re-logins once"
    );
}

// ---------- Pushover specifics ----------

#[tokio::test]
async fn pushover_validation_and_emergency() {
    let server = start_mock(Arc::new(|_| {
        MockResponse::json(200, json!({"status": 1, "request": "r1"}))
    }))
    .await;
    let mut send_opts = opts();
    send_opts.pushover_api_base = server.addr.clone();

    // Emergency without retry/expire: config failure, no request.
    let emergency = profile(
        "pushover",
        json!({"token": PUSHOVER_TOKEN, "userkey": PUSHOVER_USER, "priority": 2}),
    );
    let outcome = send(&emergency, &message(), &send_opts).await;
    assert_eq!(outcome.status, DeliveryStatus::Failed);
    assert_eq!(outcome.failure.unwrap().code, "config");
    assert_eq!(server.requests().len(), 0);

    // Emergency with retry/expire sends them.
    let emergency = profile(
        "pushover",
        json!({
            "token": PUSHOVER_TOKEN, "userkey": PUSHOVER_USER,
            "priority": 2, "retry": 30, "expire": 3600,
        }),
    );
    let mut msg = message();
    msg.attach_snapshot = false;
    msg.snapshot = None;
    let outcome = send(&emergency, &msg, &send_opts).await;
    assert_eq!(
        outcome.status,
        DeliveryStatus::Sent,
        "{:?}",
        outcome.failure
    );
    let body = server.requests()[0].body_text();
    assert!(body.contains("priority=2"), "{body}");
    assert!(body.contains("retry=30"), "{body}");
    assert!(body.contains("expire=3600"), "{body}");

    // Invalid token shape fails before any request.
    let bad = profile(
        "pushover",
        json!({"token": "short", "userkey": PUSHOVER_USER}),
    );
    let outcome = send(&bad, &msg, &send_opts).await;
    assert_eq!(outcome.failure.unwrap().code, "config");
    assert_eq!(server.requests().len(), 1, "no request for invalid token");
}

// ---------- Telegram buttons on the wire ----------

#[tokio::test]
async fn telegram_buttons_signed_on_wire_and_test_button() {
    let server = start_mock(Arc::new(|_| {
        MockResponse::json(200, json!({"ok": true, "result": {"message_id": 1}}))
    }))
    .await;
    let mut send_opts = opts();
    send_opts.telegram_api_base = server.addr.clone();
    let secret: Vec<u8> = (0u8..32).collect();

    let with_buttons = profile(
        "telegram",
        json!({"token": "123:abc", "chatid": 42, "buttons_enabled": true,
               "action_buttons": ["ack", "silence"]}),
    );
    let mut msg = message();
    msg.attach_snapshot = false;
    msg.snapshot = None;
    let outcome = send(&with_buttons, &msg, &send_opts).await;
    assert_eq!(outcome.status, DeliveryStatus::Sent);
    let payload = server.requests()[0].body_json();
    let keyboard = &payload["reply_markup"]["inline_keyboard"];
    let first = keyboard[0][0]["callback_data"].as_str().unwrap();
    assert!(first.starts_with("fn2:"), "{first}");
    let parsed = parse_callback(first, Some(&secret)).unwrap();
    assert!(parsed.signed);
    assert_eq!(
        parsed.action.unwrap().kind,
        fnp_channels::actions::ActionKind::Ack
    );

    // Buttons off: no reply_markup at all.
    let without = profile("telegram", json!({"token": "123:abc", "chatid": 42}));
    let outcome = send(&without, &msg, &send_opts).await;
    assert_eq!(outcome.status, DeliveryStatus::Sent);
    assert!(
        server.requests()[1]
            .body_json()
            .get("reply_markup")
            .is_none()
    );

    // Test send carries the path-check button.
    let outcome = send_test(&with_buttons, "en", &send_opts).await;
    assert_eq!(outcome.status, DeliveryStatus::Sent);
    let payload = server.requests()[2].body_json();
    let data = payload["reply_markup"]["inline_keyboard"][0][0]["callback_data"]
        .as_str()
        .unwrap()
        .to_string();
    let parsed = parse_callback(&data, Some(&secret)).unwrap();
    assert_eq!(parsed.test_to, Some(false));
}

// ---------- SMTP specifics ----------

fn smtp_profile(port: u16, authtype: &str, tls: bool) -> Profile {
    profile(
        "smtp",
        json!({
            "server": "127.0.0.1", "port": port, "tls": tls,
            "authtype": authtype, "user": "u@example.com", "password": "pw",
            "from": "frigate@example.com", "recipient": "me@example.com",
        }),
    )
}

#[tokio::test]
async fn smtp_authtype_lock_on_the_wire() {
    let smtp = start_smtp("235 authenticated\r\n", Duration::ZERO).await;

    // plain-noenc really sends AUTH PLAIN over cleartext (opt-in).
    let outcome = send(
        &smtp_profile(smtp.port, "plain-noenc", false),
        &message(),
        &opts(),
    )
    .await;
    assert_eq!(
        outcome.status,
        DeliveryStatus::Sent,
        "{:?}",
        outcome.failure
    );

    // Unsupported authtype: explicit config failure, no connection.
    let before = smtp.commands.lock().unwrap().len();
    let outcome = send(
        &smtp_profile(smtp.port, "scram-sha-256", true),
        &message(),
        &opts(),
    )
    .await;
    let failure = outcome.failure.unwrap();
    assert_eq!(failure.code, "config");
    assert!(failure.message.contains("not supported"), "{failure:?}");
    assert_eq!(smtp.commands.lock().unwrap().len(), before);

    // xoauth2 without TLS: refused before connecting (token must
    // not travel cleartext).
    let outcome = send(
        &smtp_profile(smtp.port, "xoauth2", false),
        &message(),
        &opts(),
    )
    .await;
    let failure = outcome.failure.unwrap();
    assert!(failure.message.contains("requires tls=true"), "{failure:?}");
    assert_eq!(smtp.commands.lock().unwrap().len(), before);

    // 535 auth failure: smtp_535, not retryable.
    let smtp535 = start_smtp("535 authentication failed\r\n", Duration::ZERO).await;
    let outcome = send(
        &smtp_profile(smtp535.port, "plain-noenc", false),
        &message(),
        &opts(),
    )
    .await;
    let failure = outcome.failure.unwrap();
    assert_eq!(failure.code, "smtp_535", "{failure:?}");
    assert!(!failure.retryable);
}

#[tokio::test]
async fn smtp_greeting_timeout_classified() {
    let smtp = start_smtp("235 authenticated\r\n", Duration::from_millis(900)).await;
    let mut send_opts = opts();
    send_opts.timeout = Duration::from_millis(200);
    let outcome = send(
        &smtp_profile(smtp.port, "plain-noenc", false),
        &message(),
        &send_opts,
    )
    .await;
    let failure = outcome.failure.expect("slow greeting must fail");
    assert!(failure.retryable, "{failure:?}");
    assert_eq!(
        failure.class,
        fnp_core::failure::FailureClass::Timeout,
        "{failure:?}"
    );
}
