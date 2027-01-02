//! Shared test harness: a blocking HAP controller built on the
//! independent hap-crypto client half (same shape as
//! homekit-sample/controller, sends a Host header), temp dirs, and
//! the sample accessory set. Controller sequences run inside
//! `spawn_blocking` from the async tests.

#![allow(dead_code)]

use base64::{Engine, engine::general_purpose::STANDARD as B64};
use chacha20poly1305::{
    ChaCha20Poly1305, Nonce,
    aead::{Aead, KeyInit, Payload},
};
use fnp_homekit_hap::{AccessoryDef, AccessoryKind, HapCallback, HapConfig, HapHandle};
use hap_crypto::{
    AccessoryPairing, ControllerKeypair, PairSetupClient, PairSetupStep, PairVerifyClient,
    PairVerifyStep, SessionKeys,
};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const SAMPLE_BRIDGE_ID: &str = "89:E7:CE:A0:03:5D";
pub const SAMPLE_LTPK_B64: &str = "1A9GVIX8wmU9mHQGZUDsQWF4oY/VicVUxncQJVqUyzI=";
pub const SAMPLE_PIN: &str = "314-15-926";
pub const ADMIN_ID: &str = "SPIKE-CONTROLLER-0001";
pub const USER_ID: &str = "SPIKE-CONTROLLER-0002";

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("fnp-hap-test-{}-{tag}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
    /// Copy the real Go sample store into `<dir>/homekit`.
    pub fn with_sample(&self) -> PathBuf {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample-homekit");
        let dst = self.0.join("homekit");
        std::fs::create_dir_all(&dst).unwrap();
        for entry in std::fs::read_dir(&src).unwrap() {
            let entry = entry.unwrap();
            std::fs::copy(entry.path(), dst.join(entry.file_name())).unwrap();
        }
        dst
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
pub struct Recorder {
    pub writes: Mutex<Vec<(u64, bool)>>,
    pub identifies: Mutex<Vec<u64>>,
    pub accept: AtomicBool,
}

impl Recorder {
    pub fn new() -> Arc<Self> {
        Arc::new(Recorder {
            writes: Mutex::new(Vec::new()),
            identifies: Mutex::new(Vec::new()),
            accept: AtomicBool::new(true),
        })
    }
}

impl HapCallback for Recorder {
    fn on_write(&self, aid: u64, value: bool) -> bool {
        self.writes.lock().unwrap().push((aid, value));
        self.accept.load(Ordering::SeqCst)
    }
    fn on_identify(&self, aid: u64) {
        self.identifies.lock().unwrap().push(aid);
    }
}

pub fn sample_accs() -> Vec<AccessoryDef> {
    let mk = |aid, name: &str, model: &str, serial: &str, kind, on| AccessoryDef {
        aid,
        name: name.into(),
        model: model.into(),
        serial: serial.into(),
        kind,
        on,
    };
    vec![
        mk(
            1,
            "Frigate Notify",
            "FNP-Bridge",
            "FNP-BRIDGE-1",
            AccessoryKind::Bridge,
            false,
        ),
        mk(
            2,
            "全局通知",
            "FNP-Switch",
            "FNP-global",
            AccessoryKind::Switch,
            true,
        ),
        mk(
            10,
            "Front Door",
            "FNP-Switch",
            "FNP-camera_front_door",
            AccessoryKind::Switch,
            false,
        ),
        mk(
            100,
            "Night Mode",
            "FNP-Switch",
            "FNP-night_mode",
            AccessoryKind::Switch,
            true,
        ),
        mk(
            101,
            "Away",
            "FNP-Scene",
            "FNP-SCENE-away",
            AccessoryKind::Scene,
            false,
        ),
        mk(
            102,
            "front_door motion",
            "FNP-MotionSensor",
            "FNP-SENSOR-front_door",
            AccessoryKind::MotionSensor,
            false,
        ),
        // The sample store's final state is the generator's "extra"
        // variant: aid 103 present, c#=3, configHash over all seven.
        mk(
            103,
            "Porch",
            "FNP-Switch",
            "FNP-porch",
            AccessoryKind::Switch,
            true,
        ),
    ]
}

pub async fn start(dir: &Path, accs: Vec<AccessoryDef>, cb: Arc<Recorder>) -> HapHandle {
    let mut cfg = HapConfig::new(dir.to_path_buf(), "0.27.0");
    cfg.port = 0;
    cfg.mdns = false;
    HapHandle::start(cfg, accs, cb).await.unwrap()
}

pub async fn start_err(dir: &Path, accs: Vec<AccessoryDef>) -> String {
    let mut cfg = HapConfig::new(dir.to_path_buf(), "0.27.0");
    cfg.port = 0;
    cfg.mdns = false;
    match HapHandle::start(cfg, accs, Recorder::new()).await {
        Ok(h) => {
            h.shutdown().await;
            panic!("expected startup to be refused");
        }
        Err(e) => e.to_string(),
    }
}

pub fn sample_accessory_pairing() -> AccessoryPairing {
    let ltpk: [u8; 32] = B64.decode(SAMPLE_LTPK_B64).unwrap().try_into().unwrap();
    AccessoryPairing {
        pairing_id: SAMPLE_BRIDGE_ID.to_string(),
        ltpk,
    }
}

pub fn ctrl(id: &str, seed: u8) -> ControllerKeypair {
    ControllerKeypair::from_seed(id.to_string(), [seed; 32])
}

// ------------------------------------------------------------------
// controller connection
// ------------------------------------------------------------------

pub struct Conn {
    stream: TcpStream,
    host: String,
    buf: Vec<u8>,
    keys: Option<SessionKeys>,
    rd_ctr: u64,
    wr_ctr: u64,
}

fn http_complete(buf: &[u8]) -> Option<(usize, usize)> {
    let s = String::from_utf8_lossy(buf);
    let head_end = s.find("\r\n\r\n")? + 4;
    let mut clen = 0usize;
    for line in s[..head_end].lines() {
        if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
            clen = v.trim().parse().unwrap_or(0);
        }
    }
    if buf.len() >= head_end + clen {
        Some((head_end, head_end + clen))
    } else {
        None
    }
}

impl Conn {
    pub fn connect(port: u16) -> Self {
        let addr = format!("127.0.0.1:{port}");
        let stream = TcpStream::connect(&addr).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        Conn {
            stream,
            host: addr,
            buf: Vec::new(),
            keys: None,
            rd_ctr: 0,
            wr_ctr: 0,
        }
    }

    fn fill(&mut self) -> bool {
        if let Some(keys) = &self.keys {
            let mut hdr = [0u8; 2];
            if self.stream.read_exact(&mut hdr).is_err() {
                return false;
            }
            let len = u16::from_le_bytes(hdr) as usize;
            let mut ct = vec![0u8; len + 16];
            if self.stream.read_exact(&mut ct).is_err() {
                return false;
            }
            let mut nonce = [0u8; 12];
            nonce[4..].copy_from_slice(&self.rd_ctr.to_le_bytes());
            self.rd_ctr += 1;
            match ChaCha20Poly1305::new((&keys.read_key).into()).decrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: &ct,
                    aad: &hdr,
                },
            ) {
                Ok(pt) => {
                    self.buf.extend_from_slice(&pt);
                    true
                }
                Err(_) => false,
            }
        } else {
            let mut chunk = [0u8; 8192];
            match self.stream.read(&mut chunk) {
                Ok(0) | Err(_) => false,
                Ok(n) => {
                    self.buf.extend_from_slice(&chunk[..n]);
                    true
                }
            }
        }
    }

    /// Returns (status line, body). Status line is `<closed>` when
    /// the accessory dropped the connection.
    pub fn request(
        &mut self,
        method: &str,
        path: &str,
        ctype: &str,
        body: &[u8],
    ) -> (String, Vec<u8>) {
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n\r\n",
            self.host,
            body.len()
        );
        let mut plain = head.into_bytes();
        plain.extend_from_slice(body);
        let sent = if let Some(keys) = &self.keys {
            let mut ok = true;
            for chunk in plain.chunks(1024) {
                let hdr = (chunk.len() as u16).to_le_bytes();
                let mut nonce = [0u8; 12];
                nonce[4..].copy_from_slice(&self.wr_ctr.to_le_bytes());
                self.wr_ctr += 1;
                let ct = ChaCha20Poly1305::new((&keys.write_key).into())
                    .encrypt(
                        Nonce::from_slice(&nonce),
                        Payload {
                            msg: chunk,
                            aad: &hdr,
                        },
                    )
                    .unwrap();
                ok =
                    ok && self.stream.write_all(&hdr).is_ok() && self.stream.write_all(&ct).is_ok();
            }
            ok
        } else {
            self.stream.write_all(&plain).is_ok()
        };
        if !sent || self.stream.flush().is_err() {
            return ("<closed>".into(), Vec::new());
        }
        self.read_response()
    }

    pub fn read_response(&mut self) -> (String, Vec<u8>) {
        loop {
            if let Some((head_end, total)) = http_complete(&self.buf) {
                let status = String::from_utf8_lossy(&self.buf[..head_end])
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_string();
                let body = self.buf[head_end..total].to_vec();
                self.buf.drain(..total);
                return (status, body);
            }
            if !self.fill() {
                return ("<closed>".into(), Vec::new());
            }
        }
    }

    pub fn post_tlv(&mut self, path: &str, body: &[u8]) -> Vec<u8> {
        self.request("POST", path, "application/pairing+tlv8", body)
            .1
    }

    pub fn get_json(&mut self, path: &str) -> (String, serde_json::Value) {
        let (status, body) = self.request("GET", path, "application/hap+json", b"");
        let value = serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
        (status, value)
    }

    pub fn put_json(&mut self, path: &str, body: &str) -> (String, Vec<u8>) {
        self.request("PUT", path, "application/hap+json", body.as_bytes())
    }

    pub fn pair_setup(
        &mut self,
        pin: &str,
        controller: &ControllerKeypair,
    ) -> Result<AccessoryPairing, String> {
        let mut client =
            PairSetupClient::new(pin, controller.clone()).map_err(|e| format!("{e:?}"))?;
        let mut req = client.start();
        loop {
            let resp = self.post_tlv("/pair-setup", &req);
            match client.handle(&resp).map_err(|e| format!("{e:?}"))? {
                PairSetupStep::Send(next) => req = next,
                PairSetupStep::Done(p) => return Ok(p),
            }
        }
    }

    pub fn pair_verify(
        &mut self,
        controller: &ControllerKeypair,
        accessory: &AccessoryPairing,
    ) -> Result<(), String> {
        let mut client = PairVerifyClient::new(controller, accessory);
        let mut req = client.start();
        loop {
            let resp = self.post_tlv("/pair-verify", &req);
            match client.handle(&resp).map_err(|e| format!("{e:?}"))? {
                PairVerifyStep::Send(next) => req = next,
                PairVerifyStep::Done(keys) => {
                    self.keys = Some(keys);
                    return Ok(());
                }
            }
        }
    }

    /// Raw pair-setup M1; returns the M2/error TLV body.
    pub fn pair_setup_m1(&mut self) -> Vec<u8> {
        self.post_tlv("/pair-setup", &[0x06, 0x01, 0x01, 0x00, 0x01, 0x00])
    }

    pub fn list_pairings(&mut self) -> Vec<(String, [u8; 32], u8)> {
        // Method=5, State=1 (Identifier omitted: our server tolerates
        // it; brutella/hap requires it, Apple sends it).
        let resp = self.post_tlv("/pairings", &[0x00, 0x01, 0x05, 0x06, 0x01, 0x01]);
        parse_list(&resp)
    }

    pub fn add_pairing(&mut self, id: &str, ltpk: &[u8; 32], admin: bool) -> Vec<u8> {
        let mut body = Vec::new();
        let mut w = hap_tlv8::Tlv8Writer::new(&mut body);
        w.push_u8(0x06, 1);
        w.push_u8(0x00, 3);
        w.push(0x01, id.as_bytes());
        w.push(0x03, ltpk);
        w.push_u8(0x0B, if admin { 1 } else { 0 });
        let _ = w;
        self.post_tlv("/pairings", &body)
    }

    pub fn remove_pairing(&mut self, id: &str) -> Vec<u8> {
        let mut body = Vec::new();
        let mut w = hap_tlv8::Tlv8Writer::new(&mut body);
        w.push_u8(0x06, 1);
        w.push_u8(0x00, 4);
        w.push(0x01, id.as_bytes());
        let _ = w;
        self.post_tlv("/pairings", &body)
    }
}

pub fn parse_list(resp: &[u8]) -> Vec<(String, [u8; 32], u8)> {
    let items = hap_tlv8::Tlv8Reader::parse(resp).expect("list-pairings TLV parses");
    // Go parity: no State TLV in the list reply.
    assert!(
        items.iter().all(|(ty, _)| *ty != 0x06),
        "list-pairings must not carry a State TLV: {items:?}"
    );
    assert!(
        items.iter().all(|(ty, _)| *ty != 0x07),
        "list-pairings returned an error: {items:?}"
    );
    let mut out = Vec::new();
    let (mut id, mut key, mut perm) = (None, None, None);
    for (ty, value) in &items {
        match *ty {
            0xFF => {
                out.push((
                    id.take().unwrap(),
                    key.take().unwrap(),
                    perm.take().unwrap(),
                ));
            }
            0x01 => id = Some(String::from_utf8(value.clone()).unwrap()),
            0x03 => key = Some(<[u8; 32]>::try_from(value.as_slice()).unwrap()),
            0x0B => perm = Some(value[0]),
            other => panic!("unexpected TLV type {other} in list reply"),
        }
    }
    if let (Some(id), Some(key), Some(perm)) = (id, key, perm) {
        out.push((id, key, perm));
    }
    out
}

pub fn tlv_error(resp: &[u8]) -> Option<u8> {
    let items = hap_tlv8::Tlv8Reader::parse(resp).ok()?;
    items
        .iter()
        .find(|(ty, _)| *ty == 0x07)
        .and_then(|(_, v)| v.first().copied())
}
