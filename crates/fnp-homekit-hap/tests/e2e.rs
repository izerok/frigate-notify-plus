//! Protocol E2E against the independent hap-crypto controller half:
//! wrong-code rejection, pair-setup, pair-verify, real-layout
//! /accessories, characteristics 204/207 semantics, EVENT push to a
//! second controller, pairings add/list/remove with admin gates,
//! reconnect without a code, dynamic sync c# bumps, forget/re-pair,
//! and importing the real Go sample store.

mod common;

use common::*;
use fnp_homekit_hap::{AccessoryDef, AccessoryKind};
use std::io::{Read, Write};
use std::sync::atomic::Ordering;
use std::time::Duration;

fn simple_accs() -> Vec<AccessoryDef> {
    vec![
        AccessoryDef {
            aid: 2,
            name: "Global".into(),
            model: "FNP-Switch".into(),
            serial: "FNP-global".into(),
            kind: AccessoryKind::Switch,
            on: true,
        },
        AccessoryDef {
            aid: 100,
            name: "Front Motion".into(),
            model: "FNP-MotionSensor".into(),
            serial: "FNP-SENSOR-front".into(),
            kind: AccessoryKind::MotionSensor,
            on: false,
        },
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fresh_pair_full_flow() {
    let tmp = TempDir::new("fresh");
    let dir = tmp.path().join("homekit");
    let recorder = Recorder::new();
    let handle = start(&dir, simple_accs(), recorder.clone()).await;
    let status = handle.status();
    assert!(status.available);
    assert!(!status.paired);
    assert_eq!(status.config_number, 2, "first run c#=2 like Go");
    assert!(status.identity_regenerated);
    assert_ne!(status.setup_code, "123-45-678");
    let txt: std::collections::HashMap<_, _> = handle.txt_records().into_iter().collect();
    assert_eq!(txt["pv"], "1.0");
    assert_eq!(txt["sf"], "1");
    assert_eq!(txt["ci"], "2");
    assert_eq!(txt["c#"], "2");
    // Key material files are 0600.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for name in ["keypair", "identity.json"] {
            let mode = std::fs::metadata(dir.join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "{name} mode {mode:o}");
        }
    }
    let port = status.port;
    let pin = status.setup_code.clone();

    // Unpaired data access is refused; identify is allowed unpaired.
    let pin2 = pin.clone();
    let acc = tokio::task::spawn_blocking(move || {
        let mut conn = Conn::connect(port);
        let (status, body) = conn.request("GET", "/accessories", "application/hap+json", b"");
        assert!(status.contains("400"), "{status}");
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap()["status"],
            -70401
        );
        let (status, _) = conn.request("POST", "/identify", "application/hap+json", b"");
        assert!(status.contains("204"), "{status}");

        // Wrong setup code is rejected at the SRP proof.
        let admin = ctrl("CTRL-ADMIN", 42);
        let mut conn = Conn::connect(port);
        assert!(conn.pair_setup("999-88-777", &admin).is_err());

        // Correct code pairs (one failure does not lock us out).
        let mut conn = Conn::connect(port);
        let acc = conn.pair_setup(&pin2, &admin).expect("pair-setup");
        conn.pair_verify(&admin, &acc).expect("pair-verify");

        // Real layout: bridge info-only, On iid 9, motion type 85.
        let (status, doc) = conn.get_json("/accessories");
        assert!(status.contains("200"), "{status}");
        let accs = doc["accessories"].as_array().unwrap();
        assert_eq!(accs.len(), 3);
        assert_eq!(accs[0]["aid"], 1);
        assert_eq!(accs[0]["services"].as_array().unwrap().len(), 1);
        assert_eq!(accs[1]["services"][1]["iid"], 8);
        assert_eq!(accs[1]["services"][1]["type"], "49");
        assert_eq!(accs[1]["services"][1]["characteristics"][0]["iid"], 9);
        assert_eq!(accs[1]["services"][1]["characteristics"][0]["type"], "25");
        assert_eq!(accs[2]["services"][1]["type"], "85");
        assert_eq!(accs[2]["services"][1]["characteristics"][0]["type"], "22");

        // GET characteristics: success items have no status field.
        let (status, doc) = conn.get_json("/characteristics?id=2.9,100.9");
        assert!(status.contains("200"), "{status}");
        let chars = doc["characteristics"].as_array().unwrap();
        assert_eq!(chars[0]["value"], true);
        assert!(chars[0].get("status").is_none());
        assert_eq!(chars[1]["value"], false);

        // GET with a bad id: 207, success item still status-free.
        let (status, doc) = conn.get_json("/characteristics?id=2.9,999.9");
        assert!(status.contains("207"), "{status}");
        let chars = doc["characteristics"].as_array().unwrap();
        assert!(chars[0].get("status").is_none());
        assert_eq!(chars[1]["status"], -70409);

        // PUT all-success: 204, callback fired, subscribe in same PUT.
        let (status, _) = conn.put_json(
            "/characteristics",
            r#"{"characteristics":[{"aid":2,"iid":9,"value":false,"ev":true},{"aid":100,"iid":9,"ev":true}]}"#,
        );
        assert!(status.contains("204"), "{status}");

        // PUT partial failure: 207 with per-item status.
        let (status, body) = conn.put_json(
            "/characteristics",
            r#"{"characteristics":[{"aid":2,"iid":9,"value":true},{"aid":100,"iid":9,"value":true},{"aid":999,"iid":9,"value":true}]}"#,
        );
        assert!(status.contains("207"), "{status}");
        let doc: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let chars = doc["characteristics"].as_array().unwrap();
        assert_eq!(chars[0]["status"], 0);
        assert_eq!(chars[1]["status"], -70404, "motion is read-only");
        assert_eq!(chars[2]["status"], -70409);

        // Add a non-admin pairing, list both (no State TLV).
        let user = ctrl("CTRL-USER", 43);
        let resp = conn.add_pairing("CTRL-USER", &user.ltpk(), false);
        assert_eq!(tlv_error(&resp), None);
        let list = conn.list_pairings();
        assert_eq!(list.len(), 2);
        assert!(list.iter().any(|(id, _, perm)| id == "CTRL-ADMIN" && *perm == 1));
        assert!(list.iter().any(|(id, _, perm)| id == "CTRL-USER" && *perm == 0));

        (acc, conn)
    })
    .await
    .unwrap();
    let (acc, _admin_conn) = acc;
    assert_eq!(
        recorder.writes.lock().unwrap().as_slice(),
        &[(2, false), (2, true)]
    );
    assert_eq!(recorder.identifies.lock().unwrap().as_slice(), &[1]);
    let status = handle.status();
    assert!(status.paired);
    assert_eq!(status.pairings, 2);
    let txt: std::collections::HashMap<_, _> = handle.txt_records().into_iter().collect();
    assert_eq!(txt["sf"], "0");

    // Second controller: verify, subscribe, receive EVENTs; non-admin
    // cannot manage pairings; removal disconnects it.
    let handle2 = handle.clone();
    tokio::task::spawn_blocking(move || {
        let user = ctrl("CTRL-USER", 43);
        let mut uconn = Conn::connect(port);
        uconn.pair_verify(&user, &acc).expect("user verify");
        let (status, _) = uconn.put_json(
            "/characteristics",
            r#"{"characteristics":[{"aid":2,"iid":9,"ev":true},{"aid":100,"iid":9,"ev":true}]}"#,
        );
        assert!(status.contains("204"), "{status}");

        // Non-admin add/remove are refused, list is allowed.
        let resp = uconn.add_pairing("CTRL-EVIL", &ctrl("CTRL-EVIL", 9).ltpk(), true);
        assert_eq!(tlv_error(&resp), Some(2));
        assert_eq!(uconn.list_pairings().len(), 2);

        // External change pushes an EVENT to the subscriber.
        assert!(handle2.set_value(100, true));
        let (status, body) = uconn.read_response();
        assert!(status.starts_with("EVENT/1.0"), "{status}");
        let doc: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(doc["characteristics"][0]["aid"], 100);
        assert_eq!(doc["characteristics"][0]["value"], true);

        // Admin removes the user; its connection dies.
        let admin = ctrl("CTRL-ADMIN", 42);
        let mut aconn = Conn::connect(port);
        aconn.pair_verify(&admin, &acc).expect("admin re-verify");
        let resp = aconn.remove_pairing("CTRL-USER");
        assert_eq!(tlv_error(&resp), None);
        assert_eq!(aconn.list_pairings().len(), 1);
        let (status, _) = uconn.get_json("/accessories");
        assert_eq!(status, "<closed>");

        // Pair-setup is closed while paired.
        let mut conn = Conn::connect(port);
        let resp = conn.pair_setup_m1();
        assert_eq!(tlv_error(&resp), Some(6), "unavailable while paired");

        // Identify while paired requires authorization.
        let mut conn = Conn::connect(port);
        let (status, _) = conn.request("POST", "/identify", "application/hap+json", b"");
        assert!(status.contains("400"), "{status}");
        let (status, _) = aconn.request("POST", "/identify", "application/hap+json", b"");
        assert!(status.contains("204"), "{status}");
        acc
    })
    .await
    .unwrap();

    // Dynamic sync: add bumps c#, rename bumps, value-only does not,
    // remove bumps.
    let c0 = handle.status().config_number;
    let mut accs = simple_accs();
    accs[0].on = true; // current value after the PUTs above
    accs.push(AccessoryDef {
        aid: 101,
        name: "Away".into(),
        model: "FNP-Scene".into(),
        serial: "FNP-SCENE-away".into(),
        kind: AccessoryKind::Scene,
        on: false,
    });
    handle.sync_accessories(accs.clone()).unwrap();
    assert_eq!(handle.status().config_number, c0 + 1);
    accs[0].name = "Global Renamed".into();
    handle.sync_accessories(accs.clone()).unwrap();
    assert_eq!(handle.status().config_number, c0 + 2);
    accs[0].on = false;
    handle.sync_accessories(accs.clone()).unwrap();
    assert_eq!(
        handle.status().config_number,
        c0 + 2,
        "value-only sync must not bump"
    );
    accs.pop();
    handle.sync_accessories(accs).unwrap();
    assert_eq!(handle.status().config_number, c0 + 3);
    let c_final = handle.status().config_number;
    handle.shutdown().await;

    // Restart on the same store: paired, c# preserved, reconnect
    // without a setup code.
    let handle = start(
        &dir,
        {
            let mut a = simple_accs();
            a[0].name = "Global Renamed".into();
            a[0].on = false;
            a
        },
        Recorder::new(),
    )
    .await;
    let status = handle.status();
    assert!(status.paired);
    assert_eq!(status.pairings, 1);
    assert_eq!(status.config_number, c_final);
    assert!(!status.identity_regenerated);
    let port = status.port;
    let bridge_id = status.bridge_id.clone();
    let keypair: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("keypair")).unwrap()).unwrap();
    let ltpk_b64 = keypair["Public"].as_str().unwrap().to_string();
    tokio::task::spawn_blocking(move || {
        use base64::Engine;
        let ltpk: [u8; 32] = base64::engine::general_purpose::STANDARD
            .decode(ltpk_b64)
            .unwrap()
            .try_into()
            .unwrap();
        let acc = hap_crypto::AccessoryPairing {
            pairing_id: bridge_id,
            ltpk,
        };
        let admin = ctrl("CTRL-ADMIN", 42);
        let mut conn = Conn::connect(port);
        conn.pair_verify(&admin, &acc)
            .expect("reconnect after restart without setup code");
        let (status, _) = conn.get_json("/accessories");
        assert!(status.contains("200"), "{status}");
    })
    .await
    .unwrap();
    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn import_real_go_sample_reconnects_without_code() {
    let tmp = TempDir::new("sample");
    let dir = tmp.with_sample();
    let handle = start(&dir, sample_accs(), Recorder::new()).await;
    let status = handle.status();
    assert_eq!(status.bridge_id, SAMPLE_BRIDGE_ID);
    assert!(status.paired);
    assert_eq!(status.pairings, 2);
    assert_eq!(
        status.config_number, 3,
        "imported c# preserved, hash matches"
    );
    assert_eq!(status.setup_code, SAMPLE_PIN);
    assert!(!status.identity_regenerated);
    assert_eq!(status.error, None);
    // Imported Go-era secret files are tightened to 0600 (P2-4).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for name in ["keypair", "identity.json"] {
            let mode = std::fs::metadata(dir.join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "{name} mode {mode:o}");
        }
    }
    let port = status.port;

    tokio::task::spawn_blocking(move || {
        let acc = sample_accessory_pairing();
        // Admin reconnects with no setup code.
        let admin = ctrl(ADMIN_ID, 42);
        let mut conn = Conn::connect(port);
        conn.pair_verify(&admin, &acc).expect("admin reconnect");
        let (status, doc) = conn.get_json("/accessories");
        assert!(status.contains("200"), "{status}");
        let aids: Vec<u64> = doc["accessories"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["aid"].as_u64().unwrap())
            .collect();
        assert_eq!(aids, vec![1, 2, 10, 100, 101, 102, 103]);
        let list = conn.list_pairings();
        assert_eq!(list.len(), 2);
        // Write + subscribe at the real iid 9.
        let (status, _) = conn.put_json(
            "/characteristics",
            r#"{"characteristics":[{"aid":2,"iid":9,"value":false,"ev":true}]}"#,
        );
        assert!(status.contains("204"), "{status}");
        // User (Permission=0) reconnects too.
        let user = ctrl(USER_ID, 43);
        let mut uconn = Conn::connect(port);
        uconn.pair_verify(&user, &acc).expect("user reconnect");
        let (status, _) = uconn.get_json("/accessories");
        assert!(status.contains("200"), "{status}");
        // Pair-setup stays closed.
        let mut conn = Conn::connect(port);
        assert_eq!(tlv_error(&conn.pair_setup_m1()), Some(6));
    })
    .await
    .unwrap();
    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forget_pairings_reopens_setup_with_same_code() {
    let tmp = TempDir::new("forget");
    let dir = tmp.with_sample();
    let handle = start(&dir, sample_accs(), Recorder::new()).await;
    handle.forget_pairings().unwrap();
    let status = handle.status();
    assert!(!status.paired);
    assert_eq!(
        status.setup_code, SAMPLE_PIN,
        "identity unchanged by forget"
    );
    let txt: std::collections::HashMap<_, _> = handle.txt_records().into_iter().collect();
    assert_eq!(txt["sf"], "1");
    let port = status.port;
    tokio::task::spawn_blocking(move || {
        let admin = ctrl(ADMIN_ID, 42);
        let mut conn = Conn::connect(port);
        let acc = conn
            .pair_setup(SAMPLE_PIN, &admin)
            .expect("re-pair after forget");
        conn.pair_verify(&admin, &acc).expect("verify after forget");
    })
    .await
    .unwrap();
    assert_eq!(handle.status().pairings, 1);
    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reset_identity_issues_new_code_and_drops_pairings() {
    let tmp = TempDir::new("reset");
    let dir = tmp.with_sample();
    let handle = start(&dir, sample_accs(), Recorder::new()).await;
    let before = handle.status();
    handle.reset_identity().unwrap();
    let after = handle.status();
    assert_ne!(after.bridge_id, before.bridge_id);
    assert_ne!(after.setup_code, before.setup_code);
    assert!(!after.paired);
    assert_eq!(after.config_number, 2);
    assert!(after.identity_regenerated);
    let port = after.port;
    let pin = after.setup_code.clone();
    tokio::task::spawn_blocking(move || {
        let admin = ctrl(ADMIN_ID, 42);
        let mut conn = Conn::connect(port);
        let acc = conn.pair_setup(&pin, &admin).expect("pair after reset");
        assert_eq!(acc.pairing_id, after.bridge_id);
        conn.pair_verify(&admin, &acc).expect("verify after reset");
    })
    .await
    .unwrap();
    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn malformed_input_and_concurrent_setup() {
    let tmp = TempDir::new("malformed");
    let dir = tmp.path().join("homekit");
    let handle = start(&dir, simple_accs(), Recorder::new()).await;
    let port = handle.status().port;
    let pin = handle.status().setup_code.clone();

    tokio::task::spawn_blocking(move || {
        // Garbage bytes: 400 or close, never a panic; server lives.
        let mut raw = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        raw.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        raw.write_all(b"this is not http\r\n\r\n").unwrap();
        let mut buf = [0u8; 256];
        let _ = raw.read(&mut buf);
        drop(raw);

        // Oversized Content-Length refused.
        let mut raw = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        raw.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        raw.write_all(b"POST /pair-setup HTTP/1.1\r\nContent-Length: 99999999\r\n\r\n")
            .unwrap();
        let n = raw.read(&mut buf).unwrap_or(0);
        assert!(String::from_utf8_lossy(&buf[..n]).contains("413"));
        drop(raw);

        // Truncated TLV body: TLV error, connection usable.
        let mut conn = Conn::connect(port);
        let resp = conn.post_tlv("/pair-setup", &[0x06, 0x05, 0x01]);
        assert!(tlv_error(&resp).is_some());

        // Concurrent pair-setup is single-flight: second M1 is busy.
        let mut a = Conn::connect(port);
        let resp = a.pair_setup_m1();
        assert_eq!(tlv_error(&resp), None, "first M1 gets M2");
        let mut b = Conn::connect(port);
        let resp = b.pair_setup_m1();
        assert_eq!(tlv_error(&resp), Some(7), "second M1 is busy");
        drop(a);
        // Claim is released when the holder disconnects.
        let mut ok = false;
        for _ in 0..50 {
            let resp = b.pair_setup_m1();
            if tlv_error(&resp).is_none() {
                ok = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(ok, "setup claim released after disconnect");
        drop(b);

        // And a normal pairing still works afterwards.
        let admin = ctrl("CTRL-ADMIN", 42);
        let mut conn = Conn::connect(port);
        let acc = conn
            .pair_setup(&pin, &admin)
            .expect("pair after malformed input");
        conn.pair_verify(&admin, &acc)
            .expect("verify after malformed input");
    })
    .await
    .unwrap();
    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejected_write_keeps_value() {
    let tmp = TempDir::new("reject");
    let dir = tmp.path().join("homekit");
    let recorder = Recorder::new();
    recorder.accept.store(false, Ordering::SeqCst);
    let handle = start(&dir, simple_accs(), recorder).await;
    let port = handle.status().port;
    let pin = handle.status().setup_code.clone();
    tokio::task::spawn_blocking(move || {
        let admin = ctrl("CTRL-ADMIN", 42);
        let mut conn = Conn::connect(port);
        let acc = conn.pair_setup(&pin, &admin).unwrap();
        conn.pair_verify(&admin, &acc).unwrap();
        let (status, body) = conn.put_json(
            "/characteristics",
            r#"{"characteristics":[{"aid":2,"iid":9,"value":false}]}"#,
        );
        assert!(status.contains("207"), "{status}");
        let doc: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(doc["characteristics"][0]["status"], -70402);
        let (_, doc) = conn.get_json("/characteristics?id=2.9");
        assert_eq!(
            doc["characteristics"][0]["value"], true,
            "value unchanged on reject"
        );
    })
    .await
    .unwrap();
    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pair_setup_backoff_after_repeated_wrong_codes() {
    let tmp = TempDir::new("backoff");
    let dir = tmp.path().join("homekit");
    let handle = start(&dir, simple_accs(), Recorder::new()).await;
    let port = handle.status().port;
    tokio::task::spawn_blocking(move || {
        for _ in 0..3 {
            let mut conn = Conn::connect(port);
            assert!(conn.pair_setup("999-88-777", &ctrl("CTRL-X", 1)).is_err());
        }
        // Fourth attempt is refused at M1 with the backoff error,
        // before any SRP work happens.
        let mut conn = Conn::connect(port);
        assert_eq!(tlv_error(&conn.pair_setup_m1()), Some(3));
    })
    .await
    .unwrap();
    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mdns_enabled_start_and_identify_characteristic() {
    // mDNS on: registration is exercised (discovery itself is
    // unverifiable in the sandbox, where multicast is forbidden);
    // a registration failure must degrade to a status error, never
    // a startup failure.
    let tmp = TempDir::new("mdns");
    let dir = tmp.path().join("homekit");
    let recorder = Recorder::new();
    let mut cfg = fnp_homekit_hap::HapConfig::new(dir.clone(), "0.27.0");
    assert_eq!(cfg.port, 51826, "production default port");
    cfg.port = 0;
    cfg.mdns = true;
    let handle = fnp_homekit_hap::HapHandle::start(cfg, simple_accs(), recorder.clone())
        .await
        .unwrap();
    let st = handle.status();
    assert!(st.available);
    let port = st.port;
    let pin = st.setup_code.clone();
    tokio::task::spawn_blocking(move || {
        let admin = ctrl("CTRL-ADMIN", 42);
        let mut conn = Conn::connect(port);
        let acc = conn.pair_setup(&pin, &admin).unwrap();
        conn.pair_verify(&admin, &acc).unwrap();
        // Identify characteristic write (iid 2) fires the callback.
        let (status, _) = conn.put_json(
            "/characteristics",
            r#"{"characteristics":[{"aid":2,"iid":2,"value":true}]}"#,
        );
        assert!(status.contains("204"), "{status}");
        // Unsubscribe works and is a no-op success.
        let (status, _) = conn.put_json(
            "/characteristics",
            r#"{"characteristics":[{"aid":2,"iid":9,"ev":false}]}"#,
        );
        assert!(status.contains("204"), "{status}");
    })
    .await
    .unwrap();
    assert_eq!(recorder.identifies.lock().unwrap().as_slice(), &[2]);
    // Pairing file on disk is Go-shaped: <hex(name)>.pairing with
    // Name/PublicKey/Permission, so a Go rollback reads it.
    let pairing_file = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .find(|e| e.file_name().to_string_lossy().ends_with(".pairing"))
        .expect("pairing file written");
    assert_eq!(
        pairing_file.file_name().to_string_lossy(),
        format!(
            "{}.pairing",
            "CTRL-ADMIN"
                .bytes()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        )
    );
    let doc: serde_json::Value =
        serde_json::from_slice(&std::fs::read(pairing_file.path()).unwrap()).unwrap();
    assert_eq!(doc["Name"], "CTRL-ADMIN");
    assert_eq!(doc["Permission"], 1);
    assert_eq!(
        base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            doc["PublicKey"].as_str().unwrap()
        )
        .unwrap()
        .len(),
        32
    );
    handle.shutdown().await;
}
