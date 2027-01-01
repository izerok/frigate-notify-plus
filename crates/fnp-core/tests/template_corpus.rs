//! Template differential gate (M2, SPEC §3.2): every corpus entry
//! must render byte-identical to the vendored Go reference output
//! or error in both engines. DIFF-OUTPUT (both render, bytes
//! differ), SILENT-DIVERGE (Go errors, Rust renders) and
//! RUST-ERRORS-GO-OK are all gate failures — zero tolerance.
//!
//! Corpora:
//! - `samples.json` × `contexts.json` = the 80×3 TEMPLATE-PARITY
//!   baseline, expected outputs in `go-expected.json` (Go 1.26).
//! - `samples-m2.json` = M2 battery (pipelines/variables/compare/
//!   logic/range/with/if-else/index/field chains/env/escaping/trim/
//!   printf/literals/define/error shapes), expected outputs in
//!   `go-expected-m2.json` (Go 1.22 harness, except range-over-int
//!   which follows Go ≥1.23 semantics per TEMPLATE-PARITY §5).

use fnp_core::template::{
    REASON_TEMPLATE_RENDER_FAILED, TemplateSite, Value, check_template, lint_warnings,
    render_with_env, render_with_policy, validate,
};
use serde_json::Value as Json;
use std::collections::HashMap;

const FLOAT_FIELDS: [&str; 8] = [
    "StartTime",
    "TopScore",
    "TriggerScore",
    "Score",
    "RecognizedLicensePlateScore",
    "Ratio",
    "EndTime",
    "x",
];
const SLICE_FIELDS: [&str; 7] = [
    "Zones",
    "CurrentZones",
    "EnteredZones",
    "GenAIObservations",
    "Attributes",
    "Box",
    "Region",
];

/// Go struct field order (models/event.go) — whole-struct printing
/// is byte-sensitive to it, so the typed context is built in this
/// order with zero values for fields the fixture omits.
const EVENT_FIELDS: [&str; 22] = [
    "Area",
    "Box",
    "Camera",
    "Data",
    "EndTime",
    "FalsePositive",
    "HasClip",
    "HasSnapshot",
    "ID",
    "Label",
    "PlusID",
    "Ratio",
    "Region",
    "RetainIndefinitely",
    "StartTime",
    "SubLabel",
    "Thumbnail",
    "TopScore",
    "Zones",
    "CurrentZones",
    "EnteredZones",
    "Extra",
];
const DATA_FIELDS: [&str; 9] = [
    "Attributes",
    "Box",
    "Region",
    "Score",
    "TopScore",
    "Type",
    "RecognizedLicensePlate",
    "RecognizedLicensePlateScore",
    "Description",
];
const EXTRA_FIELDS: [&str; 31] = [
    "FormattedTime",
    "UnixStartTime",
    "TopScorePercent",
    "LicensePlatePercent",
    "LabelList",
    "SubLabelList",
    "LicensePlateList",
    "ZoneList",
    "LocalURL",
    "PublicURL",
    "FrigateMajorVersion",
    "EventLink",
    "ReviewLink",
    "CameraName",
    "Audio",
    "GenAITitle",
    "GenAISummary",
    "GenAIScene",
    "GenAIThreatLevel",
    "GenAIConcerns",
    "GenAIConfidence",
    "GenAIObservations",
    "Description",
    "ReviewID",
    "IsGenAIUpdate",
    "Backfill",
    "TriggerName",
    "TriggerScore",
    "ReremindCount",
    "ReremindMax",
    "IsTest",
];

fn zero_value(field: &str) -> Value {
    match field {
        "Data" => struct_value(&DATA_FIELDS, None),
        "Extra" => struct_value(&EXTRA_FIELDS, None),
        f if SLICE_FIELDS.contains(&f) => Value::NilList,
        f if FLOAT_FIELDS.contains(&f) => Value::Float(0.0),
        "HasClip" | "HasSnapshot" | "RetainIndefinitely" | "IsGenAIUpdate" | "Backfill"
        | "IsTest" => Value::Bool(false),
        "UnixStartTime" | "FrigateMajorVersion" | "ReremindCount" | "ReremindMax" => Value::Int(0),
        "Area" | "EndTime" | "FalsePositive" | "PlusID" | "Ratio" | "Region" => Value::Null,
        _ => Value::Str(String::new()),
    }
}

fn struct_value(fields: &[&str], json: Option<&Json>) -> Value {
    let pairs = fields
        .iter()
        .map(|field| {
            let value = match json.and_then(|j| j.get(field)) {
                Some(v) => convert(v, field),
                None => zero_value(field),
            };
            (field.to_string(), value)
        })
        .collect();
    Value::Struct(pairs)
}

/// Event-level Box/Region are interface{} (nil prints <nil>),
/// Data-level Box/Region are []float64 (typed nil slice).
fn convert_event(value: &Json) -> Value {
    let pairs = EVENT_FIELDS
        .iter()
        .map(|field| {
            let value = match value.get(field) {
                Some(Json::Null) if matches!(*field, "Box" | "Region") => Value::Null,
                Some(v) => convert(v, field),
                None => zero_value(field),
            };
            (field.to_string(), value)
        })
        .collect();
    Value::Struct(pairs)
}

fn convert(value: &Json, field: &str) -> Value {
    match value {
        Json::Null => {
            if SLICE_FIELDS.contains(&field) {
                Value::NilList // typed nil slice
            } else {
                Value::Null // nil interface{}
            }
        }
        Json::Bool(b) => Value::Bool(*b),
        Json::Number(n) => {
            if FLOAT_FIELDS.contains(&field) {
                Value::Float(n.as_f64().unwrap_or(0.0))
            } else if let Some(i) = n.as_i64() {
                if n.is_f64() {
                    Value::Float(n.as_f64().unwrap_or(0.0))
                } else {
                    Value::Int(i)
                }
            } else {
                Value::Float(n.as_f64().unwrap_or(0.0))
            }
        }
        Json::String(s) => Value::Str(s.clone()),
        Json::Array(items) => Value::List(
            items
                .iter()
                .map(|v| {
                    // Data.Box/Region are []float64.
                    if matches!(field, "Box" | "Region") {
                        match v {
                            Json::Number(n) => Value::Float(n.as_f64().unwrap_or(0.0)),
                            other => convert(other, field),
                        }
                    } else {
                        convert(v, field)
                    }
                })
                .collect(),
        ),
        Json::Object(_) => match field {
            "" => struct_value(&EVENT_FIELDS, Some(value)),
            "Extra" => struct_value(&EXTRA_FIELDS, Some(value)),
            "Data" => struct_value(&DATA_FIELDS, Some(value)),
            "Attributes" => struct_value(&["Label"], Some(value)),
            _ => {
                // Area and friends are map[string]interface{}.
                let pairs = value
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| (k.clone(), convert(v, k)))
                    .collect();
                Value::Map(pairs)
            }
        },
    }
}

fn load_fixture(name: &str) -> Json {
    let path = format!(
        "{}/../../fixtures/templates/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_str(&text).unwrap()
}

fn test_env(key: &str) -> Option<String> {
    match key {
        "FN_TOKEN" => Some("tok".to_string()),
        "FN_AUTH_BASIC" => Some("dXNlcjpwYXNz".to_string()),
        "FN_NTFY_AUTH_BASIC" => Some("basic".to_string()),
        _ => None,
    }
}

struct Counts {
    exact: usize,
    both_error: usize,
}

fn parity_env(key: &str) -> Option<String> {
    match key {
        // Value the TEMPLATE-PARITY Go reference run used.
        "FN_TOKEN" => Some("tok123".to_string()),
        other => test_env(other),
    }
}

fn run_differential(
    samples_file: &str,
    expected_file: &str,
    env: &dyn Fn(&str) -> Option<String>,
) -> Counts {
    let samples = load_fixture(samples_file);
    let contexts = load_fixture("contexts.json");
    let expected = load_fixture(expected_file);
    let samples = samples.as_array().unwrap();
    let contexts = contexts.as_array().unwrap();
    let expected: HashMap<(String, String), &Json> = expected
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                (
                    e["id"].as_str().unwrap().to_string(),
                    e["ctx"].as_str().unwrap().to_string(),
                ),
                e,
            )
        })
        .collect();
    assert_eq!(
        expected.len(),
        samples.len() * contexts.len(),
        "{expected_file} must cover every sample × context"
    );

    let mut counts = Counts {
        exact: 0,
        both_error: 0,
    };
    let mut failures: Vec<String> = Vec::new();
    for sample in samples {
        let id = sample["id"].as_str().unwrap();
        let template = sample["template"].as_str().unwrap();
        for context in contexts {
            let ctx_name = context["name"].as_str().unwrap();
            let exp = expected[&(id.to_string(), ctx_name.to_string())];
            let ctx = convert_event(&context["event"]);
            let result = render_with_env(template, &ctx, env);
            // Go harness omits empty `out` (omitempty).
            let exp_out = exp.get("out").and_then(Json::as_str).unwrap_or("");
            match (exp["ok"].as_bool().unwrap(), &result) {
                (true, Ok(out)) => {
                    if out == exp_out {
                        counts.exact += 1;
                    } else {
                        failures.push(format!(
                            "DIFF-OUTPUT {id} ctx={ctx_name}\n  go:   {:?}\n  rust: {:?}",
                            exp_out, out
                        ));
                    }
                }
                (false, Err(_)) => counts.both_error += 1,
                (true, Err(e)) => failures.push(format!(
                    "RUST-ERRORS-GO-OK {id} ctx={ctx_name}: {e} (go: {:?})",
                    exp_out
                )),
                (false, Ok(out)) => failures.push(format!(
                    "SILENT-DIVERGE {id} ctx={ctx_name}: rust rendered {out:?}, go errored"
                )),
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} differential failures in {samples_file}:\n{}",
        failures.len(),
        failures.join("\n")
    );
    counts
}

#[test]
fn parity_corpus_byte_exact() {
    let counts = run_differential("samples.json", "go-expected.json", &parity_env);
    // TEMPLATE-PARITY baseline: 179 exact + 31 both-error = 210
    // counted there over 70 samples; the vendored corpus is the
    // full 80×3 = 240 renders.
    assert_eq!(counts.exact + counts.both_error, 240);
    assert!(counts.exact >= 179, "exact={}", counts.exact);
}

#[test]
fn m2_battery_byte_exact() {
    let counts = run_differential("samples-m2.json", "go-expected-m2.json", &test_env);
    assert_eq!(counts.exact + counts.both_error, 180 * 3);
}

#[test]
fn failure_policy_message_fallback_header_raw() {
    let ctx = convert_event(&load_fixture("contexts.json")[0]["event"]);
    // Message template failure -> fallback text + ledger failure.
    let outcome = render_with_policy(
        TemplateSite::Message,
        Some("template"),
        "{{ .Extra.Nope }}",
        &ctx,
        &test_env,
        "Frigate alert: person detected on front_door (message template failed)",
    );
    assert!(outcome.is_fallback());
    assert!(outcome.text.contains("message template failed"));
    let failure = outcome.failure.unwrap();
    assert_eq!(failure.reason_code, REASON_TEMPLATE_RENDER_FAILED);
    assert_eq!(failure.reason_code, "template_render_failed");
    assert_eq!(failure.site, TemplateSite::Message);
    assert_eq!(failure.field.as_deref(), Some("template"));
    assert_eq!(failure.line, 1);
    assert!(failure.message.contains("Nope"));

    // Header/param failure -> raw value sent, still ledgered.
    for site in [TemplateSite::Header, TemplateSite::Param] {
        let outcome = render_with_policy(
            site,
            Some("headers.Authorization"),
            "Bearer {{ env.Getenv \"FN_TOKEN\" }}",
            &ctx,
            &test_env,
            "unused",
        );
        assert_eq!(outcome.text, "Bearer {{ env.Getenv \"FN_TOKEN\" }}");
        assert_eq!(
            outcome.failure.unwrap().reason_code,
            "template_render_failed"
        );
    }

    // Plain header value without an action passes through, no failure.
    let outcome = render_with_policy(
        TemplateSite::Header,
        None,
        "application/json",
        &ctx,
        &test_env,
        "unused",
    );
    assert_eq!(outcome.text, "application/json");
    assert!(!outcome.is_fallback());

    // Successful render: no failure.
    let outcome = render_with_policy(
        TemplateSite::Message,
        Some("template"),
        "{{ .Label }} on {{ .Camera }}",
        &ctx,
        &test_env,
        "fallback",
    );
    assert_eq!(outcome.text, "person on front_door");
    assert!(outcome.failure.is_none());
}

#[test]
fn error_location_field_line_column() {
    let ctx = convert_event(&load_fixture("contexts.json")[0]["event"]);
    let err = render_with_env("ok\n  {{ .Extra.Nope }}", &ctx, &test_env).unwrap_err();
    assert_eq!(err.line, 2);
    assert_eq!(err.column, 3);
    assert_eq!(err.field.as_deref(), Some("Nope"));

    // Parse errors locate too (sprig function, line 3).
    let err = validate("a\nb\n{{ .Label | upper }}").unwrap_err();
    assert_eq!(err.line, 3);
    assert!(err.message.contains("upper"));

    // Undefined variable is a parse error even in a dead branch.
    assert!(validate("{{ if false }}{{ $nope }}{{ end }}").is_err());
    // Assignment to undeclared variable is execution-time only.
    assert!(validate("{{ if false }}{{ $nope = 1 }}{{ end }}").is_ok());
}

#[test]
fn migration_scan_check_and_lint() {
    let contexts = load_fixture("contexts.json");
    let samples: Vec<Value> = contexts
        .as_array()
        .unwrap()
        .iter()
        .map(|c| convert_event(&c["event"]))
        .collect();
    assert!(check_template("{{ .Label }} {{ len .Zones }}", &samples, &test_env).is_ok());
    let err = check_template("{{ .Extra.Nope }}", &samples, &test_env).unwrap_err();
    assert_eq!(err.field.as_deref(), Some("Nope"));
    assert_eq!(lint_warnings("{{ printf \"%#v\" .Extra }}").len(), 1);
    assert!(lint_warnings("{{ .Label }}").is_empty());
}
