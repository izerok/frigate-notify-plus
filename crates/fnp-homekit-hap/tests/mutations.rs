//! The 19-case import mutation matrix (HOMEKIT-SAMPLE §5) against
//! the production fail-closed import layer. Each case copies the
//! real Go sample store, mutates it the way `mutations.py` did, and
//! asserts the production behavior: alarm + quarantine, never a
//! silent pair-setup reopen, never a default PIN, never a panic.

mod common;

use base64::{Engine, engine::general_purpose::STANDARD as B64};
use common::*;
use std::path::{Path, PathBuf};

fn admin_file() -> String {
    format!("{}.pairing", hex(ADMIN_ID.as_bytes()))
}
fn user_file() -> String {
    format!("{}.pairing", hex(USER_ID.as_bytes()))
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn write(dir: &Path, name: &str, data: &[u8]) {
    std::fs::write(dir.join(name), data).unwrap();
}
fn read_json(dir: &Path, name: &str) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(dir.join(name)).unwrap()).unwrap()
}
fn write_json(dir: &Path, name: &str, v: &serde_json::Value) {
    write(dir, name, v.to_string().as_bytes());
}

async fn verify_ok(port: u16, id: &'static str, seed: u8) -> bool {
    tokio::task::spawn_blocking(move || {
        let acc = sample_accessory_pairing();
        let mut conn = Conn::connect(port);
        conn.pair_verify(&ctrl(id, seed), &acc).is_ok()
    })
    .await
    .unwrap()
}

macro_rules! case {
    ($name:ident, $tag:expr, $mutate:expr, $body:expr) => {
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn $name() {
            let tmp = TempDir::new($tag);
            let dir: PathBuf = tmp.with_sample();
            let mutate: fn(&Path) = $mutate;
            mutate(&dir);
            let body: fn(
                PathBuf,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> = $body;
            body(dir).await;
        }
    };
}

// 1. Baseline real sample.
case!(m01_baseline, "m01", |_| {}, |dir| Box::pin(async move {
    let handle = start(&dir, sample_accs(), Recorder::new()).await;
    let st = handle.status();
    assert_eq!(st.pairings, 2);
    assert_eq!(st.config_number, 3);
    assert_eq!(st.error, None);
    assert!(verify_ok(st.port, ADMIN_ID, 42).await);
    handle.shutdown().await;
}));

// 2. Admin pairing JSON corrupt: quarantined + alarmed, user still
//    works, admin cannot reconnect.
case!(
    m02_corrupt_admin,
    "m02",
    |dir| {
        let p = dir.join(admin_file());
        let bytes = std::fs::read(&p).unwrap();
        write(dir, &admin_file(), &bytes[..40]);
    },
    |dir| Box::pin(async move {
        let handle = start(&dir, sample_accs(), Recorder::new()).await;
        let st = handle.status();
        assert_eq!(st.pairings, 1);
        assert!(
            st.error.as_deref().unwrap_or("").contains("quarantined"),
            "{:?}",
            st.error
        );
        assert!(!dir.join(admin_file()).exists(), "corrupt file moved aside");
        assert!(std::fs::read_dir(&dir).unwrap().flatten().any(|e| {
            e.file_name()
                .to_string_lossy()
                .contains(".pairing.corrupt-")
        }));
        assert!(!verify_ok(st.port, ADMIN_ID, 42).await);
        assert!(verify_ok(st.port, USER_ID, 43).await);
        handle.shutdown().await;
    })
);

// 3. All pairings corrupt: pair-setup must NOT silently reopen.
case!(
    m03_corrupt_all,
    "m03",
    |dir| {
        for f in [admin_file(), user_file()] {
            let bytes = std::fs::read(dir.join(&f)).unwrap();
            write(dir, &f, &bytes[..40]);
        }
    },
    |dir| Box::pin(async move {
        let handle = start(&dir, sample_accs(), Recorder::new()).await;
        let st = handle.status();
        assert_eq!(st.pairings, 0);
        assert!(!st.paired);
        let txt: std::collections::HashMap<_, _> = handle.txt_records().into_iter().collect();
        assert_eq!(
            txt["sf"], "0",
            "damaged store must not advertise as pairable"
        );
        assert!(st.error.is_some());
        let port = st.port;
        tokio::task::spawn_blocking(move || {
            let mut conn = Conn::connect(port);
            assert_eq!(
                tlv_error(&conn.pair_setup_m1()),
                Some(6),
                "pair-setup stays closed"
            );
            // Even with the correct code, pairing is refused.
            let mut conn = Conn::connect(port);
            assert!(conn.pair_setup(SAMPLE_PIN, &ctrl(ADMIN_ID, 42)).is_err());
        })
        .await
        .unwrap();
        // Operator recovery: forget pairings clears the quarantine and
        // reopens setup with the same code.
        handle.forget_pairings().unwrap();
        let txt: std::collections::HashMap<_, _> = handle.txt_records().into_iter().collect();
        assert_eq!(txt["sf"], "1");
        let port = handle.status().port;
        tokio::task::spawn_blocking(move || {
            let mut conn = Conn::connect(port);
            let acc = conn
                .pair_setup(SAMPLE_PIN, &ctrl(ADMIN_ID, 42))
                .expect("pair after forget");
            conn.pair_verify(&ctrl(ADMIN_ID, 42), &acc).unwrap();
        })
        .await
        .unwrap();
        handle.shutdown().await;
    })
);

// 4. Keypair Private truncated to 16B: refuse, no panic.
case!(
    m04_truncated_private,
    "m04",
    |dir| {
        let mut v = read_json(dir, "keypair");
        let private = B64.decode(v["Private"].as_str().unwrap()).unwrap();
        v["Private"] = B64.encode(&private[..16]).into();
        write_json(dir, "keypair", &v);
    },
    |dir| Box::pin(async move {
        let err = start_err(&dir, sample_accs()).await;
        assert!(err.contains("keypair"), "{err}");
    })
);

// 5. Private seed-only 32B: accepted, rewritten to 64B for Go.
case!(
    m05_seed_only_private,
    "m05",
    |dir| {
        let mut v = read_json(dir, "keypair");
        let private = B64.decode(v["Private"].as_str().unwrap()).unwrap();
        v["Private"] = B64.encode(&private[..32]).into();
        write_json(dir, "keypair", &v);
    },
    |dir| Box::pin(async move {
        let handle = start(&dir, sample_accs(), Recorder::new()).await;
        assert!(verify_ok(handle.status().port, ADMIN_ID, 42).await);
        let v = read_json(&dir, "keypair");
        assert_eq!(
            B64.decode(v["Private"].as_str().unwrap()).unwrap().len(),
            64
        );
        handle.shutdown().await;
    })
);

// 6. Public/Private mismatch: alarm, trust Private, rewrite Public.
case!(
    m06_public_mismatch,
    "m06",
    |dir| {
        let mut v = read_json(dir, "keypair");
        v["Public"] = B64.encode([0u8; 32]).into();
        write_json(dir, "keypair", &v);
    },
    |dir| Box::pin(async move {
        let handle = start(&dir, sample_accs(), Recorder::new()).await;
        let st = handle.status();
        assert!(
            st.error.as_deref().unwrap_or("").contains("Public"),
            "{:?}",
            st.error
        );
        assert!(verify_ok(st.port, ADMIN_ID, 42).await);
        let v = read_json(&dir, "keypair");
        assert_eq!(v["Public"].as_str().unwrap(), SAMPLE_LTPK_B64);
        handle.shutdown().await;
    })
);

// 7. version=0: never broadcast c#=0; conservative bump to 2, alarmed (P2-7).
case!(
    m07_version_zero,
    "m07",
    |dir| write(dir, "version", b"0"),
    |dir| Box::pin(async move {
        let handle = start(&dir, sample_accs(), Recorder::new()).await;
        assert_eq!(handle.status().config_number, 2);
        assert!(handle.status().error.is_some());
        handle.shutdown().await;
    })
);

// 8. version=65535: kept; next bump wraps to 0 like Go uint16.
case!(
    m08_version_max,
    "m08",
    |dir| write(dir, "version", b"65535"),
    |dir| Box::pin(async move {
        let handle = start(&dir, sample_accs(), Recorder::new()).await;
        assert_eq!(handle.status().config_number, 65535);
        let mut accs = sample_accs();
        accs.push(fnp_homekit_hap::AccessoryDef {
            aid: 104,
            name: "New".into(),
            model: "FNP-Switch".into(),
            serial: "FNP-new".into(),
            kind: fnp_homekit_hap::AccessoryKind::Switch,
            on: true,
        });
        handle.sync_accessories(accs).unwrap();
        assert_eq!(handle.status().config_number, 0, "uint16 wrap like Go");
        handle.shutdown().await;
    })
);

// 9. version=70000 (>uint16): wraps to 4464 like Go, alarmed.
case!(
    m09_version_over_u16,
    "m09",
    |dir| write(dir, "version", b"70000"),
    |dir| Box::pin(async move {
        let handle = start(&dir, sample_accs(), Recorder::new()).await;
        assert_eq!(handle.status().config_number, 4464);
        assert!(handle.status().error.is_some());
        handle.shutdown().await;
    })
);

// 10. version garbage: alarm + conservative bump, never back to 1.
case!(
    m10_version_garbage,
    "m10",
    |dir| write(dir, "version", b"abc"),
    |dir| Box::pin(async move {
        let handle = start(&dir, sample_accs(), Recorder::new()).await;
        assert_eq!(handle.status().config_number, 2);
        assert!(handle.status().error.is_some());
        assert_eq!(std::fs::read_to_string(dir.join("version")).unwrap(), "2");
        handle.shutdown().await;
    })
);

// 11. identity.json missing: random regeneration, flagged, pairings
//     untouched, never the sample/default code.
case!(
    m11_identity_missing,
    "m11",
    |dir| {
        std::fs::remove_file(dir.join("identity.json")).unwrap();
    },
    |dir| Box::pin(async move {
        let handle = start(&dir, sample_accs(), Recorder::new()).await;
        let st = handle.status();
        assert!(st.identity_regenerated);
        assert_ne!(st.setup_code, SAMPLE_PIN);
        assert_ne!(st.setup_code, "123-45-678");
        assert_eq!(st.pairings, 2);
        assert!(verify_ok(st.port, ADMIN_ID, 42).await);
        assert!(dir.join("identity.json").exists());
        handle.shutdown().await;
    })
);

// 12. Weak PIN + lowercase setup_id: whole identity regenerated.
case!(
    m12_identity_weak,
    "m12",
    |dir| {
        write(
            dir,
            "identity.json",
            br#"{"pin":"12345678","setup_id":"ab12"}"#,
        );
    },
    |dir| Box::pin(async move {
        let handle = start(&dir, sample_accs(), Recorder::new()).await;
        let st = handle.status();
        assert!(st.identity_regenerated);
        assert_ne!(st.setup_code, "123-45-678");
        assert!(st.error.is_some());
        assert!(verify_ok(st.port, ADMIN_ID, 42).await);
        handle.shutdown().await;
    })
);

// 13. uuid lowercase + trailing newline: normalized, reconnects.
case!(
    m13_uuid_lowercase,
    "m13",
    |dir| {
        write(
            dir,
            "uuid",
            format!("{}\n", SAMPLE_BRIDGE_ID.to_lowercase()).as_bytes(),
        );
    },
    |dir| Box::pin(async move {
        let handle = start(&dir, sample_accs(), Recorder::new()).await;
        assert_eq!(handle.status().bridge_id, SAMPLE_BRIDGE_ID);
        assert_eq!(
            std::fs::read_to_string(dir.join("uuid")).unwrap(),
            SAMPLE_BRIDGE_ID
        );
        assert!(verify_ok(handle.status().port, ADMIN_ID, 42).await);
        handle.shutdown().await;
    })
);

// 14. Permission=2: treated as non-admin (Go parity).
case!(
    m14_permission_two,
    "m14",
    |dir| {
        let mut v = read_json(dir, &admin_file());
        v["Permission"] = 2.into();
        write_json(dir, &admin_file(), &v);
    },
    |dir| Box::pin(async move {
        let handle = start(&dir, sample_accs(), Recorder::new()).await;
        let port = handle.status().port;
        tokio::task::spawn_blocking(move || {
            let acc = sample_accessory_pairing();
            let mut conn = Conn::connect(port);
            conn.pair_verify(&ctrl(ADMIN_ID, 42), &acc)
                .expect("verify still works");
            let resp = conn.add_pairing("CTRL-NEW", &ctrl("CTRL-NEW", 7).ltpk(), false);
            assert_eq!(tlv_error(&resp), Some(2), "Permission=2 is not admin");
        })
        .await
        .unwrap();
        handle.shutdown().await;
    })
);

// 15. Unknown files / .entity / subdirectory: ignored.
case!(
    m15_extra_files,
    "m15",
    |dir| {
        write(dir, "README.txt", b"hello");
        write(dir, "deadbeef.entity", b"{}");
        std::fs::create_dir_all(dir.join("subdir")).unwrap();
    },
    |dir| Box::pin(async move {
        let handle = start(&dir, sample_accs(), Recorder::new()).await;
        let st = handle.status();
        assert_eq!(st.config_number, 3);
        assert_eq!(st.error, None);
        assert!(verify_ok(st.port, ADMIN_ID, 42).await);
        handle.shutdown().await;
    })
);

// 16. configHash + schema deleted: structure treated as changed,
//     c# bumps once, both files recreated.
case!(
    m16_no_hash_schema,
    "m16",
    |dir| {
        std::fs::remove_file(dir.join("configHash")).unwrap();
        std::fs::remove_file(dir.join("schema")).unwrap();
    },
    |dir| Box::pin(async move {
        let handle = start(&dir, sample_accs(), Recorder::new()).await;
        assert_eq!(handle.status().config_number, 4);
        assert_eq!(std::fs::read(dir.join("configHash")).unwrap().len(), 16);
        assert_eq!(std::fs::read_to_string(dir.join("schema")).unwrap(), "1");
        assert!(verify_ok(handle.status().port, ADMIN_ID, 42).await);
        handle.shutdown().await;
    })
);

// 17. Pairing filename/content Name mismatch: import by content,
//     rename to canonical so Go rollback finds it.
case!(
    m17_filename_mismatch,
    "m17",
    |dir| {
        std::fs::rename(
            dir.join(admin_file()),
            dir.join(format!("{}.pairing", "00".repeat(8))),
        )
        .unwrap();
    },
    |dir| Box::pin(async move {
        let handle = start(&dir, sample_accs(), Recorder::new()).await;
        assert_eq!(handle.status().pairings, 2);
        assert!(dir.join(admin_file()).exists(), "renamed to canonical name");
        assert!(verify_ok(handle.status().port, ADMIN_ID, 42).await);
        handle.shutdown().await;
    })
);

// 18. keypair missing with pairings present: refuse with guidance.
case!(
    m18_keypair_missing,
    "m18",
    |dir| {
        std::fs::remove_file(dir.join("keypair")).unwrap();
    },
    |dir| Box::pin(async move {
        let err = start_err(&dir, sample_accs()).await;
        assert!(err.contains("keypair"), "{err}");
    })
);

// 19. uuid missing with pairings present: refuse with guidance.
case!(
    m19_uuid_missing,
    "m19",
    |dir| {
        std::fs::remove_file(dir.join("uuid")).unwrap();
    },
    |dir| Box::pin(async move {
        let err = start_err(&dir, sample_accs()).await;
        assert!(err.contains("uuid"), "{err}");
    })
);

// --- beyond the 19: same-name conflict and fresh-store shapes ---

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn duplicate_name_conflict_is_quarantined_not_overwritten() {
    let tmp = TempDir::new("dupname");
    let dir = tmp.with_sample();
    // A second file claiming the admin's Name with a different key.
    let evil = serde_json::json!({
        "Name": ADMIN_ID,
        "PublicKey": B64.encode(ctrl("EVIL", 9).ltpk()),
        "Permission": 1,
    });
    write(&dir, "ffff.pairing", evil.to_string().as_bytes());
    let handle = start(&dir, sample_accs(), Recorder::new()).await;
    let st = handle.status();
    // Sorted order: the canonical admin file is read first and wins;
    // the impostor is quarantined.
    assert_eq!(st.pairings, 2);
    assert!(
        st.error.as_deref().unwrap_or("").contains("duplicate"),
        "{:?}",
        st.error
    );
    assert!(verify_ok(st.port, ADMIN_ID, 42).await);
    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fresh_and_identity_only_stores() {
    // Completely fresh directory.
    let tmp = TempDir::new("freshstore");
    let dir = tmp.path().join("homekit");
    let handle = start(&dir, sample_accs(), Recorder::new()).await;
    let st = handle.status();
    assert_eq!(st.config_number, 2);
    assert!(!st.paired);
    for name in [
        "uuid",
        "keypair",
        "identity.json",
        "version",
        "configHash",
        "schema",
    ] {
        assert!(dir.join(name).exists(), "{name} written on first run");
    }
    handle.shutdown().await;

    // Go service creates identity.json before the HAP server first
    // runs: identity-only directory keeps its code.
    let tmp = TempDir::new("identityonly");
    let dir = tmp.path().join("homekit");
    std::fs::create_dir_all(&dir).unwrap();
    write(
        &dir,
        "identity.json",
        br#"{"pin":"31415926","setup_id":"AB12"}"#,
    );
    let handle = start(&dir, sample_accs(), Recorder::new()).await;
    let st = handle.status();
    assert_eq!(st.setup_code, SAMPLE_PIN);
    assert!(!st.identity_regenerated);
    assert_eq!(st.config_number, 2);
    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn version_missing_with_matching_hash_is_go_reset_residual() {
    let tmp = TempDir::new("residual");
    let dir = tmp.with_sample();
    std::fs::remove_file(dir.join("version")).unwrap();
    let handle = start(&dir, sample_accs(), Recorder::new()).await;
    // configHash present and matching + version missing: understood
    // as the Go ResetIdentity residual, not corruption; c#=1.
    assert_eq!(handle.status().config_number, 1);
    assert!(verify_ok(handle.status().port, ADMIN_ID, 42).await);
    handle.shutdown().await;
}
