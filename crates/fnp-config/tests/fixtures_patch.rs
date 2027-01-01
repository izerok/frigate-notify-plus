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
    assert_eq!(
        report.unsupported_enabled_profiles.len(),
        5,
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
    assert!(
        report
            .unsupported_enabled_profiles
            .contains(&"matrix#0".to_string())
    );
    assert!(
        report
            .unsupported_enabled_profiles
            .contains(&"pushover#0".to_string())
    );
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
        "alerts.matrix[0].enabled",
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
fn merge_key_is_refused_not_guessed() {
    let err =
        ConfigDoc::load_str("base: &b\n  x: 1\nderived:\n  <<: *b\n  y: 2\n", &[]).unwrap_err();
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
