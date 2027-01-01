//! Template corpus subset gate (R2): the vendored 80 samples × 3
//! contexts from TEMPLATE-PARITY. The full byte-level differential
//! gate against Go is M2; here we assert the M1 subset surface:
//! default/docs/typical/edge/longtail render (except the known
//! Go-error shapes), invalid-in-go errors (except define/template,
//! which is Go-legal), and no panics anywhere.

use fnp_core::template::{Value, render_with_env};
use serde_json::Value as Json;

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

fn convert(value: &Json, field: &str) -> Value {
    match value {
        Json::Null => {
            if SLICE_FIELDS.contains(&field) {
                Value::List(vec![]) // typed nil slice
            } else {
                Value::Null // nil interface{}
            }
        }
        Json::Bool(b) => Value::Bool(*b),
        Json::Number(n) => {
            if FLOAT_FIELDS.contains(&field) || n.is_f64() && n.as_i64().is_none() {
                Value::Float(n.as_f64().unwrap_or(0.0))
            } else if let Some(i) = n.as_i64() {
                // JSON 1735689600.0 parses as f64 in serde_json when
                // written with a decimal point; StartTime is in
                // FLOAT_FIELDS so it stays float.
                if n.is_f64() && FLOAT_FIELDS.contains(&field) {
                    Value::Float(n.as_f64().unwrap_or(0.0))
                } else {
                    Value::Int(i)
                }
            } else {
                Value::Float(n.as_f64().unwrap_or(0.0))
            }
        }
        Json::String(s) => Value::Str(s.clone()),
        Json::Array(items) => Value::List(items.iter().map(|v| convert(v, field)).collect()),
        Json::Object(map) => {
            let pairs: Vec<(String, Value)> = map
                .iter()
                .map(|(k, v)| (k.clone(), convert(v, k)))
                .collect();
            // Event/Extra/Data/attribute rows are structs (missing
            // field errors); Area and friends are maps.
            if matches!(field, "" | "Extra" | "Data" | "Attributes") {
                Value::Struct(pairs)
            } else {
                Value::Map(pairs)
            }
        }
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

#[test]
fn corpus_subset_renders_and_errors_as_go() {
    let samples = load_fixture("samples.json");
    let contexts = load_fixture("contexts.json");
    let samples = samples.as_array().unwrap();
    let contexts = contexts.as_array().unwrap();
    assert_eq!(samples.len(), 80);
    assert_eq!(contexts.len(), 3);

    let env = |k: &str| match k {
        "FN_TOKEN" => Some("tok".to_string()),
        "FN_NTFY_AUTH_BASIC" => Some("basic".to_string()),
        _ => None,
    };

    let mut ok_count = 0;
    let mut err_count = 0;
    let mut failures: Vec<String> = Vec::new();
    for sample in samples {
        let id = sample["id"].as_str().unwrap();
        let category = sample["category"].as_str().unwrap();
        let template = sample["template"].as_str().unwrap();
        // Expected shape per TEMPLATE-PARITY: these error in Go too.
        let expect_err = matches!(
            id,
            "docs-header-env-getenv"
                | "bad-missing-field"
                | "bad-sprig-upper"
                | "bad-unknown-func"
                | "bad-eq-int-float"
                | "bad-index-oob"
                | "bad-unclosed"
                | "bad-range-string"
                | "long-call-env"
                | "conv-missing-field"
        );
        for context in contexts {
            // Area is a float in the critical context: field/index
            // access on it errors in Go too (both-error in parity).
            let expect_err = expect_err
                || (matches!(id, "long-map-missing-key" | "long-index-map")
                    && context["name"].as_str() == Some("critical"));
            let ctx = convert(&context["event"], "");
            let result = render_with_env(template, &ctx, &env);
            match (expect_err, &result) {
                (false, Ok(_)) => ok_count += 1,
                (true, Err(_)) => err_count += 1,
                (false, Err(e)) => failures.push(format!(
                    "{id} ({category}) ctx={} should render, got: {e}",
                    context["name"].as_str().unwrap_or("?")
                )),
                (true, Ok(out)) => failures.push(format!(
                    "{id} ({category}) ctx={} should error like Go, rendered: {out:?}",
                    context["name"].as_str().unwrap_or("?")
                )),
            }
        }
    }
    assert!(
        failures.is_empty(),
        "corpus subset failures:\n{}",
        failures.join("\n")
    );
    // 80×3 = 240 renders; 10 error-shaped samples × 3 contexts.
    assert_eq!(ok_count + err_count, 240);
    assert_eq!(err_count, 32);
}
