//! TCP protocol server: HTTP/1.1 subset tolerant of a missing Host
//! header, Pair-Setup/Pair-Verify, ChaCha20-Poly1305 record layer,
//! characteristics, pairings, EVENT push. Hardening: bounded head /
//! body / frame sizes, read and write timeouts, pair-setup
//! single-flight with failure backoff, authorization gates on every
//! data endpoint, no panics on malformed TLV/HTTP/frames.

use crate::accessory::{AccessoryKind, IID_IDENTIFY, IID_VALUE, accessories_json};
use crate::store;
use crate::{Inner, SessionHandle, WriteOutcome, WriterMsg, lock};
use chacha20poly1305::{
    ChaCha20Poly1305, Nonce,
    aead::{Aead, KeyInit, Payload},
};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hap_crypto::HapPairSetupSrpServer;
use hap_tlv8::{Tlv8Map, Tlv8Writer};
use hkdf::Hkdf;
use rand_core::{OsRng, RngCore};
use sha2::Sha512;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};

// TLV8 types (HAP spec kTLVType).
const T_METHOD: u8 = 0x00;
const T_ID: u8 = 0x01;
const T_SALT: u8 = 0x02;
const T_PUB: u8 = 0x03;
const T_PROOF: u8 = 0x04;
const T_ENC: u8 = 0x05;
const T_STATE: u8 = 0x06;
const T_ERROR: u8 = 0x07;
const T_SIG: u8 = 0x0A;
const T_PERM: u8 = 0x0B;

// TLV error codes (kTLVError).
const E_UNKNOWN: u8 = 1;
const E_AUTH: u8 = 2;
const E_BACKOFF: u8 = 3;
const E_MAX_PEERS: u8 = 4;
const E_UNAVAILABLE: u8 = 6;
const E_BUSY: u8 = 7;

// HAP JSON status codes.
const S_INSUFFICIENT: i64 = -70401;
const S_COMM_FAILURE: i64 = -70402;
const S_READ_ONLY: i64 = -70404;
const S_WRITE_ONLY: i64 = -70405;
const S_NO_NOTIFY: i64 = -70406;
const S_NOT_EXIST: i64 = -70409;
const S_INVALID: i64 = -70410;

const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 64 * 1024;
const MAX_FRAME_PLAIN: usize = 8192;
const MAX_SESSIONS: usize = 64;
const MAX_PAIRINGS: usize = 64;
const UNAUTH_READ_TIMEOUT: Duration = Duration::from_secs(30);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

// ------------------------------------------------------------------
// crypto helpers
// ------------------------------------------------------------------

fn hkdf(ikm: &[u8], salt: &[u8], info: &[u8]) -> [u8; 32] {
    let h = Hkdf::<Sha512>::new(Some(salt), ikm);
    let mut out = [0u8; 32];
    // 32 bytes is always a valid HKDF-SHA512 output length.
    let _ = h.expand(info, &mut out);
    out
}

fn nonce_label(label: &[u8]) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[12 - label.len()..].copy_from_slice(label);
    n
}

fn seal(key: &[u8; 32], nonce: [u8; 12], aad: &[u8], pt: &[u8]) -> Vec<u8> {
    ChaCha20Poly1305::new(key.into())
        .encrypt(Nonce::from_slice(&nonce), Payload { msg: pt, aad })
        .unwrap_or_default()
}

fn open(key: &[u8; 32], nonce: [u8; 12], aad: &[u8], ct: &[u8]) -> Option<Vec<u8>> {
    ChaCha20Poly1305::new(key.into())
        .decrypt(Nonce::from_slice(&nonce), Payload { msg: ct, aad })
        .ok()
}

fn tlv(items: &[(u8, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut w = Tlv8Writer::new(&mut out);
    for (t, v) in items {
        if v.len() == 1 && matches!(*t, T_STATE | T_ERROR | T_METHOD | T_PERM) {
            w.push_u8(*t, v[0]);
        } else {
            w.push(*t, v);
        }
    }
    out
}

fn err_tlv(state: u8, code: u8) -> Vec<u8> {
    tlv(&[(T_STATE, &[state]), (T_ERROR, &[code])])
}

// ------------------------------------------------------------------
// HTTP subset
// ------------------------------------------------------------------

#[derive(Debug)]
struct Request {
    method: String,
    path: String,
    body: Vec<u8>,
}

enum Parse {
    Incomplete,
    Bad(u16),
    Done(Request, usize),
}

fn parse_http(buf: &[u8]) -> Parse {
    let Some(head_end) = find_subslice(buf, b"\r\n\r\n").map(|i| i + 4) else {
        return if buf.len() > MAX_HEAD {
            Parse::Bad(431)
        } else {
            Parse::Incomplete
        };
    };
    if head_end > MAX_HEAD {
        return Parse::Bad(431);
    }
    let head = String::from_utf8_lossy(&buf[..head_end]);
    let mut lines = head.lines();
    let Some(request_line) = lines.next() else {
        return Parse::Bad(400);
    };
    let mut parts = request_line.split_whitespace();
    let (Some(method), Some(path), Some(version)) = (parts.next(), parts.next(), parts.next())
    else {
        return Parse::Bad(400);
    };
    if parts.next().is_some()
        || method.is_empty()
        || method.len() > 16
        || !method.bytes().all(|b| b.is_ascii_uppercase())
        || !path.starts_with('/')
        || path.len() > 4096
        || !matches!(version, "HTTP/1.1" | "HTTP/1.0")
    {
        return Parse::Bad(400);
    }
    let mut content_length: Option<usize> = None;
    let mut header_count = 0usize;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        header_count += 1;
        if header_count > 64 {
            return Parse::Bad(431);
        }
        let Some((name, value)) = line.split_once(':') else {
            return Parse::Bad(400);
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim();
        match name.as_str() {
            "content-length" => {
                let Ok(n) = value.parse::<usize>() else {
                    return Parse::Bad(400);
                };
                if content_length.is_some_and(|prev| prev != n) {
                    return Parse::Bad(400);
                }
                content_length = Some(n);
            }
            // Chunked request bodies are not part of HAP; refusing
            // them closes a request-smuggling shape.
            "transfer-encoding" => return Parse::Bad(400),
            _ => {}
        }
    }
    let body_len = content_length.unwrap_or(0);
    if body_len > MAX_BODY {
        return Parse::Bad(413);
    }
    if buf.len() < head_end + body_len {
        return Parse::Incomplete;
    }
    Parse::Done(
        Request {
            method: method.to_string(),
            path: path.to_string(),
            body: buf[head_end..head_end + body_len].to_vec(),
        },
        head_end + body_len,
    )
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn http_response(status: &str, content_type: &str, body: &[u8]) -> Vec<u8> {
    let mut r = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    r.extend_from_slice(body);
    r
}

fn json_error(status_code: i64) -> Vec<u8> {
    http_response(
        "400 Bad Request",
        "application/hap+json",
        format!("{{\"status\":{status_code}}}").as_bytes(),
    )
}

fn tlv_response(body: Vec<u8>) -> Vec<u8> {
    http_response("200 OK", "application/pairing+tlv8", &body)
}

// ------------------------------------------------------------------
// connection handling
// ------------------------------------------------------------------

pub(crate) async fn accept_loop(inner: Arc<Inner>, listener: tokio::net::TcpListener) {
    let mut shutdown_rx = inner.shutdown_tx.subscribe();
    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => break,
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _peer)) => {
                        // Reserve the session slot under the same
                        // lock as the cap check, so a connection
                        // burst cannot overshoot MAX_SESSIONS
                        // between accept and insert (review P2-2).
                        let sid = inner.next_session.fetch_add(1, Ordering::SeqCst);
                        let (tx, rx) = mpsc::channel::<WriterMsg>(64);
                        let (close_tx, close_rx) = watch::channel(false);
                        {
                            let mut sessions = lock(&inner.sessions);
                            if sessions.len() >= MAX_SESSIONS {
                                tracing::warn!("homekit session cap reached; dropping connection");
                                continue;
                            }
                            sessions.insert(
                                sid,
                                SessionHandle {
                                    controller_id: None,
                                    tx: tx.clone(),
                                    subs: HashSet::new(),
                                    close_tx,
                                },
                            );
                        }
                        tokio::spawn(handle_conn(inner.clone(), stream, sid, tx, rx, close_rx));
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "homekit accept failed");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
            }
        }
    }
}

struct PvState {
    shared: [u8; 32],
    ctrl_eph: [u8; 32],
    acc_eph: [u8; 32],
}

#[derive(Default)]
struct Proto {
    srp: Option<HapPairSetupSrpServer>,
    srp_key: Option<Vec<u8>>,
    pv: Option<PvState>,
    controller_id: Option<String>,
    verify_failures: u32,
    setup_m1_count: u32,
}

enum Effect {
    RefreshMdns,
    CloseController(String),
    CloseAuthorized,
}

struct Outcome {
    response: Vec<u8>,
    /// (accessory read key, accessory write key, controller id)
    upgrade: Option<([u8; 32], [u8; 32], String)>,
    effects: Vec<Effect>,
    close_after: bool,
}

impl Outcome {
    fn simple(response: Vec<u8>) -> Self {
        Outcome {
            response,
            upgrade: None,
            effects: Vec::new(),
            close_after: false,
        }
    }
}

/// Releases the session slot and any pair-setup claim on drop —
/// including panic unwind in dispatch/callback — so neither the
/// 64-session cap nor the single-flight setup claim can leak
/// until restart (review P2-2). A claim still held at disconnect
/// means pair-setup was abandoned after M1: that counts toward
/// the failure backoff, otherwise M1-and-drop could retrigger
/// SRP construction and squat the claim indefinitely (P2-1).
struct ConnGuard {
    inner: Arc<Inner>,
    sid: u64,
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        let abandoned = lock(&self.inner.setup_gate)
            .in_flight
            .map(|(owner, _)| owner)
            == Some(self.sid);
        if abandoned {
            setup_failure(&self.inner, self.sid);
        }
        lock(&self.inner.sessions).remove(&self.sid);
    }
}

async fn handle_conn(
    inner: Arc<Inner>,
    stream: TcpStream,
    sid: u64,
    tx: mpsc::Sender<WriterMsg>,
    rx: mpsc::Receiver<WriterMsg>,
    mut close_rx: watch::Receiver<bool>,
) {
    let _guard = ConnGuard {
        inner: inner.clone(),
        sid,
    };
    let _ = stream.set_nodelay(true);
    let (mut read_half, write_half) = stream.into_split();
    let mut writer = tokio::spawn(writer_task(write_half, rx));

    let mut proto = Proto::default();
    let mut buf: Vec<u8> = Vec::new();
    let connected_at = std::time::Instant::now();
    // (accessory read key, frame counter) once pair-verify completes.
    let mut decrypt: Option<([u8; 32], u64)> = None;

    'conn: loop {
        // Read one full HTTP request (plaintext or record-framed).
        let request = loop {
            match parse_http(&buf) {
                Parse::Done(req, consumed) => {
                    buf.drain(..consumed);
                    break req;
                }
                Parse::Bad(status) => {
                    let body = format!("{{\"status\":{S_INVALID}}}");
                    let resp = http_response(
                        &format!("{status} Bad Request"),
                        "application/hap+json",
                        body.as_bytes(),
                    );
                    let msg = if decrypt.is_some() {
                        WriterMsg::Encrypted(resp)
                    } else {
                        WriterMsg::Plain(resp)
                    };
                    let _ = tx.try_send(msg);
                    break 'conn;
                }
                Parse::Incomplete => {}
            }
            if buf.len() > MAX_HEAD + MAX_BODY {
                break 'conn;
            }
            // Unauthenticated connections must finish pairing/
            // verify within a bounded window (slow-loris bound);
            // authenticated hub connections may idle indefinitely.
            if decrypt.is_none() && connected_at.elapsed() > Duration::from_secs(180) {
                break 'conn;
            }
            let read_result = if let Some((key, counter)) = decrypt.as_mut() {
                read_frame(&mut read_half, key, counter, &mut close_rx).await
            } else {
                read_plain(&mut read_half, &mut close_rx).await
            };
            match read_result {
                Some(bytes) => buf.extend_from_slice(&bytes),
                None => break 'conn,
            }
        };

        let outcome = dispatch(&inner, sid, &mut proto, decrypt.is_some(), &request);
        let msg = if decrypt.is_some() {
            WriterMsg::Encrypted(outcome.response)
        } else {
            WriterMsg::Plain(outcome.response)
        };
        if tx.try_send(msg).is_err() {
            break;
        }
        if let Some((read_key, write_key, controller_id)) = outcome.upgrade {
            // The pairing may have been forgotten/removed while
            // pair-verify was in flight; never upgrade a session
            // whose pairing no longer exists.
            let still_paired = lock(&inner.state)
                .pairings
                .iter()
                .any(|p| p.name == controller_id);
            if !still_paired {
                tracing::warn!("homekit pair-verify raced pairing removal; closing session");
                break;
            }
            if tx.try_send(WriterMsg::Upgrade(write_key)).is_err() {
                break;
            }
            decrypt = Some((read_key, 0));
            if let Some(session) = lock(&inner.sessions).get_mut(&sid) {
                session.controller_id = Some(controller_id);
            }
        }
        for effect in outcome.effects {
            match effect {
                Effect::RefreshMdns => inner.refresh_mdns(),
                Effect::CloseController(id) => inner.close_sessions_for(&id, Some(sid)),
                Effect::CloseAuthorized => inner.close_authorized_sessions(),
            }
        }
        if outcome.close_after {
            break;
        }
    }

    // Session slot + setup claim are released by ConnGuard.
    let _ = tx.try_send(WriterMsg::Close);
    drop(tx);
    // Let the writer flush queued responses (e.g. a 413 or the M2 of
    // a self-remove) before tearing the socket down.
    if tokio::time::timeout(Duration::from_secs(2), &mut writer)
        .await
        .is_err()
    {
        writer.abort();
    }
}

async fn writer_task(
    mut write_half: tokio::net::tcp::OwnedWriteHalf,
    mut rx: mpsc::Receiver<WriterMsg>,
) {
    let mut key: Option<[u8; 32]> = None;
    let mut counter: u64 = 0;
    while let Some(msg) = rx.recv().await {
        match msg {
            WriterMsg::Plain(bytes) => {
                if !write_all_timeout(&mut write_half, &bytes).await {
                    break;
                }
            }
            WriterMsg::Encrypted(bytes) => {
                let Some(k) = key else { break };
                let mut ok = true;
                for chunk in bytes.chunks(1024) {
                    let hdr = (chunk.len() as u16).to_le_bytes();
                    let mut nonce = [0u8; 12];
                    nonce[4..].copy_from_slice(&counter.to_le_bytes());
                    counter = counter.wrapping_add(1);
                    let ct = seal(&k, nonce, &hdr, chunk);
                    if !write_all_timeout(&mut write_half, &hdr).await
                        || !write_all_timeout(&mut write_half, &ct).await
                    {
                        ok = false;
                        break;
                    }
                }
                if !ok {
                    break;
                }
            }
            WriterMsg::Upgrade(k) => {
                key = Some(k);
                counter = 0;
            }
            WriterMsg::Close => break,
        }
        if tokio::time::timeout(WRITE_TIMEOUT, write_half.flush())
            .await
            .map(|r| r.is_err())
            .unwrap_or(true)
        {
            break;
        }
    }
    let _ = write_half.shutdown().await;
}

async fn write_all_timeout(w: &mut tokio::net::tcp::OwnedWriteHalf, bytes: &[u8]) -> bool {
    matches!(
        tokio::time::timeout(WRITE_TIMEOUT, w.write_all(bytes)).await,
        Ok(Ok(()))
    )
}

async fn read_plain(
    read_half: &mut tokio::net::tcp::OwnedReadHalf,
    close_rx: &mut watch::Receiver<bool>,
) -> Option<Vec<u8>> {
    let mut chunk = [0u8; 8192];
    tokio::select! {
        _ = close_rx.changed() => None,
        result = tokio::time::timeout(UNAUTH_READ_TIMEOUT, read_half.read(&mut chunk)) => {
            match result {
                Ok(Ok(n)) if n > 0 => Some(chunk[..n].to_vec()),
                _ => None,
            }
        }
    }
}

async fn read_frame(
    read_half: &mut tokio::net::tcp::OwnedReadHalf,
    key: &[u8; 32],
    counter: &mut u64,
    close_rx: &mut watch::Receiver<bool>,
) -> Option<Vec<u8>> {
    // Authenticated long-lived connections (hubs) may idle for a long
    // time; only an explicit close or a broken frame ends them. Each
    // individual frame read is still time-bounded once started by
    // the write-side/queue limits and TCP itself.
    let mut hdr = [0u8; 2];
    tokio::select! {
        _ = close_rx.changed() => return None,
        result = read_half.read_exact(&mut hdr) => {
            result.ok()?;
        }
    }
    let len = u16::from_le_bytes(hdr) as usize;
    if len == 0 || len > MAX_FRAME_PLAIN {
        return None;
    }
    let mut ct = vec![0u8; len + 16];
    tokio::select! {
        _ = close_rx.changed() => return None,
        result = tokio::time::timeout(UNAUTH_READ_TIMEOUT, read_half.read_exact(&mut ct)) => {
            result.ok()?.ok()?;
        }
    }
    let mut nonce = [0u8; 12];
    nonce[4..].copy_from_slice(&counter.to_le_bytes());
    *counter = counter.wrapping_add(1);
    open(key, nonce, &hdr, &ct)
}

// ------------------------------------------------------------------
// dispatch
// ------------------------------------------------------------------

fn dispatch(
    inner: &Arc<Inner>,
    sid: u64,
    proto: &mut Proto,
    encrypted: bool,
    req: &Request,
) -> Outcome {
    let path = req.path.split('?').next().unwrap_or("");
    let authorized = encrypted && proto.controller_id.is_some();
    match (req.method.as_str(), path) {
        ("POST", "/pair-setup") if !encrypted => pair_setup(inner, sid, proto, &req.body),
        ("POST", "/pair-verify") if !encrypted => pair_verify(inner, proto, &req.body),
        ("POST", "/identify") => identify(inner, proto, authorized),
        ("POST", "/pairings") => {
            if authorized {
                pairings(inner, sid, proto, &req.body)
            } else {
                Outcome::simple(json_error(S_INSUFFICIENT))
            }
        }
        ("GET", "/accessories") => {
            if authorized {
                let st = lock(&inner.state);
                let body = accessories_json(&st.accessories, &inner.cfg.firmware);
                Outcome::simple(http_response(
                    "200 OK",
                    "application/hap+json",
                    body.as_bytes(),
                ))
            } else {
                Outcome::simple(json_error(S_INSUFFICIENT))
            }
        }
        ("GET", "/characteristics") => {
            if authorized {
                get_characteristics(inner, &req.path)
            } else {
                Outcome::simple(json_error(S_INSUFFICIENT))
            }
        }
        ("PUT", "/characteristics") => {
            if authorized {
                put_characteristics(inner, sid, &req.body)
            } else {
                Outcome::simple(json_error(S_INSUFFICIENT))
            }
        }
        ("PUT", "/prepare") => {
            if authorized {
                // Timed-write prepare: no characteristic here requires
                // timed writes, so acknowledge without state.
                Outcome::simple(http_response(
                    "200 OK",
                    "application/hap+json",
                    b"{\"status\":0}",
                ))
            } else {
                Outcome::simple(json_error(S_INSUFFICIENT))
            }
        }
        _ => Outcome::simple(http_response(
            "404 Not Found",
            "application/hap+json",
            format!("{{\"status\":{S_NOT_EXIST}}}").as_bytes(),
        )),
    }
}

fn identify(inner: &Arc<Inner>, proto: &Proto, authorized: bool) -> Outcome {
    let discoverable = lock(&inner.state).discoverable();
    if discoverable || authorized {
        inner.callback.on_identify(1);
        Outcome::simple(http_response("204 No Content", "application/hap+json", b""))
    } else {
        let _ = proto;
        Outcome::simple(json_error(S_INSUFFICIENT))
    }
}

// ------------------------------------------------------------------
// pair-setup
// ------------------------------------------------------------------

fn setup_failure(inner: &Arc<Inner>, sid: u64) {
    let mut gate = lock(&inner.setup_gate);
    if gate.in_flight.map(|(owner, _)| owner) == Some(sid) {
        gate.in_flight = None;
    }
    gate.consecutive_failures = gate.consecutive_failures.saturating_add(1);
    // First two failures are free (a typo on the phone), then
    // exponential backoff 1s, 2s, 4s … capped at 60s.
    if gate.consecutive_failures > 2 {
        let shift = (gate.consecutive_failures - 3).min(6);
        let secs = 1u64 << shift;
        gate.backoff_until = Some(std::time::Instant::now() + Duration::from_secs(secs.min(60)));
    }
}

fn pair_setup(inner: &Arc<Inner>, sid: u64, proto: &mut Proto, body: &[u8]) -> Outcome {
    let Ok(map) = Tlv8Map::parse(body) else {
        return Outcome::simple(tlv_response(err_tlv(2, E_UNKNOWN)));
    };
    let state = map.get_u8(T_STATE).ok().flatten().unwrap_or(0);
    match state {
        1 => {
            proto.setup_m1_count += 1;
            if proto.setup_m1_count > 5 {
                // SRP server construction is the expensive step;
                // cap M1s per connection.
                let mut outcome = Outcome::simple(tlv_response(err_tlv(2, E_BUSY)));
                outcome.close_after = true;
                return outcome;
            }
            let (pin, generation, discoverable) = {
                let st = lock(&inner.state);
                (st.pin.clone(), st.generation, st.discoverable())
            };
            if !discoverable {
                // Already paired, or the store is quarantined:
                // pair-setup is closed either way.
                return Outcome::simple(tlv_response(err_tlv(2, E_UNAVAILABLE)));
            }
            {
                let mut gate = lock(&inner.setup_gate);
                if let Some(until) = gate.backoff_until {
                    if std::time::Instant::now() < until {
                        return Outcome::simple(tlv_response(err_tlv(2, E_BACKOFF)));
                    }
                    gate.backoff_until = None;
                }
                match gate.in_flight {
                    Some((owner, _)) if owner != sid => {
                        return Outcome::simple(tlv_response(err_tlv(2, E_BUSY)));
                    }
                    _ => gate.in_flight = Some((sid, generation)),
                }
            }
            match HapPairSetupSrpServer::new(&pin) {
                Ok((srp, salt)) => {
                    let b = srp.b_pub_bytes();
                    proto.srp = Some(srp);
                    proto.srp_key = None;
                    Outcome::simple(tlv_response(tlv(&[
                        (T_STATE, &[2]),
                        (T_SALT, &salt),
                        (T_PUB, &b),
                    ])))
                }
                Err(_) => {
                    setup_failure(inner, sid);
                    Outcome::simple(tlv_response(err_tlv(2, E_UNKNOWN)))
                }
            }
        }
        3 => {
            let Some(srp) = proto.srp.as_ref() else {
                return Outcome::simple(tlv_response(err_tlv(4, E_UNKNOWN)));
            };
            let a = map.get(T_PUB).unwrap_or(&[]);
            let proof = map.get(T_PROOF).unwrap_or(&[]);
            if a.is_empty() || a.len() > 512 || proof.len() > 128 {
                setup_failure(inner, sid);
                proto.srp = None;
                return Outcome::simple(tlv_response(err_tlv(4, E_AUTH)));
            }
            match srp.verify_m1_prove_m2(a, proof) {
                Ok(m2) => {
                    proto.srp_key = srp.session_key(a).ok();
                    if proto.srp_key.is_none() {
                        setup_failure(inner, sid);
                        proto.srp = None;
                        return Outcome::simple(tlv_response(err_tlv(4, E_AUTH)));
                    }
                    Outcome::simple(tlv_response(tlv(&[(T_STATE, &[4]), (T_PROOF, &m2)])))
                }
                Err(_) => {
                    tracing::warn!("homekit pair-setup proof rejected (wrong setup code?)");
                    setup_failure(inner, sid);
                    proto.srp = None;
                    Outcome::simple(tlv_response(err_tlv(4, E_AUTH)))
                }
            }
        }
        5 => pair_setup_m5(inner, sid, proto, &map),
        _ => Outcome::simple(tlv_response(err_tlv(state.saturating_add(1), E_UNKNOWN))),
    }
}

fn pair_setup_m5(inner: &Arc<Inner>, sid: u64, proto: &mut Proto, map: &Tlv8Map) -> Outcome {
    let fail = |inner: &Arc<Inner>, proto: &mut Proto| {
        setup_failure(inner, sid);
        proto.srp = None;
        proto.srp_key = None;
        Outcome::simple(tlv_response(err_tlv(6, E_AUTH)))
    };
    let Some(k) = proto.srp_key.clone() else {
        return fail(inner, proto);
    };
    // The claim must still be ours; capture the generation it was
    // claimed under. The authoritative re-check happens inside
    // the commit lock below (forget/reset bump the generation
    // under the same state lock).
    let claimed_gen = {
        let gate = lock(&inner.setup_gate);
        match gate.in_flight {
            Some((owner, claimed_gen)) if owner == sid => claimed_gen,
            _ => return fail(inner, proto),
        }
    };
    let enc_key = hkdf(&k, b"Pair-Setup-Encrypt-Salt", b"Pair-Setup-Encrypt-Info");
    let Some(pt) = open(
        &enc_key,
        nonce_label(b"PS-Msg05"),
        b"",
        map.get(T_ENC).unwrap_or(&[]),
    ) else {
        return fail(inner, proto);
    };
    let Ok(sub) = Tlv8Map::parse(&pt) else {
        return fail(inner, proto);
    };
    let Some(ctrl_id) = sub
        .get(T_ID)
        .and_then(|b| std::str::from_utf8(b).ok())
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .map(|s| s.to_string())
    else {
        return fail(inner, proto);
    };
    let Some(ltpk) = sub.get(T_PUB).and_then(|b| <[u8; 32]>::try_from(b).ok()) else {
        return fail(inner, proto);
    };
    let Some(sig) = sub.get(T_SIG).and_then(|b| <[u8; 64]>::try_from(b).ok()) else {
        return fail(inner, proto);
    };
    let ios_x = hkdf(
        &k,
        b"Pair-Setup-Controller-Sign-Salt",
        b"Pair-Setup-Controller-Sign-Info",
    );
    let mut signed = ios_x.to_vec();
    signed.extend_from_slice(ctrl_id.as_bytes());
    signed.extend_from_slice(&ltpk);
    let verified = VerifyingKey::from_bytes(&ltpk)
        .map(|vk| vk.verify(&signed, &Signature::from_bytes(&sig)).is_ok())
        .unwrap_or(false);
    if !verified {
        tracing::warn!("homekit pair-setup controller signature rejected");
        return fail(inner, proto);
    }

    let pairing = store::Pairing {
        name: ctrl_id.clone(),
        public_key: ltpk,
        admin: true,
    };
    let (bridge_id, seed) = match commit_setup_pairing(inner, claimed_gen, pairing) {
        Ok(pair) => pair,
        Err(e) => {
            tracing::error!(error = %e, "homekit pair-setup commit rejected");
            return fail(inner, proto);
        }
    };
    {
        let mut gate = lock(&inner.setup_gate);
        gate.in_flight = None;
        gate.consecutive_failures = 0;
        gate.backoff_until = None;
    }
    proto.srp = None;
    proto.srp_key = None;
    tracing::info!(controller = %ctrl_id, "homekit paired new admin controller");

    let signing = SigningKey::from_bytes(&seed);
    let acc_x = hkdf(
        &k,
        b"Pair-Setup-Accessory-Sign-Salt",
        b"Pair-Setup-Accessory-Sign-Info",
    );
    let mut signed = acc_x.to_vec();
    signed.extend_from_slice(bridge_id.as_bytes());
    signed.extend_from_slice(signing.verifying_key().as_bytes());
    let sig = signing.sign(&signed).to_bytes();
    let sub = tlv(&[
        (T_ID, bridge_id.as_bytes()),
        (T_PUB, signing.verifying_key().as_bytes()),
        (T_SIG, &sig),
    ]);
    let sealed = seal(&enc_key, nonce_label(b"PS-Msg06"), b"", &sub);
    let mut outcome = Outcome::simple(tlv_response(tlv(&[(T_STATE, &[6]), (T_ENC, &sealed)])));
    outcome.effects.push(Effect::RefreshMdns);
    outcome
}

/// Atomic pair-setup commit (review P1-1): under the state lock,
/// re-check the claimed generation and discoverability, persist
/// the pairing, then publish it in memory. Forget/reset hold the
/// same lock across generation-bump → file deletion → memory
/// clear, so a setup holding the old code either commits fully
/// before them (and is deleted by them) or is rejected here —
/// it can never write a pairing back into a cleared store or
/// become admin of a reset identity.
fn commit_setup_pairing(
    inner: &Arc<Inner>,
    claimed_gen: u64,
    pairing: store::Pairing,
) -> Result<(String, [u8; 32]), String> {
    let mut st = lock(&inner.state);
    if st.generation != claimed_gen {
        return Err("pair-setup generation moved (forget/reset during setup)".into());
    }
    if !st.discoverable() {
        return Err("pair-setup is no longer discoverable".into());
    }
    store::save_pairing(&inner.cfg.dir, &pairing)?;
    st.pairings.retain(|p| p.name != pairing.name);
    st.pairings.push(pairing);
    Ok((st.bridge_id.clone(), st.seed))
}

// ------------------------------------------------------------------
// pair-verify
// ------------------------------------------------------------------

fn pair_verify(inner: &Arc<Inner>, proto: &mut Proto, body: &[u8]) -> Outcome {
    let Ok(map) = Tlv8Map::parse(body) else {
        return Outcome::simple(tlv_response(err_tlv(2, E_UNKNOWN)));
    };
    let state = map.get_u8(T_STATE).ok().flatten().unwrap_or(0);
    match state {
        1 => {
            let Some(ctrl_eph) = map.get(T_PUB).and_then(|b| <[u8; 32]>::try_from(b).ok()) else {
                return Outcome::simple(tlv_response(err_tlv(2, E_AUTH)));
            };
            let (bridge_id, seed) = {
                let st = lock(&inner.state);
                (st.bridge_id.clone(), st.seed)
            };
            let mut secret = [0u8; 32];
            OsRng.fill_bytes(&mut secret);
            let acc_secret = x25519_dalek::StaticSecret::from(secret);
            let acc_pub = x25519_dalek::PublicKey::from(&acc_secret);
            let shared = acc_secret.diffie_hellman(&x25519_dalek::PublicKey::from(ctrl_eph));
            if shared.as_bytes().iter().all(|b| *b == 0) {
                // Small-order controller ephemeral: refuse.
                return Outcome::simple(tlv_response(err_tlv(2, E_AUTH)));
            }
            proto.pv = Some(PvState {
                shared: *shared.as_bytes(),
                ctrl_eph,
                acc_eph: *acc_pub.as_bytes(),
            });
            let pv_key = hkdf(
                shared.as_bytes(),
                b"Pair-Verify-Encrypt-Salt",
                b"Pair-Verify-Encrypt-Info",
            );
            let signing = SigningKey::from_bytes(&seed);
            let mut signed = acc_pub.as_bytes().to_vec();
            signed.extend_from_slice(bridge_id.as_bytes());
            signed.extend_from_slice(&ctrl_eph);
            let sig = signing.sign(&signed).to_bytes();
            let sub = tlv(&[(T_ID, bridge_id.as_bytes()), (T_SIG, &sig)]);
            let sealed = seal(&pv_key, nonce_label(b"PV-Msg02"), b"", &sub);
            Outcome::simple(tlv_response(tlv(&[
                (T_STATE, &[2]),
                (T_PUB, acc_pub.as_bytes()),
                (T_ENC, &sealed),
            ])))
        }
        3 => {
            let Some(pv) = proto.pv.take() else {
                return Outcome::simple(tlv_response(err_tlv(4, E_UNKNOWN)));
            };
            let pv_key = hkdf(
                &pv.shared,
                b"Pair-Verify-Encrypt-Salt",
                b"Pair-Verify-Encrypt-Info",
            );
            let verified_id = (|| -> Option<String> {
                let pt = open(&pv_key, nonce_label(b"PV-Msg03"), b"", map.get(T_ENC)?)?;
                let sub = Tlv8Map::parse(&pt).ok()?;
                let ctrl_id = std::str::from_utf8(sub.get(T_ID)?).ok()?.to_string();
                if ctrl_id.is_empty() || ctrl_id.len() > 128 {
                    return None;
                }
                let sig = <[u8; 64]>::try_from(sub.get(T_SIG)?).ok()?;
                let pairing = lock(&inner.state)
                    .pairings
                    .iter()
                    .find(|p| p.name == ctrl_id)
                    .cloned()?;
                let mut signed = pv.ctrl_eph.to_vec();
                signed.extend_from_slice(ctrl_id.as_bytes());
                signed.extend_from_slice(&pv.acc_eph);
                VerifyingKey::from_bytes(&pairing.public_key)
                    .map(|vk| vk.verify(&signed, &Signature::from_bytes(&sig)).is_ok())
                    .ok()
                    .filter(|ok| *ok)?;
                Some(ctrl_id)
            })();
            match verified_id {
                Some(ctrl_id) => {
                    proto.controller_id = Some(ctrl_id.clone());
                    proto.verify_failures = 0;
                    // Accessory writes with Control-Read, reads with
                    // Control-Write (controller's perspective naming).
                    let write_key =
                        hkdf(&pv.shared, b"Control-Salt", b"Control-Read-Encryption-Key");
                    let read_key =
                        hkdf(&pv.shared, b"Control-Salt", b"Control-Write-Encryption-Key");
                    let mut outcome = Outcome::simple(tlv_response(tlv(&[(T_STATE, &[4])])));
                    outcome.upgrade = Some((read_key, write_key, ctrl_id));
                    outcome
                }
                None => {
                    proto.verify_failures += 1;
                    tracing::warn!("homekit pair-verify rejected");
                    let mut outcome = Outcome::simple(tlv_response(err_tlv(4, E_AUTH)));
                    if proto.verify_failures >= 3 {
                        outcome.close_after = true;
                    }
                    outcome
                }
            }
        }
        _ => Outcome::simple(tlv_response(err_tlv(state.saturating_add(1), E_UNKNOWN))),
    }
}

// ------------------------------------------------------------------
// pairings management
// ------------------------------------------------------------------

fn pairings(inner: &Arc<Inner>, sid: u64, proto: &Proto, body: &[u8]) -> Outcome {
    let Ok(map) = Tlv8Map::parse(body) else {
        return Outcome::simple(tlv_response(err_tlv(2, E_UNKNOWN)));
    };
    let method = map.get_u8(T_METHOD).ok().flatten().unwrap_or(0);
    let caller = proto.controller_id.clone().unwrap_or_default();
    let is_admin = lock(&inner.state)
        .pairings
        .iter()
        .any(|p| p.name == caller && p.admin);
    match method {
        5 => {
            // List: no State TLV (Go parity), groups split by the
            // 0xFF separator.
            let pairings = lock(&inner.state).pairings.clone();
            let mut out = Vec::new();
            let mut w = Tlv8Writer::new(&mut out);
            for (i, p) in pairings.iter().enumerate() {
                if i > 0 {
                    w.push_separator();
                }
                w.push(T_ID, p.name.as_bytes());
                w.push(T_PUB, &p.public_key);
                w.push_u8(T_PERM, if p.admin { 1 } else { 0 });
            }
            Outcome::simple(tlv_response(out))
        }
        3 => {
            if !is_admin {
                return Outcome::simple(tlv_response(err_tlv(2, E_AUTH)));
            }
            let Some(id) = map
                .get(T_ID)
                .and_then(|b| std::str::from_utf8(b).ok())
                .filter(|s| !s.is_empty() && s.len() <= 128)
                .map(|s| s.to_string())
            else {
                return Outcome::simple(tlv_response(err_tlv(2, E_UNKNOWN)));
            };
            let Some(ltpk) = map.get(T_PUB).and_then(|b| <[u8; 32]>::try_from(b).ok()) else {
                return Outcome::simple(tlv_response(err_tlv(2, E_UNKNOWN)));
            };
            let admin = map.get_u8(T_PERM).ok().flatten().unwrap_or(0) == 1;
            // Memory/disk consistency (review P1-2): persist
            // first, mutate memory only on success, all under
            // the state lock so forget/reset/M5 cannot interleave.
            let mut outcome = {
                let mut st = lock(&inner.state);
                if let Some(existing) = st.pairings.iter().find(|p| p.name == id).cloned() {
                    if existing.public_key != ltpk {
                        // Go parity: an existing id with a different
                        // key is an error, never a silent key swap.
                        return Outcome::simple(tlv_response(err_tlv(2, E_UNKNOWN)));
                    }
                    let admin_remains =
                        admin || st.pairings.iter().any(|p| p.name != id && p.admin);
                    if !admin_remains {
                        // Demoting the sole admin: same cleanup as
                        // removing it (Go parity) — otherwise the
                        // table stays non-empty, pair-setup stays
                        // closed and nobody can manage pairings.
                        if let Err(e) = store::delete_all_pairing_files(&inner.cfg.dir) {
                            tracing::error!(error = %e, "homekit clearing pairings after sole-admin demotion failed");
                            return Outcome::simple(tlv_response(err_tlv(2, E_UNKNOWN)));
                        }
                        st.pairings.clear();
                        let mut outcome = Outcome::simple(tlv_response(tlv(&[(T_STATE, &[2])])));
                        outcome.effects.push(Effect::CloseAuthorized);
                        outcome.close_after = true;
                        outcome
                    } else {
                        let mut updated = existing;
                        updated.admin = admin;
                        if let Err(e) = store::save_pairing(&inner.cfg.dir, &updated) {
                            tracing::error!(error = %e, "homekit updating pairing failed");
                            return Outcome::simple(tlv_response(err_tlv(2, E_UNKNOWN)));
                        }
                        if let Some(slot) = st.pairings.iter_mut().find(|p| p.name == id) {
                            slot.admin = admin;
                        }
                        Outcome::simple(tlv_response(tlv(&[(T_STATE, &[2])])))
                    }
                } else {
                    if st.pairings.len() >= MAX_PAIRINGS {
                        return Outcome::simple(tlv_response(err_tlv(2, E_MAX_PEERS)));
                    }
                    let pairing = store::Pairing {
                        name: id,
                        public_key: ltpk,
                        admin,
                    };
                    if let Err(e) = store::save_pairing(&inner.cfg.dir, &pairing) {
                        tracing::error!(error = %e, "homekit saving pairing failed");
                        return Outcome::simple(tlv_response(err_tlv(2, E_UNKNOWN)));
                    }
                    st.pairings.push(pairing);
                    Outcome::simple(tlv_response(tlv(&[(T_STATE, &[2])])))
                }
            };
            outcome.effects.push(Effect::RefreshMdns);
            outcome
        }
        4 => {
            if !is_admin {
                return Outcome::simple(tlv_response(err_tlv(2, E_AUTH)));
            }
            let Some(id) = map
                .get(T_ID)
                .and_then(|b| std::str::from_utf8(b).ok())
                .map(|s| s.to_string())
            else {
                return Outcome::simple(tlv_response(err_tlv(2, E_UNKNOWN)));
            };
            // Delete from disk first, memory second, under the
            // state lock (review P1-2): a failed delete returns a
            // TLV error and keeps the pairing, instead of
            // reporting success and resurrecting the controller
            // on restart.
            let admin_remains = {
                let mut st = lock(&inner.state);
                if !st.pairings.iter().any(|p| p.name == id) {
                    return Outcome::simple(tlv_response(err_tlv(2, E_UNKNOWN)));
                }
                let admin_remains = st.pairings.iter().any(|p| p.name != id && p.admin);
                if admin_remains {
                    if let Err(e) = store::delete_pairing_file(&inner.cfg.dir, &id) {
                        tracing::error!(error = %e, "homekit deleting pairing file failed");
                        return Outcome::simple(tlv_response(err_tlv(2, E_UNKNOWN)));
                    }
                    st.pairings.retain(|p| p.name != id);
                } else {
                    // No admin would remain: every pairing goes
                    // (Go parity). Disk first; on failure memory
                    // is untouched and the caller sees an error.
                    if let Err(e) = store::delete_all_pairing_files(&inner.cfg.dir) {
                        tracing::error!(error = %e, "homekit clearing pairings failed");
                        return Outcome::simple(tlv_response(err_tlv(2, E_UNKNOWN)));
                    }
                    st.pairings.clear();
                }
                admin_remains
            };
            let mut outcome = Outcome::simple(tlv_response(tlv(&[(T_STATE, &[2])])));
            // Removed controller's sessions die (except a self-remove
            // still gets its M2 response first via close_after).
            if id == caller {
                outcome.close_after = true;
            } else {
                outcome.effects.push(Effect::CloseController(id));
            }
            if !admin_remains {
                outcome.effects.push(Effect::CloseAuthorized);
                outcome.close_after = true;
            }
            outcome.effects.push(Effect::RefreshMdns);
            let _ = sid;
            outcome
        }
        _ => Outcome::simple(tlv_response(err_tlv(2, E_UNKNOWN))),
    }
}

// ------------------------------------------------------------------
// characteristics
// ------------------------------------------------------------------

fn char_value(inner: &Arc<Inner>, aid: u64, iid: u64) -> Result<serde_json::Value, i64> {
    let st = lock(&inner.state);
    let Some(acc) = st.accessories.iter().find(|a| a.aid == aid) else {
        return Err(S_NOT_EXIST);
    };
    match iid {
        IID_IDENTIFY => Err(S_WRITE_ONLY),
        3 => Ok(serde_json::Value::from("Frigate Notify Plus")),
        4 => Ok(serde_json::Value::from(acc.model.clone())),
        5 => Ok(serde_json::Value::from(acc.name.clone())),
        6 => Ok(serde_json::Value::from(acc.serial.clone())),
        7 => Ok(serde_json::Value::from(inner.cfg.firmware.clone())),
        IID_VALUE if acc.kind != AccessoryKind::Bridge => Ok(serde_json::Value::from(acc.on)),
        _ => Err(S_NOT_EXIST),
    }
}

fn get_characteristics(inner: &Arc<Inner>, path: &str) -> Outcome {
    let query = path.split('?').nth(1).unwrap_or("");
    let ids = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("id="))
        .unwrap_or("");
    // Oversized id lists are an explicit error, never a silent
    // truncation that reports success for a partial read (P2-6).
    if ids.split(',').filter(|s| !s.is_empty()).count() > 128 {
        return Outcome::simple(json_error(S_INVALID));
    }
    let mut items = Vec::new();
    let mut any_error = false;
    for pair in ids.split(',').filter(|s| !s.is_empty()) {
        let Some((aid, iid)) = pair
            .split_once('.')
            .and_then(|(a, i)| Some((a.parse::<u64>().ok()?, i.parse::<u64>().ok()?)))
        else {
            any_error = true;
            continue;
        };
        match char_value(inner, aid, iid) {
            // Success items carry no status field (Go parity).
            Ok(value) => items.push(serde_json::json!({"aid": aid, "iid": iid, "value": value})),
            Err(status) => {
                any_error = true;
                items.push(serde_json::json!({"aid": aid, "iid": iid, "status": status}));
            }
        }
    }
    if items.is_empty() {
        return Outcome::simple(json_error(S_INVALID));
    }
    let body = serde_json::json!({"characteristics": items}).to_string();
    let status = if any_error {
        "207 Multi-Status"
    } else {
        "200 OK"
    };
    Outcome::simple(http_response(
        status,
        "application/hap+json",
        body.as_bytes(),
    ))
}

fn put_characteristics(inner: &Arc<Inner>, sid: u64, body: &[u8]) -> Outcome {
    let Ok(doc) = serde_json::from_slice::<serde_json::Value>(body) else {
        return Outcome::simple(json_error(S_INVALID));
    };
    let Some(chars) = doc["characteristics"].as_array() else {
        return Outcome::simple(json_error(S_INVALID));
    };
    if chars.is_empty() || chars.len() > 128 {
        return Outcome::simple(json_error(S_INVALID));
    }
    let mut results = Vec::new();
    let mut any_error = false;
    let mut events: Vec<(u64, bool)> = Vec::new();
    let mut corrections: Vec<(u64, bool)> = Vec::new();
    for c in chars {
        let aid = c["aid"].as_u64().unwrap_or(0);
        let iid = c["iid"].as_u64().unwrap_or(0);
        let status = put_one(inner, sid, aid, iid, c, &mut events, &mut corrections);
        if status != 0 {
            any_error = true;
        }
        results.push(serde_json::json!({"aid": aid, "iid": iid, "status": status}));
    }
    for (aid, value) in events {
        inner.push_event(aid, IID_VALUE, value, Some(sid));
    }
    // Reflected-state corrections go to every subscriber,
    // including the writer whose tile must snap back.
    for (aid, value) in corrections {
        inner.push_event(aid, IID_VALUE, value, None);
    }
    if !any_error {
        // All-success PUT is 204 with no body (Go parity).
        Outcome::simple(http_response("204 No Content", "application/hap+json", b""))
    } else {
        let body = serde_json::json!({"characteristics": results}).to_string();
        Outcome::simple(http_response(
            "207 Multi-Status",
            "application/hap+json",
            body.as_bytes(),
        ))
    }
}

fn put_one(
    inner: &Arc<Inner>,
    sid: u64,
    aid: u64,
    iid: u64,
    c: &serde_json::Value,
    events: &mut Vec<(u64, bool)>,
    corrections: &mut Vec<(u64, bool)>,
) -> i64 {
    let kind = {
        let st = lock(&inner.state);
        match st.accessories.iter().find(|a| a.aid == aid) {
            Some(acc) => acc.kind,
            None => return S_NOT_EXIST,
        }
    };
    // Validate the whole item before applying any of it (P2-6):
    // a malformed ev/value must not leave a half-applied write
    // behind a status that says it failed, or vice versa.
    enum ValuePlan {
        None,
        Identify(bool),
        Write(bool),
        Status(i64),
    }
    let plan = match c.get("value") {
        None => ValuePlan::None,
        Some(value) if iid == IID_IDENTIFY => match value.as_bool() {
            Some(v) => ValuePlan::Identify(v),
            None => return S_INVALID,
        },
        Some(value)
            if iid == IID_VALUE && matches!(kind, AccessoryKind::Switch | AccessoryKind::Scene) =>
        {
            match value.as_bool() {
                Some(v) => ValuePlan::Write(v),
                None => return S_INVALID,
            }
        }
        Some(_)
            if (iid == IID_VALUE && kind == AccessoryKind::MotionSensor)
                || (3..=7).contains(&iid) =>
        {
            ValuePlan::Status(S_READ_ONLY)
        }
        Some(_) => ValuePlan::Status(S_NOT_EXIST),
    };
    let mut status = 0i64;
    if let Some(ev) = c.get("ev") {
        let Some(ev) = ev.as_bool() else {
            return S_INVALID;
        };
        if iid == IID_VALUE && kind != AccessoryKind::Bridge {
            if let Some(session) = lock(&inner.sessions).get_mut(&sid) {
                if ev {
                    session.subs.insert((aid, iid));
                } else {
                    session.subs.remove(&(aid, iid));
                }
            }
        } else {
            // ev on a non-notifiable characteristic: reject the
            // item without applying its value either.
            return S_NO_NOTIFY;
        }
    }
    match plan {
        ValuePlan::None => {}
        ValuePlan::Identify(true) => inner.callback.on_identify(aid),
        ValuePlan::Identify(false) => {}
        ValuePlan::Status(code) => status = code,
        ValuePlan::Write(value) => {
            let current = lock(&inner.state)
                .accessories
                .iter()
                .find(|a| a.aid == aid)
                .map(|a| a.on);
            // The callback runs with no internal lock held and may
            // reconcile the accessory list itself (sync_accessories)
            // before returning a reflected outcome.
            match inner.callback.on_write_outcome(aid, value) {
                WriteOutcome::Rejected => status = S_COMM_FAILURE,
                WriteOutcome::Accepted => {
                    if current != Some(value) {
                        let mut st = lock(&inner.state);
                        if let Some(acc) = st.accessories.iter_mut().find(|a| a.aid == aid) {
                            acc.on = value;
                            events.push((aid, value));
                        }
                    }
                    // Same-value write: runtime was still notified
                    // (scene re-activation is meaningful), no EVENT.
                }
                WriteOutcome::Reflected(reflected) => {
                    // Runtime already stored the reflected state;
                    // never overwrite it with the written value.
                    let mut st = lock(&inner.state);
                    if let Some(acc) = st.accessories.iter_mut().find(|a| a.aid == aid) {
                        acc.on = reflected;
                    }
                    drop(st);
                    if reflected != value {
                        corrections.push((aid, reflected));
                    } else if current != Some(value) {
                        events.push((aid, value));
                    }
                }
            }
        }
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_parser_bounds_and_host_tolerance() {
        // No Host header: tolerated (hap-transport sends none).
        let raw = b"POST /pair-setup HTTP/1.1\r\nContent-Length: 3\r\n\r\nabc";
        match parse_http(raw) {
            Parse::Done(req, consumed) => {
                assert_eq!(req.method, "POST");
                assert_eq!(req.body, b"abc");
                assert_eq!(consumed, raw.len());
            }
            _ => panic!("expected Done"),
        }
        // Oversized body, chunked, garbage, duplicate CL mismatch.
        assert!(matches!(
            parse_http(b"POST /x HTTP/1.1\r\nContent-Length: 99999999\r\n\r\n"),
            Parse::Bad(413)
        ));
        assert!(matches!(
            parse_http(b"POST /x HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n"),
            Parse::Bad(400)
        ));
        assert!(matches!(parse_http(b"garbage\r\n\r\n"), Parse::Bad(400)));
        assert!(matches!(
            parse_http(b"POST /x HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab"),
            Parse::Bad(400)
        ));
        assert!(matches!(
            parse_http(b"GET /accessories HTTP/1.1\r\n"),
            Parse::Incomplete
        ));
    }

    // ---- review P1-1/P1-2/P2-6 regression helpers ----

    struct StubCallback {
        identifies: std::sync::atomic::AtomicUsize,
        writes: std::sync::atomic::AtomicUsize,
    }
    impl crate::HapCallback for StubCallback {
        fn on_write(&self, _aid: u64, _value: bool) -> bool {
            self.writes.fetch_add(1, Ordering::SeqCst);
            true
        }
        fn on_identify(&self, _aid: u64) {
            self.identifies.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fnp-hap-unit-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn pairing(name: &str, admin: bool) -> store::Pairing {
        store::Pairing {
            name: name.to_string(),
            public_key: [7u8; 32],
            admin,
        }
    }

    fn make_inner(
        dir: std::path::PathBuf,
        pairings: Vec<store::Pairing>,
    ) -> (Arc<Inner>, Arc<StubCallback>) {
        let callback = Arc::new(StubCallback {
            identifies: std::sync::atomic::AtomicUsize::new(0),
            writes: std::sync::atomic::AtomicUsize::new(0),
        });
        let (shutdown_tx, _) = watch::channel(false);
        let inner = Arc::new(Inner {
            cfg: crate::HapConfig {
                dir,
                port: 0,
                bridge_name: "Frigate Notify".into(),
                firmware: "1.0.0-rc.2".into(),
                mdns: false,
            },
            callback: callback.clone(),
            state: std::sync::Mutex::new(crate::State {
                bridge_id: "AA:BB:CC:DD:EE:FF".into(),
                seed: [3u8; 32],
                pin: "31415926".into(),
                setup_id: "AB12".into(),
                pairings,
                pairing_block: None,
                identity_regenerated: false,
                accessories: vec![
                    crate::AccessoryDef {
                        aid: 1,
                        name: "Frigate Notify".into(),
                        model: "FNP-Bridge".into(),
                        serial: "FNP-BRIDGE-1".into(),
                        kind: AccessoryKind::Bridge,
                        on: false,
                    },
                    crate::AccessoryDef {
                        aid: 2,
                        name: "Global".into(),
                        model: "FNP-Switch".into(),
                        serial: "FNP-global".into(),
                        kind: AccessoryKind::Switch,
                        on: false,
                    },
                ],
                config_number: 2,
                warnings: Vec::new(),
                last_error: None,
                generation: 0,
            }),
            sessions: std::sync::Mutex::new(std::collections::HashMap::new()),
            setup_gate: std::sync::Mutex::new(crate::SetupGate {
                in_flight: None,
                consecutive_failures: 0,
                backoff_until: None,
            }),
            advertiser: std::sync::Mutex::new(None),
            port: 0,
            running: std::sync::atomic::AtomicBool::new(true),
            shutdown_tx,
            next_session: std::sync::atomic::AtomicU64::new(1),
        });
        (inner, callback)
    }

    fn response_contains(outcome: &Outcome, needle: &[u8]) -> bool {
        outcome.response.windows(needle.len()).any(|w| w == needle)
    }

    fn admin_proto() -> Proto {
        Proto {
            controller_id: Some("admin".into()),
            ..Default::default()
        }
    }

    #[test]
    fn setup_commit_rejected_after_generation_bump() {
        // P1-1: forget/reset bump the generation under the state
        // lock; an M5 claimed under the old generation must not
        // write its pairing into the cleared/reset store.
        let dir = temp_dir("commit-gen");
        let (inner, _) = make_inner(dir.clone(), Vec::new());
        lock(&inner.state).generation = 1; // forget/reset landed
        let err = commit_setup_pairing(&inner, 0, pairing("attacker", true)).unwrap_err();
        assert!(err.contains("generation"), "{err}");
        assert!(lock(&inner.state).pairings.is_empty());
        assert!(
            !dir.join(store::pairing_filename("attacker")).exists(),
            "stale setup wrote a pairing file"
        );
        // Quarantine block also refuses the commit.
        lock(&inner.state).pairing_block = Some("quarantined".into());
        assert!(commit_setup_pairing(&inner, 1, pairing("attacker", true)).is_err());
        assert!(!dir.join(store::pairing_filename("attacker")).exists());
        // Current generation + discoverable commits disk+memory.
        lock(&inner.state).pairing_block = None;
        commit_setup_pairing(&inner, 1, pairing("phone", true)).unwrap();
        assert_eq!(lock(&inner.state).pairings.len(), 1);
        assert!(dir.join(store::pairing_filename("phone")).exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn pairings_remove_disk_failure_keeps_memory_and_errors() {
        // P1-2: a directory squatting on the pairing filename
        // makes remove_file fail; memory must keep the pairing
        // and the caller must see a TLV error, not success.
        let dir = temp_dir("remove-fail");
        let (inner, _) = make_inner(
            dir.clone(),
            vec![pairing("admin", true), pairing("guest", false)],
        );
        std::fs::create_dir(dir.join(store::pairing_filename("guest"))).unwrap();
        let body = tlv(&[(T_METHOD, &[4]), (T_ID, b"guest")]);
        let outcome = pairings(&inner, 1, &admin_proto(), &body);
        assert!(
            response_contains(&outcome, &err_tlv(2, E_UNKNOWN)),
            "expected TLV error"
        );
        assert_eq!(lock(&inner.state).pairings.len(), 2, "memory diverged");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn pairings_update_disk_failure_keeps_old_permission() {
        // P1-2: promotion whose save fails must not upgrade the
        // in-memory permission.
        let dir = temp_dir("update-fail");
        let (inner, _) = make_inner(
            dir.clone(),
            vec![pairing("admin", true), pairing("guest", false)],
        );
        std::fs::create_dir(dir.join(store::pairing_filename("guest"))).unwrap();
        let body = tlv(&[
            (T_METHOD, &[3]),
            (T_ID, b"guest"),
            (T_PUB, &[7u8; 32]),
            (T_PERM, &[1]),
        ]);
        let outcome = pairings(&inner, 1, &admin_proto(), &body);
        assert!(response_contains(&outcome, &err_tlv(2, E_UNKNOWN)));
        let st = lock(&inner.state);
        assert!(
            !st.pairings
                .iter()
                .find(|p| p.name == "guest")
                .unwrap()
                .admin,
            "memory upgraded despite disk failure"
        );
        drop(st);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn pairings_demote_sole_admin_clears_all() {
        // P1-2 附带: demoting the only admin must clear the table
        // (like removing it), not strand a non-empty table with
        // pair-setup closed and no admin.
        let dir = temp_dir("demote");
        let (inner, _) = make_inner(
            dir.clone(),
            vec![pairing("admin", true), pairing("guest", false)],
        );
        store::save_pairing(&dir, &pairing("admin", true)).unwrap();
        store::save_pairing(&dir, &pairing("guest", false)).unwrap();
        let body = tlv(&[
            (T_METHOD, &[3]),
            (T_ID, b"admin"),
            (T_PUB, &[7u8; 32]),
            (T_PERM, &[0]),
        ]);
        let outcome = pairings(&inner, 1, &admin_proto(), &body);
        assert!(response_contains(&outcome, &tlv(&[(T_STATE, &[2])])));
        assert!(outcome.close_after);
        assert!(lock(&inner.state).pairings.is_empty());
        assert!(!dir.join(store::pairing_filename("admin")).exists());
        assert!(!dir.join(store::pairing_filename("guest")).exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn characteristics_boundaries_are_explicit_errors() {
        // P2-6: >128 GET ids and empty PUT are errors, not
        // silent truncation / 204; malformed ev applies nothing.
        let dir = temp_dir("chars");
        let (inner, callback) = make_inner(dir.clone(), vec![pairing("admin", true)]);
        let ids = (0..129).map(|_| "2.9").collect::<Vec<_>>().join(",");
        let outcome = get_characteristics(&inner, &format!("/characteristics?id={ids}"));
        assert!(
            response_contains(&outcome, b"400"),
            "oversized GET accepted"
        );
        let outcome = put_characteristics(&inner, 1, br#"{"characteristics":[]}"#);
        assert!(response_contains(&outcome, b"400"), "empty PUT accepted");
        // ev of wrong type + value: nothing applied.
        let outcome = put_characteristics(
            &inner,
            1,
            br#"{"characteristics":[{"aid":2,"iid":9,"ev":"yes","value":true}]}"#,
        );
        assert!(response_contains(&outcome, b"-70410"), "expected invalid");
        assert_eq!(callback.writes.load(Ordering::SeqCst), 0);
        assert!(!lock(&inner.state).accessories[1].on);
        // ev on Identify (non-notifiable) + value: rejected whole.
        let outcome = put_characteristics(
            &inner,
            1,
            br#"{"characteristics":[{"aid":2,"iid":2,"ev":true,"value":true}]}"#,
        );
        assert!(response_contains(&outcome, b"-70406"), "expected no-notify");
        assert_eq!(callback.identifies.load(Ordering::SeqCst), 0);
        std::fs::remove_dir_all(&dir).ok();
    }
}
