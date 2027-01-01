use fnp_store::{AuthStore, SwitchesDoc};
use serde_json::{Value as Json, json};
use std::path::PathBuf;

fn fixture(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(rel);
    std::fs::read_to_string(&path).unwrap()
}

fn without(root: &Json, slug: &str, fields: &[&str]) -> Json {
    let mut clone = root.clone();
    if let Some(row) = clone["switches"][slug].as_object_mut() {
        for f in fields {
            row.remove(*f);
        }
    }
    clone
}

#[test]
fn switches_set_enabled_preserves_everything_else() {
    let mut doc = SwitchesDoc::load_str(&fixture("switches/instant-multi.json")).unwrap();
    let before = doc.root.clone();
    doc.set_enabled("camera_front_door", true, "2027-01-02T00:00:00Z")
        .unwrap();
    // Only enabled/updated_at on that row may differ.
    assert_eq!(
        without(&before, "camera_front_door", &["enabled", "updated_at"]),
        without(&doc.root, "camera_front_door", &["enabled", "updated_at"])
    );
    assert_eq!(doc.root["next_camera_aid"], before["next_camera_aid"]);
    assert_eq!(doc.root["next_custom_aid"], before["next_custom_aid"]);
    assert_eq!(doc.root["scenes"], before["scenes"]);
    assert_eq!(doc.root["sensors"], before["sensors"]);
    assert_eq!(doc.root["future_top_level"], before["future_top_level"]);
    assert_eq!(
        doc.root["switches"]["instant_night"]["homekit_hidden"],
        json!(true)
    );
    assert_eq!(
        doc.root["switches"]["instant_night"]["future_field"],
        json!({"keep": 1})
    );
}

#[test]
fn instant_gate_and_canonical_creation() {
    let mut doc = SwitchesDoc::load_str(&fixture("switches/instant-multi.json")).unwrap();
    let state = doc.instant_state();
    assert!(!state.enabled, "AND gate: instant_night off");
    assert_eq!(state.other_instant_off, vec!["instant_night"]);
    assert!(state.global_enabled);
    assert!(state.scheduled_enabled);
    // Turning canonical on does not bulk-flip the other instant switch.
    doc.set_instant_notify(false, "2027-01-02T00:00:00Z")
        .unwrap();
    doc.set_instant_notify(true, "2027-01-02T00:01:00Z")
        .unwrap();
    assert!(!doc.instant_state().enabled);
    assert_eq!(doc.row_enabled("instant_night"), Some(false));

    // Fresh doc: on = no creation; first off creates with custom aid.
    let mut fresh = SwitchesDoc::load_str(&fixture("switches/sample-data.json")).unwrap();
    assert!(fresh.instant_state().enabled);
    assert!(
        !fresh
            .set_instant_notify(true, "2027-01-02T00:00:00Z")
            .unwrap()
    );
    assert!(fresh.root["switches"].get("instant_notify").is_none());
    let next_before = fresh.root["next_custom_aid"].as_u64().unwrap();
    assert!(
        fresh
            .set_instant_notify(false, "2027-01-02T00:00:00Z")
            .unwrap()
    );
    let row = &fresh.root["switches"]["instant_notify"];
    assert_eq!(row["target"]["kind"], json!("instant"));
    assert_eq!(row["aid"], json!(next_before));
    assert_eq!(fresh.root["next_custom_aid"], json!(next_before + 1));
    assert!(!fresh.instant_state().enabled);
}

#[test]
fn instant_legacy_kind_conflict_never_rebinds() {
    let mut doc =
        SwitchesDoc::load_str(&fixture("switches/instant-notify-legacy-kind.json")).unwrap();
    assert!(doc.instant_state().legacy_kind_conflict);
    let before = doc.root.clone();
    let err = doc
        .set_instant_notify(true, "2027-01-02T00:00:00Z")
        .unwrap_err();
    assert!(err.to_string().contains("delete and recreate"), "{err}");
    assert_eq!(doc.root, before, "conflict must not mutate");
}

#[test]
fn camera_reconcile_creates_only_new() {
    let mut doc = SwitchesDoc::load_str(&fixture("switches/sample-data.json")).unwrap();
    let before = doc.root.clone();
    let created = doc
        .reconcile_cameras(
            &["front_door".into(), "back_yard".into()],
            "2027-01-02T00:00:00Z",
        )
        .unwrap();
    assert_eq!(created, vec!["camera_back_yard"]);
    // Existing camera row (aid 10, disabled) untouched; new aid from
    // camera pool counter (11), custom counter untouched.
    assert_eq!(
        doc.root["switches"]["camera_front_door"],
        before["switches"]["camera_front_door"]
    );
    assert_eq!(doc.root["switches"]["camera_back_yard"]["aid"], json!(11));
    assert_eq!(doc.root["next_camera_aid"], json!(12));
    assert_eq!(doc.root["next_custom_aid"], before["next_custom_aid"]);
    assert!(
        doc.reconcile_cameras(&["bad id!".into()], "2027-01-02T00:00:00Z")
            .is_err()
    );
}

#[test]
fn homekit_fixture_untouched_by_store_ops() {
    // The store never opens homekit/; prove fixture bytes are stable
    // across load/mutate/save of switches in a temp data dir.
    let dir = std::env::temp_dir().join(format!("fnp-store-test-{}", std::process::id()));
    let hk_src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/homekit/homekit");
    let hk_dst = dir.join("homekit");
    std::fs::create_dir_all(&hk_dst).unwrap();
    let mut before = Vec::new();
    for entry in std::fs::read_dir(&hk_src).unwrap() {
        let entry = entry.unwrap();
        let bytes = std::fs::read(entry.path()).unwrap();
        std::fs::write(hk_dst.join(entry.file_name()), &bytes).unwrap();
        before.push((entry.file_name(), bytes));
    }
    std::fs::write(
        dir.join("switches.json"),
        fixture("switches/instant-multi.json"),
    )
    .unwrap();
    let mut doc = SwitchesDoc::load_file(&dir.join("switches.json")).unwrap();
    doc.set_instant_notify(false, "2027-01-02T00:00:00Z")
        .unwrap();
    doc.reconcile_cameras(&["garage".into()], "2027-01-02T00:00:00Z")
        .unwrap();
    doc.save().unwrap();
    for (name, bytes) in before {
        assert_eq!(
            std::fs::read(hk_dst.join(&name)).unwrap(),
            bytes,
            "{name:?} changed"
        );
    }
    // switches.json written 0600.
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(dir.join("switches.json"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn old_go_auth_hash_logs_in() {
    // Independently computed PBKDF2-HMAC-SHA256 (Python hashlib):
    // password "correct horse battery", salt 00..0f, 210k, 32-byte key.
    let text = r#"{"enabled":true,"salt":"AAECAwQFBgcICQoLDA0ODw==","hash":"dw2ytVjoFUq7i4rKsvzVGllX6G1aElZh/4uutezowes=","iterations":210000}"#;
    let mut auth = AuthStore::load_str(text).unwrap();
    assert!(auth.enabled());
    assert!(auth.verify("correct horse battery"));
    assert!(!auth.verify("wrong password"));
    let token = auth.login("correct horse battery", "test").unwrap();
    assert!(auth.valid_token(&token));
    auth.logout(&token);
    assert!(!auth.valid_token(&token));
}

#[test]
fn auth_set_change_disable_and_lockout() {
    let mut auth = AuthStore::fresh();
    assert!(!auth.enabled());
    assert!(auth.authenticated(""), "no password = open (Go parity)");
    assert!(auth.set_password(None, "short").is_err());
    let token = auth.set_password(None, "long-enough-1").unwrap();
    assert!(auth.enabled() && auth.valid_token(&token));
    // Change requires current password; old sessions revoked.
    assert!(
        auth.set_password(Some("nope-nope"), "long-enough-2")
            .is_err()
    );
    let token2 = auth
        .set_password(Some("long-enough-1"), "long-enough-2")
        .unwrap();
    assert!(!auth.valid_token(&token));
    assert!(auth.valid_token(&token2));
    // Lockout after 5 failures.
    for _ in 0..5 {
        assert!(auth.login("bad-password", "1.2.3.4").is_err());
    }
    assert!(
        auth.login("long-enough-2", "1.2.3.4").is_err(),
        "locked out"
    );
    assert!(
        auth.login("long-enough-2", "5.6.7.8").is_ok(),
        "other addr unaffected"
    );
    // Disable requires current.
    assert!(auth.disable("bad-password").is_err());
    auth.disable("long-enough-2").unwrap();
    assert!(!auth.enabled());
}

#[test]
fn p0_4_corrupt_auth_fails_closed() {
    for text in [
        "{corrupt",
        "",
        "   ",
        "[]",
        // enabled but hash/salt not usable
        r#"{"enabled":true,"salt":"","hash":"","iterations":0}"#,
        r#"{"enabled":true,"salt":"!!!","hash":"AAAA","iterations":210000}"#,
        // iterations DoS bound
        r#"{"enabled":true,"salt":"AAECAwQFBgcICQoLDA0ODw==","hash":"dw2ytVjoFUq7i4rKsvzVGllX6G1aElZh/4uutezowes=","iterations":999999999}"#,
        // disabled but carrying credential material: ambiguous
        r#"{"enabled":false,"salt":"AAECAwQFBgcICQoLDA0ODw==","hash":"dw2ytVjoFUq7i4rKsvzVGllX6G1aElZh/4uutezowes=","iterations":210000}"#,
        // duplicate keys
        r#"{"enabled":false,"enabled":true,"salt":"","hash":"","iterations":0}"#,
        // missing fields
        r#"{"enabled":false}"#,
    ] {
        assert!(
            AuthStore::load_str(text).is_err(),
            "corrupt auth must fail closed: {text}"
        );
    }
    // The legitimate disabled shape still loads as no-password.
    let auth =
        AuthStore::load_str(r#"{"enabled":false,"salt":"","hash":"","iterations":0}"#).unwrap();
    assert!(!auth.enabled());
}

#[test]
fn auth_change_password_rate_limited_per_remote() {
    // Low-iteration stored credential (1000 rounds) so the test is fast;
    // password is "correct horse battery", salt 00..0f.
    let text = r#"{"enabled":true,"salt":"AAECAwQFBgcICQoLDA0ODw==","hash":"AhaeZ02AwPxykuhhDI8XvhQN8GKvmqM+qF6qvs/98I0=","iterations":1000}"#;
    let mut auth = AuthStore::load_str(text).unwrap();
    for _ in 0..5 {
        assert!(
            auth.set_password_from(Some("wrong-password"), "long-enough-9", "1.2.3.4")
                .is_err()
        );
    }
    // Even the correct current password is locked out for that remote.
    let err = auth
        .set_password_from(Some("correct horse battery"), "long-enough-9", "1.2.3.4")
        .unwrap_err();
    assert!(
        matches!(err, fnp_store::AuthError::TooManyAttempts),
        "{err}"
    );
    // Another remote is unaffected; disable is rate-limited the same way.
    for _ in 0..5 {
        assert!(auth.disable_from("wrong-password", "5.6.7.8").is_err());
    }
    assert!(matches!(
        auth.disable_from("correct horse battery", "5.6.7.8"),
        Err(fnp_store::AuthError::TooManyAttempts)
    ));
    assert!(auth.enabled(), "password unchanged through lockouts");
}

#[test]
fn auth_session_cap_evicts_oldest() {
    let text = r#"{"enabled":true,"salt":"AAECAwQFBgcICQoLDA0ODw==","hash":"AhaeZ02AwPxykuhhDI8XvhQN8GKvmqM+qF6qvs/98I0=","iterations":1000}"#;
    let mut auth = AuthStore::load_str(text).unwrap();
    let first = auth.login("correct horse battery", "a").unwrap();
    let mut last = String::new();
    for _ in 0..40 {
        last = auth.login("correct horse battery", "a").unwrap();
    }
    assert!(!auth.valid_token(&first), "oldest session evicted at cap");
    assert!(auth.valid_token(&last));
}

#[test]
fn p0_5_malformed_switches_refused_at_load() {
    for text in [
        r#"{"switches":[]}"#,
        r#"{"switches":{"global":true}}"#,
        r#"{"scenes":[]}"#,
        r#"{"sensors":"x"}"#,
        r#"{"next_custom_aid":"100"}"#,
        r#"{"switches":{"global":{"enabled":true},"global":{"enabled":false}}}"#,
        "[]",
        "{corrupt",
    ] {
        assert!(
            SwitchesDoc::load_str(text).is_err(),
            "malformed switches must refuse load: {text}"
        );
    }
}

#[test]
fn switches_big_integer_and_unknown_fields_round_trip() {
    let text = r#"{"version":1,"next_camera_aid":10,"next_custom_aid":100,"switches":{"global":{"name":"g","type":"global","target":{"kind":"all","id":""},"enabled":true,"aid":2,"future_big":123456789012345678901234567890}},"scenes":{},"sensors":{}}"#;
    let mut doc = SwitchesDoc::load_str(text).unwrap();
    doc.set_enabled("global", false, "2027-01-02T00:00:00Z")
        .unwrap();
    let out = serde_json::to_string(&doc.root).unwrap();
    assert!(
        out.contains("123456789012345678901234567890"),
        "big integer decayed: {out}"
    );
}

#[test]
fn reconcile_atomic_and_capped() {
    let mut doc = SwitchesDoc::load_str(&fixture("switches/sample-data.json")).unwrap();
    let before = doc.root.clone();
    // Second id invalid: first must not be left in memory.
    assert!(
        doc.reconcile_cameras(
            &["good_cam".into(), "bad cam!".into()],
            "2027-01-02T00:00:00Z"
        )
        .is_err()
    );
    assert_eq!(doc.root, before, "partial reconcile mutated the doc");
    // Caps: count, id length (slug <= 64).
    let many: Vec<String> = (0..300).map(|i| format!("cam{i}")).collect();
    assert!(
        doc.reconcile_cameras(&many, "2027-01-02T00:00:00Z")
            .is_err()
    );
    assert_eq!(doc.root, before);
    assert!(
        doc.reconcile_cameras(&["x".repeat(100)], "2027-01-02T00:00:00Z")
            .is_err()
    );
    assert_eq!(doc.root, before);
}

#[test]
fn switches_external_edit_and_backup() {
    let dir = std::env::temp_dir().join(format!("fnp-store-ext-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("switches.json");
    std::fs::write(&path, fixture("switches/sample-data.json")).unwrap();
    let mut doc = SwitchesDoc::load_file(&path).unwrap();
    doc.set_enabled("global", false, "2027-01-02T00:00:00Z")
        .unwrap();
    doc.save().unwrap();
    let names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        names.iter().any(|n| n.starts_with("switches.json.bak.")),
        "backup written: {names:?}"
    );
    // Hand edit, then save must refuse instead of overwriting.
    std::fs::write(&path, fixture("switches/instant-multi.json")).unwrap();
    doc.set_enabled("global", true, "2027-01-02T00:01:00Z")
        .unwrap();
    assert!(matches!(
        doc.save(),
        Err(fnp_store::SwitchError::ExternalChange)
    ));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        fixture("switches/instant-multi.json")
    );
    std::fs::remove_dir_all(&dir).ok();
}
