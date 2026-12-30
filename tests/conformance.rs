//! Runs the shared cross-runtime conformance testsuite against the engine.

use precono::projections::Documents;
use precono::{
    apply_fixes, apply_policy, attestation, content_key, correlation_id_from_env, decode_stream,
    describe_profile, encode_stream, escalate_multiplicity, evaluate_policy, filter_by_artifacts,
    from_sarif, migrate, negotiate_schema, parse_policy, profile_digest, profile_trust,
    sink_from_env, to_agent_context, to_checkstyle, to_codeclimate, to_github_annotations,
    to_junit, to_lsp, to_lsp_code_actions, to_otlp, to_sarif, validate, validate_profile,
    validate_with_registry, validate_with_registry_strict, Applicability, Baseline, Channel,
    Classification, Diagnostic, Diagnostics, Level, Location, LogEvent, Provenance, Registry,
    Severity, Status, StreamEnvelope,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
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
        "provenance" => Provenance::from_value(input).map(|value| value.to_value()),
        "stream_envelope" => StreamEnvelope::from_value(input).map(|value| value.to_value()),
        "policy" => parse_policy(input).map(|_| input.clone()),
        other => panic!("unknown target {other}"),
    }
}

/// Parse `input` for `target` and return (serialized JSON, unmapped map).
fn parse_and_unmapped(target: &str, input: &Value) -> (Value, Value) {
    fn as_value(map: &BTreeMap<String, Value>) -> Value {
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
        "stream_envelope" => {
            let model = StreamEnvelope::from_value(input).expect("stream envelope parses");
            (model.to_value(), as_value(&model.unmapped))
        }
        other => panic!("target {other} has no unmapped surface"),
    }
}

fn env_map(value: &Value) -> BTreeMap<String, String> {
    value
        .as_object()
        .expect("env is an object")
        .iter()
        .map(|(key, item)| (key.clone(), item.as_str().expect("env value").to_string()))
        .collect()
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
fn manifest_files_are_all_covered_by_vector_tests() {
    let manifest = load("manifest.json");
    let files = manifest["files"].as_object().expect("manifest files map");
    let handled = [
        "valid",
        "invalid",
        "roundtrip",
        "unmapped",
        "enums",
        "profiles",
        "jsonld",
        "canonical",
        "projections",
        "derived",
        "policy",
        "stream",
        "federation",
        "fixes",
        "agent",
        "migrate",
        "ci_outputs",
        "sarif_import",
    ];
    let mut actual: Vec<&str> = files.keys().map(String::as_str).collect();
    actual.sort_unstable();
    let mut expected = handled.to_vec();
    expected.sort_unstable();
    assert_eq!(actual, expected, "manifest vector kinds changed");
    for (kind, relative) in files {
        let relative = relative.as_str().expect("relative path");
        let path = suite_root().join(relative);
        assert!(path.is_file(), "{kind}: missing vector file {relative}");
    }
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
    let classifications: Vec<&str> = Classification::ALL
        .iter()
        .map(|value| value.as_str())
        .collect();
    let applicabilities: Vec<&str> = Applicability::ALL
        .iter()
        .map(|value| value.as_str())
        .collect();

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
            "classification" => classifications.clone(),
            "applicability" => applicabilities.clone(),
            other => panic!("unknown enum {other}"),
        };
        assert_eq!(actual, accepted, "enum vocabulary mismatch for {name}");

        for rejected in entry["rejected"].as_array().unwrap() {
            let rejected = rejected.as_str().unwrap();
            let checks: Vec<(&str, Value, &str)> = match name.as_str() {
                "severity" => vec![(
                    "diagnostic",
                    json!({
                        "code": "ACME_PARSE_ERROR",
                        "severity": rejected,
                        "message": "m",
                        "source": "acme"
                    }),
                    "/severity",
                )],
                "status" => vec![(
                    "diagnostic",
                    json!({
                        "code": "ACME_PARSE_ERROR",
                        "severity": "error",
                        "message": "m",
                        "source": "acme",
                        "status": rejected
                    }),
                    "/status",
                )],
                "level" => vec![
                    (
                        "channel",
                        json!({
                            "name": "globex.compile",
                            "level": rejected,
                            "source": "globex"
                        }),
                        "/level",
                    ),
                    (
                        "log_event",
                        json!({
                            "timestamp": "2026-12-29T02:00:00Z",
                            "channel": "globex.compile",
                            "level": rejected
                        }),
                        "/level",
                    ),
                ],
                "classification" => vec![
                    (
                        "diagnostic",
                        json!({
                            "code": "ACME_PARSE_ERROR",
                            "severity": "error",
                            "message": "m",
                            "source": "acme",
                            "classification": rejected
                        }),
                        "/classification",
                    ),
                    (
                        "channel",
                        json!({
                            "name": "globex.compile",
                            "level": "info",
                            "source": "globex",
                            "classification": rejected
                        }),
                        "/classification",
                    ),
                    (
                        "log_event",
                        json!({
                            "timestamp": "2026-12-29T02:00:00Z",
                            "channel": "globex.compile",
                            "level": "info",
                            "classification": rejected
                        }),
                        "/classification",
                    ),
                ],
                "applicability" => vec![(
                    "diagnostic",
                    json!({
                        "code": "ACME_PARSE_ERROR",
                        "severity": "error",
                        "message": "m",
                        "source": "acme",
                        "fix": {"applicability": rejected, "edits": []}
                    }),
                    "/fix/applicability",
                )],
                _ => panic!("unknown enum {name}"),
            };
            for (target, input, pointer) in checks {
                let errors = validate(target, &input);
                assert!(
                    pairs(&errors).contains(&(pointer, "enum")),
                    "rejected {name} value {rejected:?} must fail with enum at {pointer}: {errors:?}"
                );
            }
        }
    }

    let schema = precono::schema();
    for (name, expected) in [
        ("severity", severities),
        ("level", levels),
        ("status", statuses),
        ("classification", classifications),
        ("applicability", applicabilities),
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
                if case.get("strict").and_then(Value::as_bool) == Some(true) {
                    validate_with_registry_strict(target, input, &registered)
                } else {
                    validate_with_registry(target, input, &registered)
                }
            }
            other => panic!("{id}: unknown validate mode {other}"),
        };
        assert_expected_errors(id, &errors, &case["errors"]);
    }
}

#[test]
fn projection_cases() {
    let doc = load("vectors/projections.json");
    for case in doc["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let target = case["target"].as_str().unwrap();
        let input = &case["input"];
        let documents: Documents = case
            .get("documents")
            .and_then(Value::as_object)
            .map(|map| {
                map.iter()
                    .map(|(key, value)| {
                        (
                            key.clone(),
                            value.as_str().expect("document text").to_string(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let actual = match target {
            "sarif" => to_sarif(input),
            "lsp" => to_lsp(input, &documents),
            "lsp_code_actions" => to_lsp_code_actions(input, &documents),
            "otlp" => to_otlp(input),
            other => panic!("{id}: unknown projection target {other}"),
        };
        assert_eq!(&actual, &case["output"], "{id}");
    }
}

fn diagnostics_vec(value: &Value) -> Vec<Diagnostic> {
    value
        .as_array()
        .expect("diagnostics array")
        .iter()
        .map(|item| Diagnostic::from_value(item).expect("diagnostic parses"))
        .collect()
}

#[test]
fn derived_cases() {
    let doc = load("vectors/derived.json");
    for case in doc["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let operation = case["operation"].as_str().unwrap();
        let input_digest = case.get("input_digest").and_then(Value::as_str);
        let actual: Value = match operation {
            "content_key" => {
                let diagnostic = Diagnostic::from_value(&case["input"]).expect("diagnostic");
                Value::String(content_key(&diagnostic, input_digest))
            }
            "filter_by_artifacts" => {
                let diagnostics = diagnostics_vec(&case["input"]);
                let artifacts: Vec<String> = case["artifacts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|item| item.as_str().unwrap().to_string())
                    .collect();
                Value::Array(
                    filter_by_artifacts(&diagnostics, &artifacts)
                        .iter()
                        .map(Diagnostic::to_value)
                        .collect(),
                )
            }
            "baseline_diff" => {
                let baseline = Baseline::from_value(&case["baseline"]).expect("baseline");
                let diagnostics = diagnostics_vec(&case["input"]);
                baseline.diff(&diagnostics, input_digest).to_value()
            }
            "baseline_update" => {
                let diagnostics = diagnostics_vec(&case["input"]);
                Baseline::new(BTreeMap::new())
                    .update(&diagnostics, input_digest)
                    .to_value()
            }
            "escalate_multiplicity" => {
                let diagnostics = diagnostics_vec(&case["input"]);
                Value::Array(
                    escalate_multiplicity(&diagnostics, input_digest)
                        .iter()
                        .map(Diagnostic::to_value)
                        .collect(),
                )
            }
            "profile_digest" => Value::String(profile_digest(&case["input"])),
            "attestation" => {
                let diagnostics =
                    Diagnostics::from_value(&case["input"]).expect("diagnostics payload");
                attestation(
                    &diagnostics,
                    &case["tool"],
                    case["input_digest"].as_str().expect("input_digest"),
                )
            }
            "resolve_code" => {
                let registry = Registry::new(
                    case["profiles"]
                        .as_array()
                        .expect("profiles array")
                        .iter()
                        .cloned(),
                );
                match registry.resolve_code(case["code"].as_str().expect("code")) {
                    Some(code) => Value::String(code),
                    None => Value::Null,
                }
            }
            "describe_profile" => describe_profile(&case["input"]),
            other => panic!("{id}: unknown derived operation {other}"),
        };
        assert_eq!(&actual, &case["output"], "{id}");
    }
}

#[test]
fn policy_cases() {
    let doc = load("vectors/policy.json");
    for case in doc["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let operation = case["operation"].as_str().unwrap();
        let policy = parse_policy(&case["policy"])
            .unwrap_or_else(|errors| panic!("{id}: policy did not parse: {errors}"));
        let now = case["now"].as_str().expect("now");
        let actual: Value = match operation {
            "evaluate_policy" => evaluate_policy(&policy, &case["message"], now).to_value(),
            "apply_policy" => {
                let messages = case["messages"].as_array().expect("messages array");
                Value::Array(
                    apply_policy(&policy, messages, now)
                        .iter()
                        .map(|decision| decision.to_value())
                        .collect(),
                )
            }
            other => panic!("{id}: unknown policy operation {other}"),
        };
        assert_eq!(&actual, &case["output"], "{id}");
    }
}

#[test]
fn stream_cases() {
    let doc = load("vectors/stream.json");
    for case in doc["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let operation = case["operation"].as_str().unwrap();
        let actual: Value = match operation {
            "encode_stream" => {
                let messages = case["input"].as_array().expect("messages array");
                let options = case.get("options").cloned().unwrap_or_else(|| json!({}));
                let process = options.get("process");
                let correlation_id = options.get("correlation_id").and_then(Value::as_str);
                let timestamp = options.get("timestamp").and_then(Value::as_str);
                let start_seq = options
                    .get("start_seq")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                Value::String(
                    encode_stream(messages, process, correlation_id, timestamp, start_seq)
                        .unwrap_or_else(|errors| panic!("{id}: encode failed: {errors}")),
                )
            }
            "decode_stream" => {
                let decoded = decode_stream(case["input"].as_str().expect("jsonl input"))
                    .unwrap_or_else(|errors| panic!("{id}: decode failed: {errors}"));
                Value::Array(decoded.iter().map(StreamEnvelope::to_value).collect())
            }
            "sink_from_env" => Value::String(sink_from_env(&env_map(&case["env"]))),
            "correlation_id_from_env" => match correlation_id_from_env(&env_map(&case["env"])) {
                Some(correlation_id) => Value::String(correlation_id),
                None => Value::Null,
            },
            other => panic!("{id}: unknown stream operation {other}"),
        };
        assert_eq!(&actual, &case["output"], "{id}");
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

fn string_array(value: &Value) -> Vec<String> {
    value
        .as_array()
        .expect("string array")
        .iter()
        .map(|item| item.as_str().expect("string item").to_string())
        .collect()
}

fn string_map(value: &Value) -> BTreeMap<String, String> {
    value
        .as_object()
        .expect("string map")
        .iter()
        .map(|(key, item)| {
            (
                key.clone(),
                item.as_str().expect("string value").to_string(),
            )
        })
        .collect()
}

#[test]
fn federation_cases() {
    let doc = load("vectors/federation.json");
    for case in doc["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        match case["operation"].as_str().unwrap() {
            "negotiate_schema" => {
                let offered = string_array(&case["offered"]);
                let supported = string_array(&case["supported"]);
                let actual = match negotiate_schema(&offered, &supported) {
                    Some(version) => Value::String(version),
                    None => Value::Null,
                };
                assert_eq!(&actual, &case["output"], "{id}");
            }
            "profile_trust" => {
                let trusted = string_map(&case["trusted_keys"]);
                let revoked = string_array(&case["revoked_keyids"]);
                let status = profile_trust(&case["profile"], &trusted, &revoked);
                assert_eq!(status.as_str(), case["output"].as_str().unwrap(), "{id}");
            }
            other => panic!("{id}: unknown federation operation {other}"),
        }
    }
}

#[test]
fn fixes_cases() {
    let doc = load("vectors/fixes.json");
    for case in doc["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let sources = string_map(&case["sources"]);
        let diagnostics = case["diagnostics"].as_array().expect("diagnostics array");
        let unsafe_edits = case.get("unsafe").and_then(Value::as_bool).unwrap_or(false);
        let result = apply_fixes(&sources, diagnostics, unsafe_edits);
        let actual = json!({
            "sources": result.sources,
            "applied": result.applied,
            "skipped": result.skipped
        });
        assert_eq!(&actual, &case["output"], "{id}");
    }
}

#[test]
fn agent_cases() {
    let doc = load("vectors/agent.json");
    for case in doc["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let diagnostics = case["diagnostics"].as_array().expect("diagnostics array");
        let budget = case["budget"].as_u64();
        let actual = to_agent_context(diagnostics, budget);
        assert_eq!(&Value::String(actual), &case["output"], "{id}");
    }
}

#[test]
fn migrate_cases() {
    let doc = load("vectors/migrate.json");
    for case in doc["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        assert_eq!(&migrate(&case["input"]), &case["output"], "{id}");
    }
}

#[test]
fn ci_outputs_cases() {
    let doc = load("vectors/ci_outputs.json");
    for case in doc["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let diagnostics = case["diagnostics"].as_array().expect("diagnostics array");
        let actual = match case["operation"].as_str().unwrap() {
            "github_annotations" => to_github_annotations(diagnostics),
            "junit" => to_junit(diagnostics),
            "checkstyle" => to_checkstyle(diagnostics),
            "codeclimate" => to_codeclimate(diagnostics),
            other => panic!("{id}: unknown ci output operation {other}"),
        };
        assert_eq!(&Value::String(actual), &case["output"], "{id}");
    }
}

#[test]
fn sarif_import_cases() {
    let doc = load("vectors/sarif_import.json");
    for case in doc["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        assert_eq!(&from_sarif(&case["input"]), &case["output"], "{id}");
    }
}
