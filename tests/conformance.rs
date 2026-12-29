//! Runs the shared cross-runtime conformance testsuite against the engine.

use precono::{
    validate, validate_profile, validate_with_registry, Channel, Diagnostic, Diagnostics, Level,
    Location, LogEvent, Registry, Severity, Status,
};
use serde_json::Value;
use std::fs;
use std::path::PathBuf;

fn suite_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testsuite")
}

fn load(relative: &str) -> Value {
    let path = suite_root().join(relative);
    let source = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    serde_json::from_str(&source).expect("testsuite vector is valid JSON")
}

fn pairs(errors: &[precono::ValidationError]) -> Vec<(&str, &str)> {
    errors
        .iter()
        .map(|error| (error.pointer.as_str(), error.keyword.as_str()))
        .collect()
}

fn assert_expected_errors(id: &str, errors: &[precono::ValidationError], expected: &Value) {
    let actual = pairs(errors);
    let expected = expected.as_array().expect("errors is an array");
    for item in expected {
        let pointer = item["pointer"].as_str().expect("pointer");
        let keyword = item["keyword"].as_str().expect("keyword");
        assert!(
            actual.contains(&(pointer, keyword)),
            "{id}: expected error ({pointer:?}, {keyword:?}) in {actual:?}"
        );
    }
    if expected.is_empty() {
        assert!(
            actual.is_empty(),
            "{id}: expected no errors, got {actual:?}"
        );
    }
}

/// Parse `input` for `target` and return its serialized JSON value.
fn parse_target(target: &str, input: &Value) -> Result<Value, precono::ValidationErrors> {
    match target {
        "diagnostic" => Diagnostic::from_value(input).map(|value| value.to_value()),
        "location" => Location::from_value(input).map(|value| value.to_value()),
        "channel" => Channel::from_value(input).map(|value| value.to_value()),
        "log_event" => LogEvent::from_value(input).map(|value| value.to_value()),
        "diagnostics" => Diagnostics::from_value(input).map(|value| value.to_value()),
        other => panic!("unknown target {other}"),
    }
}

/// Parse `input` for `target` and return (serialized JSON, unmapped map).
fn parse_and_unmapped(target: &str, input: &Value) -> (Value, Value) {
    fn as_value(map: &std::collections::BTreeMap<String, Value>) -> Value {
        Value::Object(map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
    }
    match target {
        "diagnostic" => {
            let model = Diagnostic::from_value(input).expect("diagnostic parses");
            (model.to_value(), as_value(&model.unmapped))
        }
        "channel" => {
            let model = Channel::from_value(input).expect("channel parses");
            (model.to_value(), as_value(&model.unmapped))
        }
        "log_event" => {
            let model = LogEvent::from_value(input).expect("log event parses");
            (model.to_value(), as_value(&model.unmapped))
        }
        "location" => {
            let model = Location::from_value(input).expect("location parses");
            (model.to_value(), as_value(&model.unmapped))
        }
        "diagnostics" => {
            let model = Diagnostics::from_value(input).expect("diagnostics parses");
            (model.to_value(), as_value(&model.unmapped))
        }
        other => panic!("target {other} has no unmapped surface"),
    }
}

#[test]
fn manifest_matches_schema_version() {
    let manifest = load("manifest.json");
    assert_eq!(manifest["schema_version"], precono::SCHEMA_VERSION);
    assert_eq!(
        manifest["schema_version"],
        precono::schema().schema_version()
    );
}

#[test]
fn valid_cases() {
    let doc = load("vectors/valid.json");
    for case in doc["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let target = case["target"].as_str().unwrap();
        let input = &case["input"];
        let errors = validate(target, input);
        assert!(errors.is_empty(), "{id}: expected valid, got {errors:?}");
        let parsed = parse_target(target, input);
        assert!(parsed.is_ok(), "{id}: parse failed: {parsed:?}");
    }
}

#[test]
fn invalid_cases() {
    let doc = load("vectors/invalid.json");
    for case in doc["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let target = case["target"].as_str().unwrap();
        let input = &case["input"];
        let errors = validate(target, input);
        assert!(
            !errors.is_empty(),
            "{id}: expected invalid input to produce errors"
        );
        assert_expected_errors(id, &errors, &case["errors"]);
        assert!(
            parse_target(target, input).is_err(),
            "{id}: parse must fail for invalid input"
        );
    }
}

#[test]
fn roundtrip_cases() {
    let doc = load("vectors/roundtrip.json");
    for case in doc["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let target = case["target"].as_str().unwrap();
        let input = &case["input"];
        let output = &case["output"];

        let parsed = parse_target(target, input)
            .unwrap_or_else(|errors| panic!("{id}: parse failed: {errors}"));
        assert_eq!(&parsed, output, "{id}: parse -> serialize mismatch");

        let again = parse_target(target, output)
            .unwrap_or_else(|errors| panic!("{id}: re-parse failed: {errors}"));
        assert_eq!(&again, output, "{id}: roundtrip not idempotent");
    }
}

#[test]
fn unmapped_cases() {
    let doc = load("vectors/unmapped.json");
    for case in doc["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let target = case["target"].as_str().unwrap();
        let input = &case["input"];

        let (serialized, unmapped) = parse_and_unmapped(target, input);
        assert_eq!(&unmapped, &case["unmapped"], "{id}: unmapped mismatch");
        assert_eq!(&serialized, &case["output"], "{id}: serialize mismatch");
    }
}

#[test]
fn jsonld_cases() {
    let doc = load("vectors/jsonld.json");
    for case in doc["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let target = case["target"].as_str().unwrap();
        let input = &case["input"];
        let output = &case["output"];
        let (serialized, unmapped) = parse_and_unmapped(target, input);
        assert_eq!(
            &unmapped,
            &serde_json::json!({}),
            "{id}: JSON-LD keywords must not be captured in unmapped"
        );
        assert_eq!(&serialized, output, "{id}: parse -> serialize mismatch");
        let again = parse_target(target, output)
            .unwrap_or_else(|errors| panic!("{id}: re-parse failed: {errors}"));
        assert_eq!(&again, output, "{id}: jsonld roundtrip not idempotent");
    }
}

#[test]
fn canonical_cases() {
    let doc = load("vectors/canonical.json");
    for case in doc["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let actual = precono::canonical_json(&case["input"]);
        assert_eq!(actual, case["output"].as_str().unwrap(), "{id}");
    }
}

#[test]
fn enum_cases() {
    let doc = load("vectors/enums.json");
    let enums = doc["enums"].as_object().unwrap();

    let severities: Vec<&str> = Severity::ALL.iter().map(|value| value.as_str()).collect();
    let levels: Vec<&str> = Level::ALL.iter().map(|value| value.as_str()).collect();
    let statuses: Vec<&str> = Status::ALL.iter().map(|value| value.as_str()).collect();

    for (name, entry) in enums {
        let accepted: Vec<&str> = entry["accepted"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();
        let actual = match name.as_str() {
            "severity" => severities.clone(),
            "level" => levels.clone(),
            "status" => statuses.clone(),
            other => panic!("unknown enum {other}"),
        };
        assert_eq!(actual, accepted, "enum vocabulary mismatch for {name}");

        for rejected in entry["rejected"].as_array().unwrap() {
            let rejected = rejected.as_str().unwrap();
            let (target, input, pointer) = match name.as_str() {
                "severity" => (
                    "diagnostic",
                    serde_json::json!({
                        "code": "ACME_PARSE_ERROR",
                        "severity": rejected,
                        "message": "m",
                        "source": "acme"
                    }),
                    "/severity",
                ),
                "status" => (
                    "diagnostic",
                    serde_json::json!({
                        "code": "ACME_PARSE_ERROR",
                        "severity": "error",
                        "message": "m",
                        "source": "acme",
                        "status": rejected
                    }),
                    "/status",
                ),
                _ => (
                    "channel",
                    serde_json::json!({
                        "name": "globex.compile",
                        "level": rejected,
                        "source": "globex"
                    }),
                    "/level",
                ),
            };
            let errors = validate(target, &input);
            assert!(
                pairs(&errors).contains(&(pointer, "enum")),
                "rejected {name} value {rejected:?} must fail with enum: {errors:?}"
            );
        }
    }

    let schema = precono::schema();
    for (name, expected) in [
        ("severity", severities),
        ("level", levels),
        ("status", statuses),
    ] {
        let from_schema = schema.enum_values(name);
        let expected: Vec<String> = expected.iter().map(|s| s.to_string()).collect();
        let from_schema: Vec<String> = from_schema.iter().map(|s| s.to_string()).collect();
        assert_eq!(
            from_schema, expected,
            "schema enum_values mismatch for {name}"
        );
    }
}

#[test]
fn profile_cases() {
    let doc = load("vectors/profiles.json");
    let profiles = doc["profiles"].as_object().unwrap();

    for case in doc["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let errors = match case["validate"].as_str().unwrap() {
            "profile" => {
                let profile = match &case["profile"] {
                    Value::String(name) => profiles[name].clone(),
                    inline => inline.clone(),
                };
                validate_profile(&profile)
            }
            "registry" => {
                let target = case["target"].as_str().unwrap();
                let input = &case["input"];
                let registered: Vec<Value> = case["profile_refs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|reference| profiles[reference.as_str().unwrap()].clone())
                    .collect();
                validate_with_registry(target, input, &registered)
            }
            other => panic!("{id}: unknown validate mode {other}"),
        };
        assert_expected_errors(id, &errors, &case["errors"]);
    }
}

#[test]
fn registry_aggregates_profiles() {
    let doc = load("vectors/profiles.json");
    let profiles = doc["profiles"].as_object().unwrap();
    let registry = Registry::new(vec![profiles["acme"].clone(), profiles["globex"].clone()]);

    assert_eq!(registry.sources(), vec!["acme", "globex"]);
    assert!(registry.codes().contains_key("ACME_PARSE_ERROR"));
    assert!(registry.codes().contains_key("GLOBEX_COMPILE_ERROR"));
    assert!(registry.extensions().contains_key("acme.record_id"));
    assert_eq!(registry.channels().len(), 2);

    let violations = registry.validate(
        "diagnostic",
        &serde_json::json!({
            "code": "ACME_PARSE_ERROR",
            "severity": "error",
            "message": "Parse failed.",
            "source": "acme"
        }),
    );
    assert!(violations.is_empty(), "{violations:?}");
}
