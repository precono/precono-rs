//! Integration tests for the `precono` CLI binary.

mod common;

use common::{path_str, suite_profiles, TempDir};
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::process::{Command, Output, Stdio};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_precono")
}

fn run(args: &[String]) -> Output {
    Command::new(bin())
        .args(args)
        .output()
        .expect("run precono")
}

fn run_strs(args: &[&str]) -> Output {
    let owned: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    run(&owned)
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("exit code")
}

fn diagnostic(code_value: &str, severity: &str, source: &str) -> Value {
    json!({
        "code": code_value,
        "severity": severity,
        "message": "A message",
        "source": source
    })
}

#[test]
fn validate_accepts_diagnostic_diagnostics_log_event_and_channel() {
    let dir = TempDir::new("validate-ok");
    let diagnostic_path = dir.write(
        "diagnostic.json",
        &diagnostic("ACME_PARSE_ERROR", "error", "acme").to_string(),
    );
    let diagnostics_path = dir.write(
        "diagnostics.json",
        &json!({"diagnostics": [
            diagnostic("ACME_PARSE_ERROR", "error", "acme"),
            diagnostic("ACME_ITEM_NOT_FOUND", "warning", "acme")
        ]})
        .to_string(),
    );
    let event_path = dir.write(
        "event.json",
        &json!({
            "timestamp": "2026-12-29T02:00:00Z",
            "channel": "acme.parse",
            "level": "info",
            "message": "Parsing started"
        })
        .to_string(),
    );
    let channel_path = dir.write(
        "channel.json",
        &json!({"name": "acme.parse", "level": "info", "source": "acme"}).to_string(),
    );
    let envelope_path = dir.write(
        "envelope.json",
        &json!({
            "message": diagnostic("ACME_PARSE_ERROR", "error", "acme")
        })
        .to_string(),
    );

    let output = run_strs(&[
        "validate",
        &path_str(&diagnostic_path),
        &path_str(&diagnostics_path),
        &path_str(&event_path),
        &path_str(&channel_path),
        &path_str(&envelope_path),
    ]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output), "");
    assert_eq!(stderr(&output), "");
}

#[test]
fn validate_reports_violations_including_stream_envelope_messages() {
    let dir = TempDir::new("validate-bad");
    let bad = dir.write(
        "bad.json",
        &json!({
            "code": "ACME_PARSE_ERROR",
            "severity": "critical",
            "message": "m",
            "source": "acme"
        })
        .to_string(),
    );
    let bad_envelope = dir.write(
        "envelope.json",
        &json!({"message": {
            "code": "ACME_PARSE_ERROR",
            "severity": "critical",
            "message": "m",
            "source": "acme"
        }})
        .to_string(),
    );

    let output = run(&[path_str(&bad), path_str(&bad_envelope)].into_iter().fold(
        vec!["validate".to_string()],
        |mut args, path| {
            args.push(path);
            args
        },
    ));
    assert_eq!(code(&output), 1);
    let out = stdout(&output);
    assert!(
        out.contains(&format!("{}: /severity [enum]", bad.display())),
        "{out}"
    );
    assert!(
        out.contains(&format!(
            "{}: /message/severity [enum]",
            bad_envelope.display()
        )),
        "{out}"
    );
}

#[test]
fn validate_reports_invalid_json_unknown_documents_and_missing_files() {
    let dir = TempDir::new("validate-errors");
    let broken = dir.write("broken.json", "{not json");
    let unknown = dir.write("unknown.json", r#"{"hello":"world"}"#);

    let output = run_strs(&["validate", &path_str(&broken), &path_str(&unknown)]);
    assert_eq!(code(&output), 1);
    assert_eq!(stdout(&output), "");
    let err = stderr(&output);
    assert!(err.contains("invalid JSON"), "{err}");
    assert!(
        err.contains("cannot determine Precono message type"),
        "{err}"
    );

    let missing = dir.join("missing.json");
    let output = run_strs(&["validate", &path_str(&missing)]);
    assert_eq!(code(&output), 2);
    assert!(
        stderr(&output).contains("cannot read"),
        "{}",
        stderr(&output)
    );

    let output = run_strs(&["validate"]);
    assert_eq!(code(&output), 2);
    assert!(stderr(&output).contains("Usage: precono validate"));
}

#[test]
fn validate_help_lists_profile_and_registry_options() {
    let output = run_strs(&["validate", "--help"]);
    assert_eq!(code(&output), 0);
    let out = stdout(&output);
    assert!(out.contains("--profile FILE"));
    assert!(out.contains("--registry FILE"));
    assert!(out.contains("Usage: precono validate"));
}

#[test]
fn validate_profiles_registry_and_strict_mode() {
    let profiles = suite_profiles();
    let dir = TempDir::new("validate-registry");
    let acme_path = dir.write("acme.json", &profiles["acme"].to_string());
    let lifecycle_path = dir.write("lifecycle.json", &profiles["lifecycle"].to_string());
    let registry_path = dir.write(
        "registry.json",
        &json!({"profiles": {"globex": profiles["globex"]}}).to_string(),
    );

    // Valid extension declaration.
    let message = dir.write(
        "message.json",
        &json!({
            "code": "ACME_PARSE_ERROR",
            "severity": "error",
            "message": "m",
            "source": "acme",
            "metadata": {"acme.record_id": "REC-1"}
        })
        .to_string(),
    );
    let output = run_strs(&[
        "validate",
        "--profile",
        &path_str(&acme_path),
        &path_str(&message),
    ]);
    assert_eq!(code(&output), 0, "{}", stdout(&output));

    // Undeclared extension.
    let undeclared = dir.write(
        "undeclared.json",
        &json!({
            "code": "ACME_PARSE_ERROR",
            "severity": "error",
            "message": "m",
            "source": "acme",
            "metadata": {"acme.unknown_extension": "x"}
        })
        .to_string(),
    );
    let output = run_strs(&[
        "validate",
        "--profile",
        &path_str(&acme_path),
        &path_str(&undeclared),
    ]);
    assert_eq!(code(&output), 1);
    assert!(
        stdout(&output).contains("/metadata/acme.unknown_extension [undeclared_extension]"),
        "{}",
        stdout(&output)
    );

    // --registry file with a profiles map.
    let globex = dir.write(
        "globex.json",
        &diagnostic("GLOBEX_COMPILE_ERROR", "error", "globex").to_string(),
    );
    let output = run_strs(&[
        "validate",
        "--registry",
        &path_str(&registry_path),
        &path_str(&globex),
    ]);
    assert_eq!(code(&output), 0, "{}", stdout(&output));

    // Unregistered source.
    let unregistered = dir.write(
        "unregistered.json",
        &diagnostic("GLOBEX_COMPILE_ERROR", "error", "globex").to_string(),
    );
    let output = run_strs(&[
        "validate",
        "--profile",
        &path_str(&acme_path),
        &path_str(&unregistered),
    ]);
    assert_eq!(code(&output), 1);
    assert!(stdout(&output).contains("/source [unregistered_source]"));

    // Strict lifecycle codes: unknown, deprecated, alias.
    let unknown = dir.write(
        "unknown.json",
        &diagnostic("LIFECYCLE_OTHER", "warning", "lifecycle").to_string(),
    );
    let output = run_strs(&[
        "validate",
        "--profile",
        &path_str(&lifecycle_path),
        "--strict",
        &path_str(&unknown),
    ]);
    assert_eq!(code(&output), 1);
    assert!(
        stdout(&output).contains("/code [unknown_code]"),
        "{}",
        stdout(&output)
    );

    let output = run_strs(&[
        "validate",
        "--profile",
        &path_str(&lifecycle_path),
        &path_str(&unknown),
    ]);
    assert_eq!(code(&output), 0, "non-strict accepts unknown code");

    let deprecated = dir.write(
        "deprecated.json",
        &diagnostic("LIFECYCLE_OLD", "warning", "lifecycle").to_string(),
    );
    let output = run_strs(&[
        "validate",
        "--profile",
        &path_str(&lifecycle_path),
        "--strict",
        &path_str(&deprecated),
    ]);
    assert_eq!(code(&output), 1);
    assert!(stdout(&output).contains("/code [deprecated_code]"));

    let alias = dir.write(
        "alias.json",
        &diagnostic("LIFECYCLE_LEGACY", "warning", "lifecycle").to_string(),
    );
    let output = run_strs(&[
        "validate",
        "--profile",
        &path_str(&lifecycle_path),
        "--strict",
        &path_str(&alias),
    ]);
    assert_eq!(code(&output), 0, "{}", stdout(&output));

    // Diagnostics payload items are validated against the registry.
    let collection = dir.write(
        "collection.json",
        &json!({"diagnostics": [
            diagnostic("ACME_PARSE_ERROR", "error", "acme"),
            diagnostic("GLOBEX_COMPILE_ERROR", "error", "globex")
        ]})
        .to_string(),
    );
    let output = run_strs(&[
        "validate",
        "--profile",
        &path_str(&acme_path),
        &path_str(&collection),
    ]);
    assert_eq!(code(&output), 1);
    assert!(
        stdout(&output).contains("/diagnostics/1/source [unregistered_source]"),
        "{}",
        stdout(&output)
    );

    // Profile lint violations are reported without message files.
    let mut bad_profile = profiles["acme"].clone();
    bad_profile["codes"] = json!({
        "WRONG_PREFIX_CODE": {"source": "acme", "summary": "Wrong."}
    });
    let bad_profile_path = dir.write("bad-profile.json", &bad_profile.to_string());
    let output = run_strs(&["validate", "--profile", &path_str(&bad_profile_path)]);
    assert_eq!(code(&output), 1);
    assert!(
        stdout(&output).contains("/codes/WRONG_PREFIX_CODE [namespace]"),
        "{}",
        stdout(&output)
    );

    // Stream envelope message registry validation.
    let envelope = dir.write(
        "strict-envelope.json",
        &json!({"message": diagnostic("LIFECYCLE_OTHER", "warning", "lifecycle")}).to_string(),
    );
    let output = run_strs(&[
        "validate",
        "--profile",
        &path_str(&lifecycle_path),
        "--strict",
        &path_str(&envelope),
    ]);
    assert_eq!(code(&output), 1);
    assert!(
        stdout(&output).contains("/message/code [unknown_code]"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn canonicalize_prints_rfc8785_canonical_json() {
    let dir = TempDir::new("canonicalize");
    let doc = dir.write("doc.json", r#"{ "b": 1, "a": "x", "n": 1.0 }"#);
    let output = run_strs(&["canonicalize", &path_str(&doc)]);
    assert_eq!(code(&output), 0);
    assert_eq!(stdout(&output), "{\"a\":\"x\",\"b\":1,\"n\":1}\n");
    assert_eq!(stderr(&output), "");

    let bad = dir.write("bad.json", "{");
    let output = run_strs(&["canonicalize", &path_str(&bad)]);
    assert_eq!(code(&output), 1);
    assert!(stderr(&output).contains("invalid JSON"));

    let output = run_strs(&["canonicalize"]);
    assert_eq!(code(&output), 2);
    assert!(stderr(&output).contains("Usage: precono canonicalize"));
}

fn envelope_line(message: Value, seq: u64) -> String {
    let encoded = precono::encode_stream(
        &[message],
        None,
        Some("corr-1"),
        Some("2026-12-29T02:00:00Z"),
        seq,
    )
    .expect("encode envelope");
    encoded.trim_end().to_string()
}

#[test]
fn collect_merges_json_and_jsonl_inputs_in_order() {
    let dir = TempDir::new("collect");
    let payload = dir.write(
        "payload.json",
        &json!({"diagnostics": [
            diagnostic("ACME_FIRST", "error", "acme")
        ]})
        .to_string(),
    );
    let jsonl = dir.write(
        "stream.jsonl",
        &format!(
            "{}\n{}\n",
            envelope_line(diagnostic("ACME_SECOND", "warning", "acme"), 0),
            envelope_line(
                json!({
                    "timestamp": "2026-12-29T02:00:00Z",
                    "channel": "acme.parse",
                    "level": "info"
                }),
                1
            )
        ),
    );
    let bare = dir.write(
        "bare.jsonl",
        &format!(
            "{}\n\n{}\n",
            diagnostic("ACME_THIRD", "info", "acme"),
            diagnostic("ACME_FOURTH", "hint", "acme")
        ),
    );

    let output = run_strs(&[
        "collect",
        "--merge",
        &path_str(&payload),
        &path_str(&jsonl),
        &path_str(&bare),
    ]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let merged: Value = serde_json::from_str(&stdout(&output)).expect("merged JSON");
    assert_eq!(merged["schema_version"], "0.3.0");
    let codes: Vec<&str> = merged["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["code"].as_str().unwrap())
        .collect();
    assert_eq!(
        codes,
        vec!["ACME_FIRST", "ACME_SECOND", "ACME_THIRD", "ACME_FOURTH"]
    );
    for item in merged["diagnostics"].as_array().unwrap() {
        assert_eq!(item["schema_version"], "0.3.0");
    }
}

#[test]
fn collect_writes_output_file_and_validates_strict_registry() {
    let profiles = suite_profiles();
    let dir = TempDir::new("collect-output");
    let lifecycle_path = dir.write("lifecycle.json", &profiles["lifecycle"].to_string());
    let input = dir.write(
        "input.json",
        &diagnostic("LIFECYCLE_NEW", "warning", "lifecycle").to_string(),
    );
    let out_path = dir.join("out.json");
    let output = run_strs(&[
        "collect",
        "--merge",
        "--profile",
        &path_str(&lifecycle_path),
        "--strict",
        "--output",
        &path_str(&out_path),
        &path_str(&input),
    ]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output), "");
    let merged: Value =
        serde_json::from_str(&fs::read_to_string(&out_path).expect("output written"))
            .expect("output JSON");
    assert_eq!(merged["diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(merged["diagnostics"][0]["code"], "LIFECYCLE_NEW");

    // Strict registry violation rejects the run.
    let bad = dir.write(
        "bad.json",
        &diagnostic("LIFECYCLE_OTHER", "warning", "lifecycle").to_string(),
    );
    let rejected_out = dir.join("rejected.json");
    let output = run_strs(&[
        "collect",
        "--merge",
        "--profile",
        &path_str(&lifecycle_path),
        "--strict",
        "--output",
        &path_str(&rejected_out),
        &path_str(&bad),
    ]);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("/diagnostics/0/code [unknown_code]"),
        "{}",
        stderr(&output)
    );
    assert!(!rejected_out.exists(), "no output on validation failure");
}

#[test]
fn collect_requires_merge_and_valid_inputs() {
    let dir = TempDir::new("collect-errors");
    let input = dir.write(
        "input.json",
        &diagnostic("ACME_PARSE_ERROR", "error", "acme").to_string(),
    );
    let output = run_strs(&["collect", &path_str(&input)]);
    assert_eq!(code(&output), 2);
    assert!(stderr(&output).contains("Usage: precono collect"));

    let output = run_strs(&["collect", "--merge"]);
    assert_eq!(code(&output), 2);

    let unknown = dir.write("unknown.json", r#"{"hello":"world"}"#);
    let output = run_strs(&["collect", "--merge", &path_str(&unknown)]);
    assert_eq!(code(&output), 1);
    assert!(stderr(&output).contains("cannot determine Precono message type"));

    let missing = dir.join("missing.json");
    let output = run_strs(&["collect", "--merge", &path_str(&missing)]);
    assert_eq!(code(&output), 2);

    // Empty collection (no diagnostic inputs) is a valid payload.
    let event = dir.write(
        "event.json",
        &json!({
            "timestamp": "2026-12-29T02:00:00Z",
            "channel": "acme.parse",
            "level": "info"
        })
        .to_string(),
    );
    let output = run_strs(&["collect", "--merge", &path_str(&event)]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let merged: Value = serde_json::from_str(&stdout(&output)).expect("merged JSON");
    assert_eq!(merged["diagnostics"], json!([]));
}

#[test]
fn version_and_help() {
    let output = run_strs(&["--version"]);
    assert_eq!(code(&output), 0);
    assert_eq!(stdout(&output).trim(), env!("CARGO_PKG_VERSION"));
    let output = run_strs(&["--help"]);
    assert_eq!(code(&output), 0);
    assert!(stdout(&output).contains("Usage: precono COMMAND"));
    let output = run_strs(&["nope"]);
    assert_eq!(code(&output), 2);
}

#[test]
fn cli_stdin_write_smoke() {
    // Ensure Command with piped stdin is wired (used by other tests via args).
    let mut child = Command::new(bin())
        .args(["--version"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"")
        .expect("write stdin");
    let output = child.wait_with_output().expect("wait");
    assert!(output.status.success());
}

#[test]
fn schema_lists_and_prints_embedded_documents() {
    let output = run_strs(&["schema"]);
    assert_eq!(code(&output), 0);
    let listed = stdout(&output);
    let names: Vec<&str> = listed.lines().collect();
    for expected in [
        "diagnostic",
        "location",
        "channel",
        "log_event",
        "diagnostics",
        "profile",
        "dictionary",
        "provenance",
        "stream_envelope",
        "policy",
        "enums",
        "dictionary_data",
        "manifest",
    ] {
        assert!(
            names.contains(&expected),
            "missing schema target {expected} in {names:?}"
        );
    }

    let output = run_strs(&["schema", "diagnostic"]);
    assert_eq!(code(&output), 0);
    let document: Value = serde_json::from_str(&stdout(&output)).expect("schema JSON");
    assert!(document["$id"]
        .as_str()
        .expect("$id")
        .ends_with("/schema/0.3/diagnostic.schema.json"));

    let output = run_strs(&["schema", "manifest"]);
    assert_eq!(code(&output), 0);
    let manifest: Value = serde_json::from_str(&stdout(&output)).expect("manifest JSON");
    assert_eq!(manifest["schema_version"], "0.3.0");

    let output = run_strs(&["schema", "nope"]);
    assert_eq!(code(&output), 2);
    assert!(stderr(&output).contains("unknown schema target"));
}

#[test]
fn version_command_prints_version() {
    let output = run_strs(&["version"]);
    assert_eq!(code(&output), 0);
    assert_eq!(stdout(&output).trim(), env!("CARGO_PKG_VERSION"));
}

#[test]
fn validate_dispatches_provenance_policy_and_partial_messages() {
    let dir = TempDir::new("cli-dispatch");
    let provenance = dir.write(
        "provenance.json",
        &json!({"tool": {"name": "acme"}, "schema_version": "0.3.0"}).to_string(),
    );
    let provenance_path = path_str(&provenance);
    let output = run_strs(&["validate", &provenance_path]);
    assert_eq!(code(&output), 1);
    assert!(
        stdout(&output).contains("/input_digest [required]"),
        "{}",
        stdout(&output)
    );

    let policy = dir.write(
        "policy.json",
        &json!({"schema_version": "0.3.0", "sampling": {"rate": 2}}).to_string(),
    );
    let policy_path = path_str(&policy);
    let output = run_strs(&["validate", &policy_path]);
    assert_eq!(code(&output), 1);
    assert!(
        stdout(&output).contains("/sampling/rate [maximum]"),
        "{}",
        stdout(&output)
    );

    let partial = dir.write(
        "partial.json",
        &json!({"severity": "error", "message": "m", "source": "acme"}).to_string(),
    );
    let partial_path = path_str(&partial);
    let output = run_strs(&["validate", &partial_path]);
    assert_eq!(code(&output), 1);
    assert!(
        stdout(&output).contains("/code [required]"),
        "{}",
        stdout(&output)
    );

    let envelope = dir.write(
        "envelope.json",
        &json!({
            "timestamp": "2026-12-29T02:00:00Z",
            "correlation_id": "c1",
            "message": {
                "code": "ACME_PARSE_ERROR",
                "severity": "error",
                "message": "m",
                "source": "acme"
            }
        })
        .to_string(),
    );
    let envelope_path = path_str(&envelope);
    let output = run_strs(&["validate", &envelope_path]);
    assert_eq!(
        code(&output),
        0,
        "stdout: {} stderr: {}",
        stdout(&output),
        stderr(&output)
    );
}

#[test]
fn migrate_command_migrates_documents() {
    let dir = TempDir::new("migrate");
    let old = dir.write(
        "old.json",
        r#"{"schema_version":"0.1.0","code":"ACME_PARSE_ERROR","severity":"error","message":"m","source":"acme","location":{"document":"sources/a.adoc","line":42,"column":3}}"#,
    );
    let old_path = path_str(&old);
    let output = run_strs(&["migrate", &old_path]);
    assert_eq!(
        code(&output),
        0,
        "stdout: {} stderr: {}",
        stdout(&output),
        stderr(&output)
    );
    let migrated: Value = serde_json::from_str(&stdout(&output)).expect("migrated JSON");
    assert_eq!(migrated["schema_version"], "0.3.0");
    assert_eq!(migrated["location"]["artifact"], "sources/a.adoc");
    assert_eq!(migrated["location"]["range"]["start"]["line"], 42);
    assert_eq!(migrated["location"]["range"]["end"]["column"], 3);
    assert!(migrated["location"].get("document").is_none());

    let bad = dir.write("bad.json", "{not json");
    let bad_path = path_str(&bad);
    assert_eq!(code(&run_strs(&["migrate", &bad_path])), 1);
    assert_eq!(code(&run_strs(&["migrate"])), 2);
}

#[test]
fn fix_command_applies_edits() {
    let dir = TempDir::new("fix");
    let artifact = dir.write("a.txt", "hello world");
    let artifact_key = path_str(&artifact);
    let diagnostics = dir.join("diagnostics.json");
    fs::write(
        &diagnostics,
        json!({"diagnostics":[{"code":"ACME_FIX","severity":"error","message":"m","source":"acme","fix":{"applicability":"safe","edits":[{"location":{"artifact": artifact_key,"range":{"start":{"offset":0},"end":{"offset":5}}},"replacement":"goodbye"}]}}]})
            .to_string(),
    )
    .expect("write diagnostics");
    let diagnostics_key = path_str(&diagnostics);

    let output = run_strs(&["fix", &diagnostics_key, &artifact_key]);
    assert_eq!(
        code(&output),
        0,
        "stdout: {} stderr: {}",
        stdout(&output),
        stderr(&output)
    );
    let result: Value = serde_json::from_str(&stdout(&output)).expect("fix result JSON");
    assert_eq!(result["applied"], 1);
    assert_eq!(result["skipped"], 0);
    assert_eq!(result["sources"][&artifact_key], "goodbye world");
    assert_eq!(fs::read_to_string(&artifact).unwrap(), "hello world");

    let output = run_strs(&["fix", "--in-place", &diagnostics_key, &artifact_key]);
    assert_eq!(code(&output), 0);
    assert_eq!(fs::read_to_string(&artifact).unwrap(), "goodbye world");
}

#[test]
fn init_detects_project_checks_and_refuses_overwrite() {
    let dir = TempDir::new("init");
    dir.write("Cargo.toml", "[package]\nname = \"demo\"\n");
    dir.write("package.json", "{\"name\":\"demo\"}\n");
    let output = run_strs(&["init", "--dir", &path_str(dir.path())]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("configured 2 check(s)"));
    let config_path = dir.join(".precono/config.json");
    let config: Value =
        serde_json::from_str(&fs::read_to_string(&config_path).expect("config")).expect("JSON");
    assert_eq!(config["config_version"], 1);
    assert_eq!(config["baseline"], ".precono/baseline.json");
    assert_eq!(config["checks"]["rust"]["preset"], "cargo-json");
    assert_eq!(config["checks"]["eslint"]["preset"], "eslint");

    let original = fs::read_to_string(&config_path).expect("config");
    let output = run_strs(&["init", "--dir", &path_str(dir.path())]);
    assert_eq!(code(&output), 2);
    assert!(stderr(&output).contains("already exists"));
    assert_eq!(fs::read_to_string(&config_path).expect("config"), original);

    let output = run_strs(&[
        "init",
        "--dir",
        &path_str(dir.path()),
        "--force",
        "--preset",
        "ruff",
    ]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let config: Value =
        serde_json::from_str(&fs::read_to_string(&config_path).expect("config")).expect("JSON");
    assert_eq!(config["checks"]["ruff"]["preset"], "ruff");
    assert!(config["checks"].get("rust").is_none());
}

#[test]
fn init_creates_valid_empty_config_when_nothing_is_detected() {
    let dir = TempDir::new("init-empty");
    let output = run_strs(&["init", "--dir", &path_str(dir.path())]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("no checks detected"));
    let config: Value = serde_json::from_str(
        &fs::read_to_string(dir.join(".precono/config.json")).expect("config"),
    )
    .expect("JSON");
    assert_eq!(config["checks"], json!({}));
    let help = run_strs(&["--help"]);
    assert!(stdout(&help).contains("init"));
    assert!(stdout(&help).contains("doctor"));
}

#[test]
fn doctor_reports_ok_for_existing_command_and_baseline() {
    let dir = TempDir::new("doctor-ok");
    let exe = std::env::current_exe().expect("current exe");
    fs::create_dir_all(dir.join(".precono")).expect("dir");
    fs::write(dir.join(".precono/baseline.json"), "{}\n").expect("baseline");
    let config = json!({
        "config_version": 1,
        "baseline": ".precono/baseline.json",
        "checks": {
            "tool": {
                "preset": "sarif",
                "command": [path_str(&exe)],
                "description": "test tool"
            }
        }
    });
    let config_path = dir.write(".precono/config.json", &config.to_string());
    let output = run_strs(&["doctor", "--config", &path_str(&config_path), "--json"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let report: Value = serde_json::from_str(stdout(&output).trim()).expect("doctor JSON");
    assert_eq!(report["ok"], true);
    assert_eq!(report["schema_version"], "0.3.0");
    assert_eq!(report["checks"][0]["name"], "tool");
    assert_eq!(report["checks"][0]["status"], "ok");
    assert_eq!(report["baseline"]["status"], "ok");
    assert_eq!(report["errors"], json!([]));
}

#[test]
fn doctor_fails_on_missing_command_and_warns_for_missing_baseline() {
    let dir = TempDir::new("doctor-bad");
    let config = json!({
        "config_version": 1,
        "baseline": ".precono/baseline.json",
        "checks": {
            "tool": {
                "preset": "sarif",
                "command": ["precono-definitely-missing-tool-xyz"]
            }
        }
    });
    let config_path = dir.write("config.json", &config.to_string());
    let output = run_strs(&["doctor", "--config", &path_str(&config_path)]);
    assert_eq!(code(&output), 1);
    let out = stdout(&output);
    assert!(out.contains("check tool (sarif): error"), "{out}");
    assert!(out.contains("Summary:"), "{out}");
    assert!(stderr(&output).is_empty());

    let output = run_strs(&["doctor", "--config", &path_str(&config_path), "--json"]);
    assert_eq!(code(&output), 1);
    let report: Value = serde_json::from_str(stdout(&output).trim()).expect("doctor JSON");
    assert_eq!(report["ok"], false);
    assert_eq!(report["checks"][0]["status"], "error");
    assert_eq!(report["baseline"]["status"], "warning");
    assert_eq!(report["errors"].as_array().map(Vec::len), Some(1));
    assert_eq!(report["warnings"].as_array().map(Vec::len), Some(1));
}

#[test]
fn doctor_reports_missing_config() {
    let dir = TempDir::new("doctor-none");
    let output = run_strs(&["doctor", "--dir", &path_str(dir.path())]);
    assert_eq!(code(&output), 1);
    assert!(stderr(&output).contains("no .precono/config.json found"));
}

#[test]
fn completions_print_supported_shell_scripts() {
    for (shell, marker) in [
        ("bash", "complete -F _precono_completions precono"),
        ("zsh", "#compdef precono"),
        ("fish", "complete -c precono"),
        (
            "powershell",
            "Register-ArgumentCompleter -Native -CommandName precono",
        ),
    ] {
        let output = run_strs(&["completions", shell]);
        assert_eq!(code(&output), 0, "shell {shell}: {}", stderr(&output));
        let script = stdout(&output);
        assert!(script.contains(marker), "{shell} missing {marker}");
        for command in ["validate", "doctor", "init", "completions", "repair"] {
            assert!(
                script.contains(command),
                "{shell} completion missing {command}"
            );
        }
    }
    let output = run_strs(&["completions", "nope"]);
    assert_eq!(code(&output), 2);
    assert!(stderr(&output).contains("unsupported shell"));
    let output = run_strs(&["completions"]);
    assert_eq!(code(&output), 2);
    assert!(stdout(&output).is_empty());
}

#[test]
fn completions_help_lists_supported_shells() {
    let output = run_strs(&["completions", "--help"]);
    assert_eq!(code(&output), 0);
    for shell in ["bash", "zsh", "fish", "powershell"] {
        assert!(stdout(&output).contains(shell));
    }
}
