use fnp_config::{ConfigDoc, PatchRequest, canonical_json};
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn fixture(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn patch(changes: Vec<(&str, Json)>) -> PatchRequest {
    PatchRequest {
        version: None,
        changes: changes
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect::<BTreeMap<_, _>>(),
        clear: vec![],
        only_if_missing: vec![],
    }
}

/// Leaf paths whose canonical value differs between two DOMs.
fn diff_paths(a: &Json, b: &Json, prefix: &str, out: &mut Vec<String>) {
    match (a, b) {
        (Json::Object(ma), Json::Object(mb)) => {
            let mut keys: Vec<&String> = ma.keys().chain(mb.keys()).collect();
            keys.sort();
            keys.dedup();
            for k in keys {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                match (ma.get(k), mb.get(k)) {
                    (Some(x), Some(y)) => diff_paths(x, y, &path, out),
                    _ => out.push(path),
                }
            }
        }
        (Json::Array(aa), Json::Array(ab)) => {
            for i in 0..aa.len().max(ab.len()) {
                let path = format!("{prefix}[{i}]");
                match (aa.get(i), ab.get(i)) {
                    (Some(x), Some(y)) => diff_paths(x, y, &path, out),
                    _ => out.push(path),
                }
            }
        }
        _ => {
            if canonical_json(a) != canonical_json(b) {
                out.push(prefix.to_string());
            }
        }
    }
}

fn changed(doc_before: &Json, doc: &ConfigDoc) -> Vec<String> {
    let mut out = Vec::new();
    diff_paths(doc_before, &doc.file, "", &mut out);
    out
}

#[test]
fn example_config_loads_and_validates() {
    let doc = ConfigDoc::load_str(&fixture("config/example-config.yml"), &[]).unwrap();
    let v = doc.validate();
    assert!(v.errors.is_empty(), "errors: {:?}", v.errors);
    assert_eq!(doc.typed().api_port, 8000);
    assert_eq!(doc.typed().mode, "reviews");
}

#[test]
fn full_298_loads_all_providers_and_unknown_keys() {
    let doc = ConfigDoc::load_str(&fixture("config/full-298.yml"), &[]).unwrap();
    let v = doc.validate();
    assert!(v.errors.is_empty(), "errors: {:?}", v.errors);
    let typed = doc.typed();
    for provider in fnp_core::PROVIDERS {
        assert!(
            typed.profiles.iter().any(|p| p.provider == provider),
            "missing provider {provider}"
        );
    }
    // 12 providers + second telegram profile, order preserved.
    assert_eq!(typed.profiles.len(), 13);
    assert_eq!(
        typed
            .profiles
            .iter()
            .filter(|p| p.provider == "telegram")
            .count(),
        2
    );
    let unknown = doc.unknown_keys();
    assert!(
        unknown.contains(&"future_feature".to_string()),
        "{unknown:?}"
    );
    assert!(unknown.contains(&"alerts.general.future_knob".to_string()));
    assert!(unknown.contains(&"alerts.telegram[0].future_profile_key".to_string()));
    assert_eq!(unknown.len(), 3, "only planted unknown keys: {unknown:?}");
    assert!(
        typed.general.stats_digest.is_some(),
        "legacy stats_digest read"
    );
    assert_eq!(typed.general.scheduled_summaries.len(), 1);
    assert!(!typed.general.scheduled_summaries[0].legacy_derived);
    let report = doc.migration_report();
    // M3: all twelve providers send, so nothing is unsupported.
    assert_eq!(
        report.unsupported_enabled_profiles.len(),
        0,
        "{:?}",
        report.unsupported_enabled_profiles
    );
    assert!(
        report
            .new_keys_present
            .iter()
            .any(|k| k.contains("attach_snapshot"))
    );
}

#[test]
fn dom_roundtrip_preserves_unknown_and_order() {
    let doc = ConfigDoc::load_str(&fixture("config/full-298.yml"), &[]).unwrap();
    let emitted = fnp_config::emit_dom(&doc.file).unwrap();
    let again = ConfigDoc::load_str(&emitted, &[]).unwrap();
    assert_eq!(canonical_json(&doc.file), canonical_json(&again.file));
    assert_eq!(doc.unknown_keys(), again.unknown_keys());
    let top: Vec<&String> = again.file.as_object().unwrap().keys().collect();
    assert_eq!(top[0], "app");
    assert!(emitted.contains("future_feature"));
    assert!(
        emitted.contains("'08:00'") || emitted.contains("\"08:00\"") || emitted.contains("08:00")
    );
}

#[test]
fn cutface_report_hits() {
    let doc = ConfigDoc::load_str(&fixture("config/cutface.yml"), &[]).unwrap();
    let report = doc.migration_report();
    let codes: Vec<&str> = report
        .cut_face_hits
        .iter()
        .map(|h| h.code.as_str())
        .collect();
    for code in [
        "events_mode",
        "webapi_polling",
        "matrix_e2ee",
        "smtp_authtype_longtail",
    ] {
        assert!(codes.contains(&code), "missing {code}: {codes:?}");
    }
    assert!(
        report
            .cut_face_hits
            .iter()
            .find(|h| h.code == "events_mode")
            .unwrap()
            .blocking_at_ga
    );
    // M3 sends 12/12: no profile is unsupported any more, and the
    // xoauth2 smtp profile (index 1) produces no long-tail hit —
    // only the scram-sha-256 profile (index 0) does.
    assert!(report.unsupported_enabled_profiles.is_empty());
    assert!(report.unsupported_profiles.is_empty());
    let smtp_hits: Vec<&str> = report
        .cut_face_hits
        .iter()
        .filter(|h| h.code == "smtp_authtype_longtail")
        .map(|h| h.detail.as_str())
        .collect();
    assert_eq!(smtp_hits.len(), 1, "{smtp_hits:?}");
    assert!(smtp_hits[0].contains("scram-sha-256"), "{smtp_hits:?}");
    // Legacy digest derives a simple-managed task with heartbeat on.
    let typed = doc.typed();
    assert_eq!(typed.general.scheduled_summaries.len(), 1);
    let task = &typed.general.scheduled_summaries[0];
    assert!(task.legacy_derived && task.simple_managed && task.content_heartbeat);
    assert_eq!(task.repeat_type, "custom");
    assert_eq!(task.weekdays, vec![1]);
}

#[test]
fn cst_patch_preserves_comments_and_isolates_diff() {
    let source = fixture("config/example-config.yml");
    let comments_before = source
        .lines()
        .filter(|l| l.trim_start().starts_with('#'))
        .count();
    let mut doc = ConfigDoc::load_str(&source, &[]).unwrap();
    let before = doc.file.clone();
    let outcome = doc
        .apply_advanced_patch(&patch(vec![("app.api.port", json!(8123))]))
        .unwrap();
    assert_eq!(
        outcome.write_mode, "cst",
        "fallback: {:?}",
        outcome.fallback_reason
    );
    let comments_after = doc
        .source
        .lines()
        .filter(|l| l.trim_start().starts_with('#'))
        .count();
    assert_eq!(comments_before, comments_after);
    assert_eq!(changed(&before, &doc), vec!["app.api.port"]);
    assert_eq!(doc.typed().api_port, 8123);
}

#[test]
fn simple_patch_isolation_matrix() {
    // MAPPING §5 isolation cases (config side).
    let base = fixture("config/full-298.yml");

    // language only
    let mut doc = ConfigDoc::load_str(&base, &[]).unwrap();
    let before = doc.file.clone();
    doc.apply_simple_patch(&patch(vec![("alerts.general.language", json!("en"))]))
        .unwrap();
    assert_eq!(changed(&before, &doc), vec!["alerts.general.language"]);

    // chips: managed-set merge keeps non-managed + block untouched.
    let mut doc = ConfigDoc::load_str(&base, &[]).unwrap();
    doc.apply_advanced_patch(&patch(vec![
        (
            "alerts.labels.allow",
            json!(["person", "motorcycle", "cat"]),
        ),
        ("alerts.labels.block", json!(["dog"])),
    ]))
    .unwrap();
    let before = doc.file.clone();
    doc.apply_simple_patch(&patch(vec![(
        "alerts.labels.allow",
        json!(["person", "car"]),
    )]))
    .unwrap();
    let diff = changed(&before, &doc);
    assert!(
        diff.iter().all(|p| p.starts_with("alerts.labels.allow")),
        "{diff:?}"
    );
    assert_eq!(
        doc.typed().labels_allow,
        vec!["motorcycle", "person", "car"]
    );
    assert_eq!(doc.typed().labels_block, vec!["dog"]);

    // attach_snapshot only
    let mut doc = ConfigDoc::load_str(&base, &[]).unwrap();
    let before = doc.file.clone();
    doc.apply_simple_patch(&patch(vec![(
        "alerts.general.attach_snapshot",
        json!(false),
    )]))
    .unwrap();
    assert_eq!(
        changed(&before, &doc),
        vec!["alerts.general.attach_snapshot"]
    );

    // channel [0] only; [1] untouched
    let mut doc = ConfigDoc::load_str(&base, &[]).unwrap();
    let before = doc.file.clone();
    doc.apply_simple_patch(&patch(vec![("alerts.telegram[0].enabled", json!(false))]))
        .unwrap();
    assert_eq!(changed(&before, &doc), vec!["alerts.telegram[0].enabled"]);

    // connection fields only
    let mut doc = ConfigDoc::load_str(&base, &[]).unwrap();
    let before = doc.file.clone();
    doc.apply_simple_patch(&patch(vec![
        ("frigate.server", json!("http://frigate.local:5000")),
        ("frigate.mqtt.port", json!(1884)),
    ]))
    .unwrap();
    let mut diff = changed(&before, &doc);
    diff.sort();
    assert_eq!(diff, vec!["frigate.mqtt.port", "frigate.server"]);

    // scheduled summaries: only the simple task changes
    let mut doc = ConfigDoc::load_str(&base, &[]).unwrap();
    let mut tasks = doc.file["alerts"]["general"]["scheduled_summaries"].clone();
    tasks[0]["enabled"] = json!(true);
    tasks[0]["times"] = json!(["07:30", "08:00"]);
    let before = doc.file.clone();
    doc.apply_simple_patch(&patch(vec![("alerts.general.scheduled_summaries", tasks)]))
        .unwrap();
    let diff = changed(&before, &doc);
    assert!(
        diff.iter()
            .all(|p| p.starts_with("alerts.general.scheduled_summaries[0]")),
        "{diff:?}"
    );
    // legacy stats_digest key untouched
    assert_eq!(
        before["alerts"]["general"]["stats_digest"],
        doc.file["alerts"]["general"]["stats_digest"]
    );
}

#[test]
fn simple_whitelist_rejects_whole_request() {
    let base = fixture("config/full-298.yml");
    for path in [
        "alerts.routing.no_match",
        "alerts.telegram[1].enabled",
        "frigate.cameras.exclude",
        "alerts.general.cooldown",
        "future_feature.enabled",
    ] {
        let mut doc = ConfigDoc::load_str(&base, &[]).unwrap();
        let source_before = doc.source.clone();
        let err = doc
            .apply_simple_patch(&patch(vec![(path, json!(true))]))
            .unwrap_err();
        assert_eq!(err.status, 400, "{path}: {err}");
        assert_eq!(doc.source, source_before, "{path} mutated file");
    }
}

#[test]
fn simple_patch_opens_five_m3_channels() {
    // M3 integration: the simple whitelist covers all twelve
    // providers, including the five that were M1-unsupported.
    let base = fixture("config/full-298.yml");
    for provider in ["pushover", "apprise_api", "mattermost", "matrix", "signal"] {
        let mut doc = ConfigDoc::load_str(&base, &[]).unwrap();
        let path = format!("alerts.{provider}[0].enabled");
        let outcome = doc
            .apply_simple_patch(&patch(vec![(&path, json!(false))]))
            .unwrap_or_else(|e| panic!("{provider}: {e}"));
        assert!(
            outcome.changed_paths.contains(&path),
            "{provider}: {:?}",
            outcome.changed_paths
        );
    }
}

#[test]
fn version_conflict_409_and_env_managed_409() {
    let base = fixture("config/full-298.yml");
    let mut doc = ConfigDoc::load_str(&base, &[]).unwrap();
    let mut req = patch(vec![("alerts.general.language", json!("en"))]);
    req.version = Some("stale-token".into());
    let err = doc.apply_simple_patch(&req).unwrap_err();
    assert_eq!(err.status, 409);
    assert_eq!(
        err.current_version.as_deref(),
        Some(doc.version_token().as_str())
    );

    let env = vec![("FN_FRIGATE__MQTT__PORT".to_string(), "1884".to_string())];
    let mut doc = ConfigDoc::load_str(&base, &env).unwrap();
    assert_eq!(
        doc.typed().frigate.mqtt_port,
        1884,
        "env override applies to typed view"
    );
    let err = doc
        .apply_simple_patch(&patch(vec![("frigate.mqtt.port", json!(1885))]))
        .unwrap_err();
    assert_eq!(err.status, 409);
    assert_eq!(err.code, "env_managed");
}

#[test]
fn env_override_lists_and_headers() {
    let env = vec![
        ("FN_FRIGATE__CAMERAS__EXCLUDE".into(), "cam1;cam2".into()),
        (
            "FN_FRIGATE__HEADERS".into(),
            "Authorization: Basic abc;X-Test: 1".into(),
        ),
        ("FN_ALERTS__GENERAL__LANGUAGE".into(), "en".into()),
    ];
    let doc = ConfigDoc::load_str("frigate:\n  server: http://f:5000\n", &env).unwrap();
    assert_eq!(doc.typed().cameras_exclude, vec!["cam1", "cam2"]);
    assert_eq!(doc.typed().general.language, "en");
    assert_eq!(
        doc.effective["frigate"]["headers"][0]["Authorization"],
        json!("Basic abc")
    );
    // Env values are not written into the file DOM.
    assert!(doc.file.get("alerts").is_none());
}

#[test]
fn secret_masking_noop_and_clear() {
    let base = fixture("config/full-298.yml");
    let mut doc = ConfigDoc::load_str(&base, &[]).unwrap();
    let masked = serde_json::to_string(&doc.masked_file()).unwrap();
    assert!(
        !masked.contains("sample-token"),
        "secret leaked in masked view"
    );
    assert!(!masked.contains("sample-password"));
    assert!(masked.contains("\"set\":true"));
    // Empty-string secret patch is a no-op.
    let outcome = doc
        .apply_simple_patch(&patch(vec![("alerts.telegram[0].token", json!(""))]))
        .unwrap();
    assert!(outcome.changed_paths.is_empty());
    assert_eq!(outcome.write_mode, "none");
    // Explicit clear empties it (disable first: clearing a live
    // channel's token is a validation error, by design).
    doc.apply_simple_patch(&patch(vec![("alerts.telegram[0].enabled", json!(false))]))
        .unwrap();
    let mut req = patch(vec![]);
    req.clear = vec!["alerts.telegram[0].token".into()];
    doc.apply_simple_patch(&req).unwrap();
    assert_eq!(doc.file["alerts"]["telegram"][0]["token"], json!(""));
}

#[test]
fn probe_only_if_missing_never_overwrites() {
    let mut doc = ConfigDoc::load_str(
        "frigate:\n  server: http://f:5000\n  mqtt:\n    port: 1883\n",
        &[],
    )
    .unwrap();
    let mut req = patch(vec![
        ("frigate.mqtt.port", json!(9999)),
        ("frigate.mqtt.server", json!("mqtt.local")),
        ("frigate.mqtt.enabled", json!(true)),
    ]);
    req.only_if_missing = vec![
        "frigate.mqtt.port".into(),
        "frigate.mqtt.server".into(),
        "frigate.mqtt.enabled".into(),
    ];
    let outcome = doc.apply_simple_patch(&req).unwrap();
    assert!(
        outcome
            .skipped_paths
            .contains(&"frigate.mqtt.port".to_string())
    );
    assert_eq!(doc.typed().frigate.mqtt_port, 1883);
    assert_eq!(doc.typed().frigate.mqtt_server, "mqtt.local");
    assert!(doc.typed().frigate.mqtt_enabled);
}

#[test]
fn new_key_insert_keeps_comments() {
    let source = "# top comment\nalerts:\n  general:\n    language: zh # inline\n";
    let mut doc = ConfigDoc::load_str(source, &[]).unwrap();
    let outcome = doc
        .apply_simple_patch(&patch(vec![(
            "alerts.general.attach_snapshot",
            json!(false),
        )]))
        .unwrap();
    assert_eq!(
        outcome.write_mode, "cst",
        "fallback: {:?}",
        outcome.fallback_reason
    );
    assert!(doc.source.contains("# top comment"));
    assert!(doc.source.contains("# inline"));
    assert!(!doc.typed().general.attach_snapshot);
}

#[test]
fn merge_key_expands_explicit_wins() {
    // P1-1: a stock config with << must start, expanded, with the
    // expansion named in the migration report.
    let doc = ConfigDoc::load_str(
        "base: &b\n  x: 1\n  y: base\nderived:\n  <<: *b\n  y: 2\n",
        &[],
    )
    .unwrap();
    assert_eq!(doc.file["derived"]["x"], json!(1));
    assert_eq!(doc.file["derived"]["y"], json!(2), "explicit key wins");
    assert_eq!(doc.merge_keys_expanded, vec!["derived"]);
    let report = doc.migration_report();
    assert_eq!(report.merge_keys_expanded, vec!["derived"]);
    // Sequence form: earlier mapping wins.
    let doc = ConfigDoc::load_str(
        "a: &a\n  x: 1\nb: &b\n  x: 9\n  z: 3\nd:\n  <<: [*a, *b]\n",
        &[],
    )
    .unwrap();
    assert_eq!(doc.file["d"]["x"], json!(1));
    assert_eq!(doc.file["d"]["z"], json!(3));
    // Non-mapping merge value blocks explicitly, never guesses.
    let err = ConfigDoc::load_str("d:\n  <<: 42\n", &[]).unwrap_err();
    assert!(err.to_string().contains("merge key"), "{err}");
}

#[test]
fn validation_blocks_new_errors_only() {
    // Pre-existing unrelated error does not block a simple save.
    let mut doc = ConfigDoc::load_str(
        "alerts:\n  general:\n    language: zh\n    visit_merge: bogus\n",
        &[],
    )
    .unwrap();
    assert!(!doc.validate().errors.is_empty());
    let outcome = doc
        .apply_simple_patch(&patch(vec![("alerts.general.language", json!("en"))]))
        .unwrap();
    assert!(outcome.warnings.iter().any(|w| w.contains("pre-existing")));
    // A patch introducing an error is rejected whole.
    let err = doc
        .apply_simple_patch(&patch(vec![("alerts.general.language", json!("fr"))]))
        .unwrap_err();
    assert_eq!(err.status, 400);
    assert_eq!(doc.typed().general.language, "en");
}

#[test]
fn p0_1_clear_cannot_bypass_simple_guards() {
    let base = "alerts:\n  labels:\n    allow: [person, motorcycle]\n  general:\n    language: zh\n    scheduled_summaries:\n      - id: adv1\n        enabled: true\n        times: ['08:00']\n        repeat: {type: daily, weekdays: []}\n        content: {counts: true, snapshots: false, heartbeat: true}\n        targets: [{provider: telegram, index: 0}]\n        simple_managed: false\n      - id: simple1\n        enabled: false\n        times: ['08:00']\n        repeat: {type: daily, weekdays: []}\n        content: {counts: true, snapshots: false, heartbeat: true}\n        targets: []\n        simple_managed: true\n";
    // clear scheduled_summaries / labels.allow in simple: 400, untouched.
    for path in ["alerts.general.scheduled_summaries", "alerts.labels.allow"] {
        let mut doc = ConfigDoc::load_str(base, &[]).unwrap();
        let before = doc.file.clone();
        let mut req = patch(vec![]);
        req.clear = vec![path.into()];
        let err = doc.apply_simple_patch(&req).unwrap_err();
        assert_eq!(err.status, 400, "{path}: {err}");
        assert_eq!(doc.file, before, "{path} clear mutated config");
    }
    // Whole-array replacement adding a NEW non-simple task: 400.
    let mut doc = ConfigDoc::load_str(base, &[]).unwrap();
    let mut tasks = doc.file["alerts"]["general"]["scheduled_summaries"].clone();
    tasks.as_array_mut().unwrap().push(json!({
        "id": "injected", "enabled": true, "times": ["09:00"],
        "repeat": {"type": "daily", "weekdays": []},
        "content": {"counts": true, "snapshots": false, "heartbeat": false},
        "targets": [{"provider": "telegram", "index": 0}],
        "simple_managed": false
    }));
    let err = doc
        .apply_simple_patch(&patch(vec![("alerts.general.scheduled_summaries", tasks)]))
        .unwrap_err();
    assert_eq!(err.status, 400, "{err}");
    // Deleting the advanced task via replacement: 400.
    let mut doc = ConfigDoc::load_str(base, &[]).unwrap();
    let only_simple = json!([doc.file["alerts"]["general"]["scheduled_summaries"][1].clone()]);
    assert!(
        doc.apply_simple_patch(&patch(vec![(
            "alerts.general.scheduled_summaries",
            only_simple
        )]))
        .is_err()
    );
    // Editing only the simple task: ok, advanced task verbatim.
    let mut doc = ConfigDoc::load_str(base, &[]).unwrap();
    let mut tasks = doc.file["alerts"]["general"]["scheduled_summaries"].clone();
    tasks[1]["enabled"] = json!(true);
    doc.apply_simple_patch(&patch(vec![("alerts.general.scheduled_summaries", tasks)]))
        .unwrap();
    assert_eq!(
        doc.file["alerts"]["general"]["scheduled_summaries"][0]["id"],
        json!("adv1")
    );
    // Advanced endpoint CAN edit/delete non-simple tasks and clear labels.
    let mut doc = ConfigDoc::load_str(base, &[]).unwrap();
    let mut tasks = doc.file["alerts"]["general"]["scheduled_summaries"].clone();
    tasks[0]["times"] = json!(["10:00"]);
    doc.apply_advanced_patch(&patch(vec![("alerts.general.scheduled_summaries", tasks)]))
        .unwrap();
    let mut req = patch(vec![]);
    req.clear = vec!["alerts.labels.allow".into()];
    doc.apply_advanced_patch(&req).unwrap();
    assert!(doc.file["alerts"]["labels"].get("allow").is_none());
}

#[test]
fn p0_2_secret_masking_covers_all_credential_classes() {
    let source = "\
frigate:
  server: http://f:5000
  headers:
    - Authorization: Bearer FRIGATESECRET
alerts:
  general:
    language: zh
    future_knob: UNKNOWNSECRET
  apprise_api:
    - enabled: false
      server: http://apprise:8000
      urls: ['tgram://BOTSECRET/123']
  webhook:
    - enabled: false
      server: https://hooks.example.com/SECRETPath
      headers:
        - Authorization: Bearer HOOKSECRET
  ntfy:
    - enabled: false
      server: https://ntfy.sh
      topic: TOPICSECRET
      headers:
        - Authorization: Bearer NTFYSECRET
  telegram:
    - enabled: false
      token: TGSECRET
      chatid: -100777
  matrix:
    - enabled: false
      server: https://matrix.example.com
      username: bot
      password: MATRIXSECRET
      roomid: '!ROOMSECRET:example.com'
  signal:
    - enabled: false
      server: http://signal:8080
      account: '+15550001111'
      recipients: ['+15550002222']
  bark:
    - enabled: false
      device_key: BARKSECRET
      server: https://api.day.app
x_anchor: &a ANCHORSECRET
future_feature:
  note: FUTURESECRET
";
    let doc = ConfigDoc::load_str(source, &[]).unwrap();
    let masked = serde_json::to_string(&doc.masked_file()).unwrap();
    let typed = serde_json::to_string(&doc.typed()).unwrap();
    for secret in [
        "FRIGATESECRET",
        "UNKNOWNSECRET",
        "BOTSECRET",
        "SECRETPath",
        "HOOKSECRET",
        "TOPICSECRET",
        "NTFYSECRET",
        "TGSECRET",
        "-100777",
        "MATRIXSECRET",
        "ROOMSECRET",
        "+15550001111",
        "+15550002222",
        "BARKSECRET",
        "ANCHORSECRET",
        "FUTURESECRET",
    ] {
        assert!(!masked.contains(secret), "{secret} leaked in masked_file");
        assert!(!typed.contains(secret), "{secret} leaked in typed view");
    }
    // Markers still say "set", and non-secret fields stay visible.
    assert!(masked.contains("\"set\":true"));
    assert!(masked.contains("https://ntfy.sh"));
    assert!(masked.contains("bot"));
}

#[test]
fn p0_3_env_index_path_409_and_typed_coercion() {
    let base =
        "alerts:\n  telegram:\n    - enabled: true\n      token: file-token\n      chatid: 123\n";
    // Indexed env path is env-managed for the bracket patch path.
    let env = vec![(
        "FN_ALERTS__TELEGRAM__0__TOKEN".to_string(),
        "ENVSECRET".to_string(),
    )];
    let mut doc = ConfigDoc::load_str(base, &env).unwrap();
    assert_eq!(doc.env_managed_paths(), vec!["alerts.telegram[0].token"]);
    let err = doc
        .apply_simple_patch(&patch(vec![("alerts.telegram[0].token", json!("new"))]))
        .unwrap_err();
    assert_eq!(err.status, 409);
    assert_eq!(err.code, "env_managed");
    // Dotted-index spelling is the same path, also 409.
    let err = doc
        .apply_simple_patch(&patch(vec![("alerts.telegram.0.token", json!("new"))]))
        .unwrap_err();
    assert_eq!(err.status, 409);

    // Purely numeric token stays a string and counts as set.
    let env = vec![(
        "FN_ALERTS__TELEGRAM__0__TOKEN".to_string(),
        "12345678".to_string(),
    )];
    let doc = ConfigDoc::load_str(base, &env).unwrap();
    assert_eq!(
        doc.effective["alerts"]["telegram"][0]["token"],
        json!("12345678")
    );
    assert!(
        doc.validate().errors.is_empty(),
        "{:?}",
        doc.validate().errors
    );

    // No-index profile env is ignored with a warning, array intact.
    let env = vec![(
        "FN_ALERTS__TELEGRAM__TOKEN".to_string(),
        "ENVSECRET".to_string(),
    )];
    let doc = ConfigDoc::load_str(base, &env).unwrap();
    assert!(doc.effective["alerts"]["telegram"].is_array());
    assert_eq!(doc.typed().profiles.len(), 1);
    assert!(
        doc.env_warnings.iter().any(|w| w.contains("index")),
        "{:?}",
        doc.env_warnings
    );

    // Secret-path traversal is refused, not read.
    let env = vec![(
        "FN_FRIGATE__PASSWORD".to_string(),
        "/run/secrets/../etc/passwd".to_string(),
    )];
    let doc = ConfigDoc::load_str("frigate:\n  server: http://f:5000\n", &env).unwrap();
    assert!(doc.env_overrides.is_empty());
    assert!(!doc.env_warnings.is_empty());
}

#[test]
fn p0_6_wrong_typed_patch_values_rejected() {
    let base = "frigate:\n  server: http://f:5000\n  mqtt:\n    enabled: true\n    server: mqtt.local\n    port: 1883\nalerts:\n  general:\n    language: zh\n";
    for (path, value) in [
        ("alerts.general.language", json!(123)),
        ("frigate.mqtt.port", json!(99999)),
        ("frigate.mqtt.port", json!("1883")),
        ("frigate.mqtt.enabled", json!("yes")),
        ("frigate.server", json!(42)),
    ] {
        let mut doc = ConfigDoc::load_str(base, &[]).unwrap();
        let before = doc.file.clone();
        let err = doc
            .apply_simple_patch(&patch(vec![(path, value)]))
            .unwrap_err();
        assert_eq!(err.status, 400, "{path}: {err}");
        assert_eq!(doc.file, before, "{path} mutated config");
    }
    // Stock wrong-typed file: validation names it, not silent default.
    let doc = ConfigDoc::load_str("alerts:\n  general:\n    language: 123\n", &[]).unwrap();
    assert!(
        doc.validate().errors.iter().any(|e| e.contains("language")),
        "{:?}",
        doc.validate().errors
    );
    // targets index as string is an error, not -1 (all profiles).
    let doc = ConfigDoc::load_str(
        "alerts:\n  general:\n    scheduled_summaries:\n      - id: t1\n        enabled: false\n        times: ['08:00']\n        targets: [{provider: telegram, index: '0'}]\n        simple_managed: true\n",
        &[],
    )
    .unwrap();
    assert!(
        doc.validate().errors.iter().any(|e| e.contains("index")),
        "{:?}",
        doc.validate().errors
    );
}

#[test]
fn only_if_missing_fills_null_empty_and_zero_port() {
    let mut doc = ConfigDoc::load_str(
        "frigate:\n  server: http://f:5000\n  mqtt:\n    server:\n    port: 0\n    username: ''\n    topic_prefix: frigate\n",
        &[],
    )
    .unwrap();
    let mut req = patch(vec![
        ("frigate.mqtt.server", json!("mqtt.local")),
        ("frigate.mqtt.port", json!(1883)),
        ("frigate.mqtt.username", json!("probe-user")),
        ("frigate.mqtt.topic_prefix", json!("other")),
    ]);
    req.only_if_missing = vec![
        "frigate.mqtt.server".into(),
        "frigate.mqtt.port".into(),
        "frigate.mqtt.username".into(),
        "frigate.mqtt.topic_prefix".into(),
    ];
    let outcome = doc.apply_simple_patch(&req).unwrap();
    assert_eq!(doc.typed().frigate.mqtt_server, "mqtt.local");
    assert_eq!(doc.typed().frigate.mqtt_port, 1883);
    assert_eq!(doc.typed().frigate.mqtt_username, "probe-user");
    assert_eq!(
        doc.typed().frigate.mqtt_topic_prefix,
        "frigate",
        "present value never overwritten"
    );
    assert!(
        outcome
            .skipped_paths
            .contains(&"frigate.mqtt.topic_prefix".to_string())
    );
}

#[test]
fn external_edit_blocks_patch_and_backups_prune_only_own() {
    let dir = std::env::temp_dir().join(format!("fnp-config-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.yml");
    std::fs::write(&path, "alerts:\n  general:\n    language: zh\n").unwrap();
    // User backup files sharing the prefix must survive pruning.
    for i in 0..25 {
        std::fs::write(dir.join(format!("config.yml.bak.user{i:02}")), "user").unwrap();
    }
    let mut doc = ConfigDoc::load_file(&path).unwrap();
    doc.apply_simple_patch(&patch(vec![("alerts.general.language", json!("en"))]))
        .unwrap();
    doc.apply_simple_patch(&patch(vec![("alerts.general.language", json!("zh"))]))
        .unwrap();
    let names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(
        names.iter().filter(|n| n.contains(".bak.user")).count(),
        25,
        "user backups pruned: {names:?}"
    );
    let own: Vec<&String> = names
        .iter()
        .filter(|n| n.starts_with("config.yml.bak.") && !n.contains("user"))
        .collect();
    assert_eq!(
        own.len(),
        2,
        "same-second patches keep distinct backups: {names:?}"
    );

    // External edit behind the loaded doc: patch 409s, edit survives.
    std::fs::write(&path, "alerts:\n  general:\n    language: en # hand edit\n").unwrap();
    let err = doc
        .apply_simple_patch(&patch(vec![("alerts.general.language", json!("zh"))]))
        .unwrap_err();
    assert_eq!(err.status, 409);
    assert_eq!(err.code, "external_change");
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("hand edit")
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn report_covers_disabled_cutface_and_key_presence() {
    let doc = ConfigDoc::load_str(
        "app:\n  internal:\n    http: {timeout: 5}\n  theme: dark-blue\nalerts:\n  general:\n    notify_once: false\n    ask_genai_enabled: false\n  matrix:\n    - enabled: false\n      server: https://m.example.com\n      username: bot\n      password: x\n      roomid: '!r:example.com'\n  smtp:\n    - enabled: false\n      server: smtp.example.com\n      port: 587\n      authtype: cram-md5\n      from: a@example.com\n      recipient: b@example.com\n",
        &[],
    )
    .unwrap();
    let report = doc.migration_report();
    let codes: Vec<&str> = report
        .cut_face_hits
        .iter()
        .map(|h| h.code.as_str())
        .collect();
    for code in [
        "matrix_e2ee",
        "smtp_authtype_longtail",
        "notify_once_legacy",
        "ask_genai",
        "app_internal_http",
        "legacy_theme",
    ] {
        assert!(codes.contains(&code), "missing {code}: {codes:?}");
    }
    // M3: matrix sends (E2EE rooms are the cut face, not the
    // channel), so no profile is unsupported.
    assert!(report.unsupported_profiles.is_empty());
    assert!(report.unsupported_enabled_profiles.is_empty());
    assert!(
        report.notes.iter().any(|n| n.contains("ledger")),
        "ledger debt must be named: {:?}",
        report.notes
    );
}

#[test]
fn advanced_element_paths_and_profile_clear() {
    let base = "frigate:\n  server: http://f:5000\n  headers:\n    - Authorization: Bearer old\nalerts:\n  labels:\n    allow: [person, car]\n  telegram:\n    - enabled: false\n      token: t1\n      chatid: 1\n    - enabled: false\n      token: t2\n      chatid: 2\n";
    let mut doc = ConfigDoc::load_str(base, &[]).unwrap();
    doc.apply_advanced_patch(&patch(vec![
        ("frigate.headers[0].Authorization", json!("Bearer new")),
        ("alerts.labels.allow[0]", json!("dog")),
    ]))
    .unwrap();
    assert_eq!(
        doc.file["frigate"]["headers"][0]["Authorization"],
        json!("Bearer new")
    );
    assert_eq!(doc.file["alerts"]["labels"]["allow"][0], json!("dog"));
    // Clear a whole profile element (advanced only).
    let mut req = patch(vec![]);
    req.clear = vec!["alerts.telegram[0]".into()];
    doc.apply_advanced_patch(&req).unwrap();
    assert_eq!(doc.file["alerts"]["telegram"].as_array().unwrap().len(), 1);
    assert_eq!(doc.file["alerts"]["telegram"][0]["token"], json!("t2"));
}

#[test]
fn validation_delta_counts_duplicate_error_text() {
    // One pre-existing empty-id task; adding a second identical error
    // via patch must be blocked, not waved through as pre-existing.
    let base = "alerts:\n  general:\n    language: zh\n    scheduled_summaries:\n      - id: ''\n        enabled: false\n        times: ['08:00']\n        simple_managed: false\n";
    let mut doc = ConfigDoc::load_str(base, &[]).unwrap();
    assert!(!doc.validate().errors.is_empty());
    let mut tasks = doc.file["alerts"]["general"]["scheduled_summaries"].clone();
    tasks.as_array_mut().unwrap().push(json!({
        "id": "", "enabled": false, "times": ["09:00"], "simple_managed": false
    }));
    let err = doc
        .apply_advanced_patch(&patch(vec![("alerts.general.scheduled_summaries", tasks)]))
        .unwrap_err();
    assert_eq!(err.status, 400, "{err}");
}

#[test]
fn yaml_special_forms_warn_in_report() {
    let doc = ConfigDoc::load_str(
        "alerts:\n  general:\n    language: zh\nfuture:\n  ratio: .inf\n  tagged: !!str hello\n  anchored: &a value\n  alias: *a\ntrue: bool-key\n",
        &[],
    )
    .unwrap();
    let report = doc.migration_report();
    assert!(
        report.yaml_warnings.len() >= 3,
        "{:?}",
        report.yaml_warnings
    );
}

#[test]
fn simple_append_profile_defaults_enabled() {
    let mut doc = ConfigDoc::load_str("alerts:\n  general:\n    language: zh\n", &[]).unwrap();
    doc.apply_simple_patch(&patch(vec![
        ("alerts.telegram[0].token", json!("tok")),
        ("alerts.telegram[0].chatid", json!(123)),
    ]))
    .unwrap();
    assert_eq!(doc.file["alerts"]["telegram"][0]["enabled"], json!(true));
    assert!(doc.typed().profiles[0].enabled);
}

#[test]
fn merge_key_file_patches_without_losing_values() {
    // Patching an explicit key keeps the merge form (CST) and values.
    let mut doc = ConfigDoc::load_str(
        "base: &b\n  language: zh\n  attach_snapshot: true\nalerts:\n  general:\n    <<: *b\n    language: zh\n",
        &[],
    )
    .unwrap();
    assert_eq!(doc.typed().general.language, "zh");
    assert!(doc.typed().general.attach_snapshot);
    doc.apply_simple_patch(&patch(vec![("alerts.general.language", json!("en"))]))
        .unwrap();
    assert_eq!(doc.typed().general.language, "en");
    assert!(doc.typed().general.attach_snapshot, "merged value kept");
    // Reloading the written source still expands identically.
    let again = ConfigDoc::load_str(&doc.source, &[]).unwrap();
    assert_eq!(
        canonical_json(&again.file),
        canonical_json(&doc.file),
        "source: {}",
        doc.source
    );
}

#[test]
fn advanced_mute_patch_roundtrip_and_simple_isolation() {
    // alerts.mute.* is a Rust-line optional key (AUDIT-GO has no such
    // config field): advanced patch accepts it, typed view parses
    // it, simple patch stays isolated, unknown-key report stays clean.
    let mut doc = ConfigDoc::load_str("alerts:\n  general:\n    language: zh\n", &[]).unwrap();
    assert!(!doc.typed().advanced.mute_enabled);
    doc.apply_advanced_patch(&patch(vec![
        ("alerts.mute.enabled", json!(true)),
        ("alerts.mute.cameras", json!(["living", "garage"])),
    ]))
    .unwrap();
    assert!(doc.typed().advanced.mute_enabled);
    assert_eq!(doc.typed().advanced.mute_cameras, ["living", "garage"]);
    assert!(
        !doc.unknown_keys().iter().any(|k| k.contains("mute")),
        "mute keys are registered, not unknown: {:?}",
        doc.unknown_keys()
    );
    let mut doc2 = ConfigDoc::load_str("alerts:\n  general:\n    language: zh\n", &[]).unwrap();
    assert!(
        doc2.apply_simple_patch(&patch(vec![("alerts.mute.enabled", json!(true))]))
            .is_err(),
        "simple patch must not reach alerts.mute"
    );
    // Wrong types are validation errors, not silent coercion.
    let bad = ConfigDoc::load_str(
        "alerts:\n  mute:\n    enabled: yes-please\n    cameras: living\n",
        &[],
    )
    .unwrap();
    let errors = bad.validate().errors.join("\n");
    assert!(errors.contains("alerts.mute.enabled"), "{errors}");
    assert!(errors.contains("alerts.mute.cameras"), "{errors}");
}

#[test]
fn m3_typed_absorption_ranges_and_monitor_url_never_serialized() {
    let yaml = r#"
frigate:
  server: http://frigate:5000
monitor:
  enabled: true
  interval: 30
  url: https://hc.example.invalid/SECRET-PING-KEY
  ignoressl: true
alerts:
  general:
    delivery_retry: {enabled: true, max_age_hours: 100, max_entries: 0}
    mqtt_backfill: {enabled: true}
    disconnect_alerts: {enabled: true, threshold_minutes: 5, reminder_minutes: 2000}
  actions:
    callback_base_url: "https://console.example.invalid/"
  smtp:
    - enabled: true
      server: smtp.example.com
      port: 587
      authtype: XOAUTH2
      from: a@example.com
      recipient: b@example.com
    - enabled: true
      server: smtp.example.com
      port: 587
      authtype: scram-sha-1
      from: a@example.com
      recipient: b@example.com
"#;
    let doc = ConfigDoc::load_str(yaml, &[]).unwrap();
    let typed = doc.typed();
    assert!(typed.monitor_enabled);
    assert!(typed.monitor_ignoressl);
    assert_eq!(
        typed.monitor_url,
        "https://hc.example.invalid/SECRET-PING-KEY"
    );
    // The ping URL is a credential: typed JSON (GET /api/v1/config)
    // must never carry it.
    let serialized = serde_json::to_string(&typed).unwrap();
    assert!(!serialized.contains("SECRET-PING-KEY"), "{serialized}");
    // The masked file DOM is the other half of GET /api/v1/config:
    // monitor.url must be masked there too (typed skip alone leaked
    // it), reported as set, never as plaintext.
    let masked = serde_json::to_string(&doc.masked_file()).unwrap();
    assert!(!masked.contains("SECRET-PING-KEY"), "{masked}");
    assert_eq!(
        doc.masked_file()["monitor"]["url"],
        json!({"set": true}),
        "{masked}"
    );
    assert!(typed.general.delivery_retry_enabled);
    assert_eq!(typed.general.delivery_retry_max_age_hours, Some(100));
    assert!(typed.general.mqtt_backfill_enabled);
    assert!(typed.general.disconnect_alerts.enabled);
    assert_eq!(
        typed.general.actions_callback_base_url,
        "https://console.example.invalid"
    );
    // Go range validation: 100h > 72, 0 entries, reminder > 1440.
    let v = doc.validate();
    let errors = v.errors.join("\n");
    assert!(errors.contains("max_age_hours"), "{errors}");
    assert!(errors.contains("max_entries"), "{errors}");
    assert!(errors.contains("reminder"), "{errors}");
    // SMTP measured table: xoauth2 fine (case-insensitive),
    // scram-sha-1 explicitly unsupported.
    let warnings = v.warnings.join("\n");
    assert!(warnings.contains("scram-sha-1"), "{warnings}");
    assert!(!warnings.contains("smtp[0]"), "{warnings}");
}
