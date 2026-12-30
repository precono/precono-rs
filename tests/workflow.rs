//! Integration tests for the workflow CLI commands: run, collect --from,
//! report, baseline/delta, classification boundaries, fix preview/verify and
//! profile tooling.

mod common;

use common::{path_str, TempDir};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_precono")
}

fn run_in(dir: &Path, args: &[String]) -> Output {
    Command::new(bin())
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run precono")
}

fn run_strs_in(dir: &Path, args: &[&str]) -> Output {
    let owned: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    run_in(dir, &owned)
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

fn fixture_command(path: &Path, exit_code: i32) -> Vec<String> {
    #[cfg(windows)]
    {
        let escaped = path.display().to_string().replace('\'', "''");
        vec![
            "powershell".to_string(),
            "-NoProfile".to_string(),
            "-Command".to_string(),
            format!(
                "Get-Content -Raw -LiteralPath '{}'; exit {}",
                escaped, exit_code
            ),
        ]
    }
    #[cfg(not(windows))]
    {
        let _ = exit_code;
        vec![
            "sh".to_string(),
            "-c".to_string(),
            format!("cat '{}'; exit {}", path.display(), exit_code),
        ]
    }
}

fn fixture_stderr_command(path: &Path) -> Vec<String> {
    #[cfg(windows)]
    {
        let escaped = path.display().to_string().replace('\'', "''");
        vec![
            "powershell".to_string(),
            "-NoProfile".to_string(),
            "-Command".to_string(),
            format!(
                "[Console]::Error.Write((Get-Content -Raw -LiteralPath '{}'))",
                escaped
            ),
        ]
    }
    #[cfg(not(windows))]
    {
        vec![
            "sh".to_string(),
            "-c".to_string(),
            format!("cat '{}' >&2", path.display()),
        ]
    }
}

fn diagnostics_payload(diagnostics: Vec<Value>) -> Value {
    json!({"schema_version": "0.3.0", "diagnostics": diagnostics})
}

fn sample_diagnostic(code_value: &str, severity: &str, artifact: Option<&str>) -> Value {
    let mut diagnostic = json!({
        "code": code_value,
        "severity": severity,
        "message": "A message",
        "source": "acme"
    });
    if let Some(artifact) = artifact {
        diagnostic["location"] = json!({
            "artifact": artifact,
            "range": {"start": {"line": 1, "column": 1}, "end": {"line": 1, "column": 2}}
        });
    }
    diagnostic
}

#[test]
fn run_preset_cargo_json_and_exit_code() {
    let dir = TempDir::new("run-cargo");
    let fixture = dir.write(
        "cargo.jsonl",
        concat!(
            r#"{"reason":"compiler-message","message":{"level":"error","message":"mismatched types","code":{"code":"E0308"},"spans":[{"file_name":"src/main.rs","line_start":3,"line_end":3,"column_start":5,"column_end":9,"is_primary":true}],"children":[{"message":"expected i32"}]}}"#,
            "\n",
            r#"{"reason":"compiler-message","message":{"level":"warning","message":"unneeded return","code":{"code":"clippy::needless_return"},"spans":[{"file_name":"src/lib.rs","line_start":7,"line_end":7,"column_start":1,"column_end":2,"is_primary":true}],"children":[]}}"#,
            "\n"
        ),
    );
    let command = fixture_command(&fixture, 0);
    let mut args = vec![
        "run".to_string(),
        "--preset".to_string(),
        "cargo-json".to_string(),
        "--".to_string(),
    ];
    args.extend(command);
    let output = run_in(dir.path(), &args);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let payload: Value = serde_json::from_str(&stdout(&output)).unwrap();
    let diagnostics = payload["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 2);
    assert_eq!(diagnostics[0]["source"], "rustc");
    assert_eq!(diagnostics[0]["code"], "RUSTC_E0308");
    assert_eq!(diagnostics[0]["metadata"]["raw_rule_id"], "E0308");
    assert_eq!(diagnostics[0]["location"]["artifact"], "src/main.rs");
    assert_eq!(diagnostics[0]["notes"][0], "expected i32");
    assert_eq!(diagnostics[1]["source"], "clippy");
    assert_eq!(diagnostics[1]["code"], "CLIPPY_NEEDLESS_RETURN");

    let command = fixture_command(&fixture, 3);
    let mut args = vec![
        "run".to_string(),
        "--preset".to_string(),
        "cargo-json".to_string(),
        "--".to_string(),
    ];
    args.extend(command);
    let output = run_in(dir.path(), &args);
    assert_eq!(code(&output), 3, "stderr: {}", stderr(&output));
}

#[test]
fn run_eslint_and_gcc_presets() {
    let dir = TempDir::new("run-presets");
    let eslint_fixture = dir.write(
        "eslint.json",
        r#"[{"filePath":"src/a.js","messages":[{"ruleId":"no-unused-vars","severity":2,"message":"'x' is defined but never used.","line":2,"column":7,"endLine":2,"endColumn":8}]}]"#,
    );
    let command = fixture_command(&eslint_fixture, 0);
    let mut args = vec![
        "run".to_string(),
        "--preset".to_string(),
        "eslint".to_string(),
        "--".to_string(),
    ];
    args.extend(command);
    let output = run_in(dir.path(), &args);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let payload: Value = serde_json::from_str(&stdout(&output)).unwrap();
    let diagnostic = &payload["diagnostics"][0];
    assert_eq!(diagnostic["source"], "eslint");
    assert_eq!(diagnostic["code"], "ESLINT_NO_UNUSED_VARS");
    assert_eq!(diagnostic["severity"], "error");
    assert_eq!(diagnostic["location"]["artifact"], "src/a.js");

    let gcc_fixture = dir.write(
        "gcc.json",
        r#"[{"kind":"warning","message":"unused variable 'x'","option":"-Wunused-variable","locations":[{"caret":{"file":"a.c","line":2,"column":7},"finish":{"file":"a.c","line":2,"column":8}}]}]"#,
    );
    let command = fixture_stderr_command(&gcc_fixture);
    let mut args = vec![
        "run".to_string(),
        "--preset".to_string(),
        "gcc".to_string(),
        "--".to_string(),
    ];
    args.extend(command);
    let output = run_in(dir.path(), &args);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let payload: Value = serde_json::from_str(&stdout(&output)).unwrap();
    let diagnostic = &payload["diagnostics"][0];
    assert_eq!(diagnostic["source"], "gcc");
    assert_eq!(diagnostic["code"], "GCC_W_UNUSED_VARIABLE");
    assert_eq!(diagnostic["location"]["artifact"], "a.c");
}

#[test]
fn run_configured_checks_and_errors() {
    let dir = TempDir::new("run-config");
    let diag = dir.write(
        "diag.json",
        &diagnostics_payload(vec![sample_diagnostic("ACME_ONE", "warning", None)]).to_string(),
    );
    let config = json!({
        "config_version": 1,
        "checks": {
            "lint": {
                "preset": "sarif",
                "command": [bin(), "report", "--format", "sarif", path_str(&diag)],
                "description": "lint check"
            }
        }
    });
    let config_path = dir.join("precono-config.json");
    fs::write(&config_path, config.to_string()).unwrap();
    let output = run_strs_in(
        dir.path(),
        &[
            "run",
            "--config",
            &path_str(&config_path),
            "--check",
            "lint",
        ],
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let payload: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(payload["diagnostics"][0]["code"], "ACME_ONE");

    let output = run_strs_in(
        dir.path(),
        &["run", "--config", &path_str(&config_path), "--all-checks"],
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));

    let output = run_strs_in(
        dir.path(),
        &[
            "run",
            "--config",
            &path_str(&config_path),
            "--check",
            "nope",
        ],
    );
    assert_eq!(code(&output), 2);
    assert!(stderr(&output).contains("unknown check"));

    let bad_config = dir.write(
        "bad-config.json",
        r#"{"checks":{"x":{"preset":"nope","command":["x"]}}}"#,
    );
    let output = run_strs_in(
        dir.path(),
        &["run", "--config", &path_str(&bad_config), "--all-checks"],
    );
    assert_eq!(code(&output), 2);
    assert!(stderr(&output).contains("unknown preset"));
}

#[test]
fn collect_from_sarif_and_github_annotations() {
    let dir = TempDir::new("collect-from");
    let sarif = dir.write(
        "demo.sarif",
        &json!({
            "version": "2.1.0",
            "runs": [{
                "tool": {"driver": {"name": "demo-tool", "rules": [{"id": "rule-one"}]}},
                "results": [{
                    "ruleId": "rule-one",
                    "level": "error",
                    "message": {"text": "bad thing"},
                    "locations": [{"physicalLocation": {
                        "artifactLocation": {"uri": "src/a.rs"},
                        "region": {"startLine": 1, "startColumn": 1, "endLine": 1, "endColumn": 2}
                    }}]
                }]
            }]
        })
        .to_string(),
    );
    let output = run_strs_in(
        dir.path(),
        &["collect", "--from", "sarif", &path_str(&sarif)],
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let payload: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(payload["diagnostics"][0]["source"], "demo_tool");
    assert_eq!(payload["diagnostics"][0]["message"], "bad thing");

    let annotations = dir.write(
        "github.log",
        "::warning file=src/a.js,line=4,col=2,title=no-console::Unexpected console%0Aline\nplain line\n",
    );
    let output = run_strs_in(
        dir.path(),
        &[
            "collect",
            "--from",
            "github-annotations",
            &path_str(&annotations),
        ],
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let payload: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(payload["diagnostics"][0]["source"], "github");
    assert_eq!(payload["diagnostics"][0]["code"], "GITHUB_NO_CONSOLE");
    assert_eq!(payload["diagnostics"][0]["severity"], "warning");
    assert_eq!(
        payload["diagnostics"][0]["message"],
        "Unexpected console\nline"
    );
}

#[test]
fn report_renders_all_formats() {
    let dir = TempDir::new("report-formats");
    let input = dir.write(
        "diag.json",
        &diagnostics_payload(vec![
            sample_diagnostic("ACME_ONE", "error", Some("src/a.rs")),
            sample_diagnostic("ACME_TWO", "warning", None),
        ])
        .to_string(),
    );
    let formats = [
        ("text", "ACME_ONE"),
        ("agent", "ACME_ONE"),
        ("github-annotations", "::error"),
        ("junit", "<testsuite"),
        ("checkstyle", "<checkstyle"),
        ("codeclimate", "check_name"),
        ("sarif", "sarif"),
        ("otlp-json", "resourceLogs"),
    ];
    for (format, needle) in formats {
        let output = run_strs_in(
            dir.path(),
            &["report", "--format", format, &path_str(&input)],
        );
        assert_eq!(code(&output), 0, "{format}: {}", stderr(&output));
        assert!(
            stdout(&output).contains(needle),
            "{format} output: {}",
            stdout(&output)
        );
    }
    let output = run_strs_in(
        dir.path(),
        &[
            "report",
            "--format",
            "agent",
            "--budget",
            "1",
            &path_str(&input),
        ],
    );
    assert_eq!(code(&output), 0);
    assert!(stdout(&output).contains("precono diagnostics:"));

    let out_path = dir.join("report.sarif");
    let output = run_strs_in(
        dir.path(),
        &[
            "report",
            "--format",
            "sarif",
            "--output",
            &path_str(&out_path),
            &path_str(&input),
        ],
    );
    assert_eq!(code(&output), 0);
    assert_eq!(stdout(&output), "");
    let written: Value = serde_json::from_str(&fs::read_to_string(&out_path).unwrap()).unwrap();
    assert_eq!(written["version"], "2.1.0");
}

#[test]
fn baseline_delta_and_changed_files_workflow() {
    let dir = TempDir::new("baseline");
    let first = diagnostics_payload(vec![
        sample_diagnostic("ACME_ONE", "error", Some("src/a.rs")),
        sample_diagnostic("ACME_TWO", "warning", Some("src/b.rs")),
    ]);
    let input = dir.write("input.json", &first.to_string());
    let baseline = dir.join("baseline.json");
    let diff_out = dir.join("diff.json");
    let args = vec![
        "collect".to_string(),
        "--merge".to_string(),
        "--baseline".to_string(),
        path_str(&baseline),
        "--diff-out".to_string(),
        path_str(&diff_out),
        "--update-baseline".to_string(),
        path_str(&baseline),
        path_str(&input),
    ];
    let output = run_in(dir.path(), &args);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let payload: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(payload["diagnostics"].as_array().unwrap().len(), 2);
    assert!(baseline.exists());
    let diff: Value = serde_json::from_str(&fs::read_to_string(&diff_out).unwrap()).unwrap();
    assert_eq!(diff["new"].as_array().unwrap().len(), 2);

    let output = run_in(dir.path(), &args);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let payload: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(payload["diagnostics"].as_array().unwrap().len(), 0);
    let diff: Value = serde_json::from_str(&fs::read_to_string(&diff_out).unwrap()).unwrap();
    assert_eq!(diff["new"].as_array().unwrap().len(), 0);
    assert_eq!(diff["unchanged"].as_array().unwrap().len(), 2);

    let second = dir.write(
        "second.json",
        &diagnostics_payload(vec![sample_diagnostic(
            "ACME_ONE",
            "error",
            Some("src/a.rs"),
        )])
        .to_string(),
    );
    let output = run_strs_in(
        dir.path(),
        &[
            "collect",
            "--merge",
            "--baseline",
            &path_str(&baseline),
            "--diff-out",
            &path_str(&diff_out),
            &path_str(&second),
        ],
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let diff: Value = serde_json::from_str(&fs::read_to_string(&diff_out).unwrap()).unwrap();
    assert_eq!(diff["resolved"].as_array().unwrap().len(), 1);
    assert_eq!(diff["unchanged"].as_array().unwrap().len(), 1);

    let changed = dir.write("changed.txt", "src/a.rs\n");
    let output = run_strs_in(
        dir.path(),
        &[
            "collect",
            "--merge",
            "--changed-files",
            &path_str(&changed),
            &path_str(&input),
        ],
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let payload: Value = serde_json::from_str(&stdout(&output)).unwrap();
    let diagnostics = payload["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0]["location"]["artifact"], "src/a.rs");
}

#[test]
fn classification_boundary_redacts_or_drops_report_output() {
    let dir = TempDir::new("boundary");
    let secret = json!({
        "code": "ACME_SECRET",
        "severity": "error",
        "message": "very secret",
        "source": "acme",
        "classification": "secret",
        "metadata": {"acme.record_id": "secret-id"},
        "notes": ["secret note"]
    });
    let public = sample_diagnostic("ACME_PUBLIC", "info", None);
    let input = dir.write(
        "diag.json",
        &diagnostics_payload(vec![secret, public]).to_string(),
    );
    let output = run_strs_in(
        dir.path(),
        &[
            "report",
            "--format",
            "text",
            "--max-classification",
            "internal",
            &path_str(&input),
        ],
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("ACME_SECRET: [redacted]"), "{text}");
    assert!(!text.contains("very secret"), "{text}");
    assert!(text.contains("ACME_PUBLIC"), "{text}");

    let output = run_strs_in(
        dir.path(),
        &[
            "report",
            "--format",
            "text",
            "--max-classification",
            "internal",
            "--redaction-mode",
            "drop",
            &path_str(&input),
        ],
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(!stdout(&output).contains("ACME_SECRET"));
    assert!(stdout(&output).contains("ACME_PUBLIC"));

    let output = run_strs_in(
        dir.path(),
        &[
            "report",
            "--format",
            "sarif",
            "--max-classification",
            "public",
            &path_str(&input),
        ],
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let sarif: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert!(!serde_json::to_string(&sarif)
        .unwrap()
        .contains("very secret"));
    assert_eq!(sarif["runs"][0]["results"].as_array().unwrap().len(), 2);
}

#[test]
fn fix_diff_preview_and_verify() {
    let dir = TempDir::new("fix-workflow");
    let artifact = dir.write("a.txt", "let x = 1;\n");
    let fix_diag = json!({
        "code": "ACME_FIX",
        "severity": "warning",
        "message": "rename x to y",
        "source": "acme",
        "fix": {
            "applicability": "safe",
            "edits": [{
                "location": {
                    "artifact": "a.txt",
                    "range": {"start": {"offset": 4}, "end": {"offset": 5}}
                },
                "replacement": "y"
            }]
        }
    });
    let diag_path = dir.write(
        "diag.json",
        &diagnostics_payload(vec![fix_diag.clone()]).to_string(),
    );
    let output = run_strs_in(
        dir.path(),
        &["fix", "--diff", &path_str(&diag_path), "a.txt"],
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let diff = stdout(&output);
    assert!(diff.contains("--- a/"), "{diff}");
    assert!(diff.contains("-let x = 1;"), "{diff}");
    assert!(diff.contains("+let y = 1;"), "{diff}");
    assert_eq!(fs::read_to_string(&artifact).unwrap(), "let x = 1;\n");

    let empty = dir.write("empty.json", &diagnostics_payload(Vec::new()).to_string());
    let config_dir = dir.join(".precono");
    fs::create_dir_all(&config_dir).unwrap();
    let config = json!({
        "checks": {
            "lint": {
                "preset": "sarif",
                "command": [bin(), "report", "--format", "sarif", path_str(&empty)]
            }
        }
    });
    fs::write(config_dir.join("config.json"), config.to_string()).unwrap();
    let output = run_strs_in(
        dir.path(),
        &[
            "fix",
            "--in-place",
            "--verify",
            "lint",
            "--config",
            &path_str(&config_dir.join("config.json")),
            &path_str(&diag_path),
            "a.txt",
        ],
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(fs::read_to_string(&artifact).unwrap(), "let y = 1;\n");
    let result: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(result["verification"]["resolved"], 1);
    assert_eq!(result["verification"]["remaining"], 0);

    let config_remaining = dir.write(
        "config-remaining.json",
        &json!({
            "checks": {
                "lint": {
                    "preset": "sarif",
                    "command": [bin(), "report", "--format", "sarif", path_str(&diag_path)]
                }
            }
        })
        .to_string(),
    );
    let output = run_strs_in(
        dir.path(),
        &[
            "fix",
            "--in-place",
            "--verify",
            "lint",
            "--config",
            &path_str(&config_remaining),
            &path_str(&diag_path),
            "a.txt",
        ],
    );
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    let result: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(result["verification"]["remaining"], 1);
}

#[test]
fn profile_validate_digest_and_trust() {
    let dir = TempDir::new("profile-cli");
    let profile = json!({
        "profile": "acme",
        "source": "acme",
        "schema_version": "0.3.0",
        "code_prefixes": ["ACME_"],
        "codes": {
            "ACME_ONE": {
                "source": "acme",
                "default_severity": "error",
                "summary": "One"
            }
        }
    });
    let profile_path = dir.write("profile.json", &profile.to_string());
    let output = run_strs_in(
        dir.path(),
        &["profile", "validate", &path_str(&profile_path)],
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));

    let invalid_path = dir.write(
        "bad-profile.json",
        r#"{"profile":"bad","source":"Bad","schema_version":"0.3.0"}"#,
    );
    let output = run_strs_in(
        dir.path(),
        &["profile", "validate", &path_str(&invalid_path)],
    );
    assert_eq!(code(&output), 1);

    let output = run_strs_in(dir.path(), &["profile", "digest", &path_str(&profile_path)]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output).trim(), precono::profile_digest(&profile));

    let mut signed = profile.clone();
    signed["signature"] = json!({"algorithm": "ed25519", "keyid": "key-1", "value": "sig"});
    let digest = precono::profile_digest(&signed);
    let signed_path = dir.write("signed.json", &signed.to_string());
    let trusted = dir.write("trusted.json", &json!({"key-1": digest}).to_string());
    let revoked = dir.write("revoked.json", r#"["key-2"]"#);
    let output = run_strs_in(
        dir.path(),
        &[
            "profile",
            "trust",
            &path_str(&signed_path),
            "--trusted-keys",
            &path_str(&trusted),
            "--revoked-keyids",
            &path_str(&revoked),
        ],
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output).trim(), "trusted");

    let revoked_one = dir.write("revoked-one.json", r#"["key-1"]"#);
    let output = run_strs_in(
        dir.path(),
        &[
            "profile",
            "trust",
            &path_str(&signed_path),
            "--trusted-keys",
            &path_str(&trusted),
            "--revoked-keyids",
            &path_str(&revoked_one),
            "--json",
        ],
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let value: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(value["trust"], "revoked");
    assert_eq!(value["digest"], digest);
}

#[test]
fn run_ruff_mypy_pyright_and_go_vet_presets() {
    let dir = TempDir::new("run-more-presets");
    let ruff_fixture = dir.write(
        "ruff.json",
        r#"[{"code":"F401","message":"`os` imported but unused","filename":"src/a.py","location":{"row":1,"column":8},"end_location":{"row":1,"column":10},"severity":"error","fix":{"applicability":"safe","message":"Remove unused import","edits":[{"content":"","location":{"row":1,"column":1},"end_location":{"row":2,"column":1}}]}}]"#,
    );
    let mypy_fixture = dir.write(
        "mypy.jsonl",
        r#"{"file":"b.py","line":2,"column":11,"end_line":2,"end_column":14,"message":"Incompatible return value type","hint":null,"code":"return-value","severity":"error"}"#,
    );
    let pyright_fixture = dir.write(
        "pyright.json",
        &json!({
            "generalDiagnostics": [{
                "file": "c.py",
                "severity": "warning",
                "message": "Type is unknown",
                "rule": "reportUnknownVariableType",
                "range": {
                    "start": {"line": 0, "character": 4},
                    "end": {"line": 0, "character": 8}
                }
            }]
        })
        .to_string(),
    );
    let govet_fixture = dir.write(
        "govet.json",
        r#"{"example.com/t":{"printf":[{"posn":"main.go:3:26","end":"main.go:3:28","message":"bad format"}]}}"#,
    );
    let cases = [
        ("ruff", &ruff_fixture, "ruff", "RUFF_F401", "error"),
        ("mypy", &mypy_fixture, "mypy", "MYPY_RETURN_VALUE", "error"),
        (
            "pyright",
            &pyright_fixture,
            "pyright",
            "PYRIGHT_REPORTUNKNOWNVARIABLETYPE",
            "warning",
        ),
        (
            "go-vet",
            &govet_fixture,
            "go_vet",
            "GO_VET_PRINTF",
            "warning",
        ),
    ];
    for (preset, fixture, source, code_value, severity) in cases {
        let command = fixture_command(fixture, 0);
        let mut args = vec![
            "run".to_string(),
            "--preset".to_string(),
            preset.to_string(),
            "--".to_string(),
        ];
        args.extend(command);
        let output = run_in(dir.path(), &args);
        assert_eq!(code(&output), 0, "{preset}: {}", stderr(&output));
        let payload: Value = serde_json::from_str(&stdout(&output)).unwrap();
        let diagnostic = &payload["diagnostics"][0];
        assert_eq!(diagnostic["source"], source, "{preset}");
        assert_eq!(diagnostic["code"], code_value, "{preset}");
        assert_eq!(diagnostic["severity"], severity, "{preset}");
    }
    let command = fixture_command(&ruff_fixture, 0);
    let mut args = vec![
        "run".to_string(),
        "--preset".to_string(),
        "ruff".to_string(),
        "--".to_string(),
    ];
    args.extend(command);
    let output = run_in(dir.path(), &args);
    let payload: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(payload["diagnostics"][0]["fix"]["applicability"], "safe");
}

#[test]
fn normalized_toolchain_diagnostics_validate_with_toolchain_profiles() {
    let schema = Path::new(env!("CARGO_MANIFEST_DIR")).join("precono-schema/profiles");
    let dir = TempDir::new("toolchain-profiles");
    let cases = [
        ("rustc", "RUSTC_UNUSED_IMPORT"),
        ("clippy", "CLIPPY_TWO_UNUSED_IMPORTS"),
        ("gcc", "GCC_W_UNUSED_VARIABLE"),
        ("clang", "CLANG_W_UNUSED_VARIABLE"),
        ("eslint", "ESLINT_NO_UNUSED_VARS"),
        ("ruff", "RUFF_F401"),
        ("mypy", "MYPY_RETURN_VALUE"),
        ("pyright", "PYRIGHT_REPORTUNKNOWNVARIABLETYPE"),
        ("go_vet", "GO_VET_PRINTF"),
    ];
    for (source, code_value) in cases {
        let profile = schema.join(format!("{source}.json"));
        let payload = json!({
            "schema_version": "0.3.0",
            "diagnostics": [{
                "schema_version": "0.3.0",
                "severity": "warning",
                "code": code_value,
                "message": "representative diagnostic",
                "source": source
            }]
        });
        let diagnostic_path = dir.write(&format!("{source}.json"), &payload.to_string());
        let output = run_strs_in(
            dir.path(),
            &[
                "validate",
                "--profile",
                &path_str(&profile),
                "--strict",
                &path_str(&diagnostic_path),
            ],
        );
        assert_eq!(
            code(&output),
            0,
            "{source}: stdout={} stderr={}",
            stdout(&output),
            stderr(&output)
        );
    }
}

#[test]
fn run_gcc_and_clang_text_stderr_fallback() {
    let dir = TempDir::new("run-compiler-text");
    let fixture = dir.write(
        "clang.txt",
        "src/widget.c:2:9: warning: unused variable 'unused' [-Wunused-variable]\n    2 |     int unused = 0;\n      |         ^~~~~~\nsrc/widget.c:2:9: note: initialize the variable 'unused' to silence this warning\n1 warning generated.\n",
    );
    let command = fixture_stderr_command(&fixture);
    let mut args = vec![
        "run".to_string(),
        "--preset".to_string(),
        "clang".to_string(),
        "--".to_string(),
    ];
    args.extend(command);
    let output = run_in(dir.path(), &args);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let payload: Value = serde_json::from_str(&stdout(&output)).unwrap();
    let diagnostic = &payload["diagnostics"][0];
    assert_eq!(diagnostic["source"], "clang");
    assert_eq!(diagnostic["code"], "CLANG_W_UNUSED_VARIABLE");
    assert_eq!(diagnostic["severity"], "warning");
    assert_eq!(diagnostic["location"]["artifact"], "src/widget.c");
    assert_eq!(diagnostic["location"]["range"]["start"]["line"], 2);
    assert_eq!(diagnostic["location"]["range"]["start"]["column"], 9);
    assert_eq!(diagnostic["metadata"]["raw_rule_id"], "-Wunused-variable");
    assert_eq!(
        diagnostic["notes"][0],
        "initialize the variable 'unused' to silence this warning"
    );

    let empty = dir.write("empty.txt", "");
    let command = fixture_stderr_command(&empty);
    let mut args = vec![
        "run".to_string(),
        "--preset".to_string(),
        "gcc".to_string(),
        "--".to_string(),
    ];
    args.extend(command);
    let output = run_in(dir.path(), &args);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let payload: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(payload["diagnostics"].as_array().unwrap().len(), 0);
}

#[test]
fn baseline_diff_precedes_changed_file_filtering() {
    let dir = TempDir::new("baseline-changed");
    let initial = diagnostics_payload(vec![
        sample_diagnostic("ACME_OLD_A", "error", Some("src/a.rs")),
        sample_diagnostic("ACME_OLD_B", "warning", Some("src/b.rs")),
    ]);
    let initial_path = dir.write("initial.json", &initial.to_string());
    let baseline = dir.join("baseline.json");
    let output = run_strs_in(
        dir.path(),
        &[
            "collect",
            "--merge",
            "--baseline",
            &path_str(&baseline),
            "--update-baseline",
            &path_str(&baseline),
            &path_str(&initial_path),
        ],
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));

    let after = diagnostics_payload(vec![
        sample_diagnostic("ACME_OLD_A", "error", Some("src/a.rs")),
        sample_diagnostic("ACME_OLD_B", "warning", Some("src/b.rs")),
        sample_diagnostic("ACME_NEW", "error", Some("src/changed.rs")),
    ]);
    let after_path = dir.write("after.json", &after.to_string());
    let changed = dir.write("changed.txt", "src/changed.rs\n");
    let diff_out = dir.join("diff.json");
    let output = run_strs_in(
        dir.path(),
        &[
            "collect",
            "--merge",
            "--baseline",
            &path_str(&baseline),
            "--changed-files",
            &path_str(&changed),
            "--diff-out",
            &path_str(&diff_out),
            &path_str(&after_path),
        ],
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let payload: Value = serde_json::from_str(&stdout(&output)).unwrap();
    let diagnostics = payload["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0]["code"], "ACME_NEW");
    let diff: Value = serde_json::from_str(&fs::read_to_string(&diff_out).unwrap()).unwrap();
    assert_eq!(diff["new"].as_array().unwrap().len(), 1);
    assert_eq!(diff["unchanged"].as_array().unwrap().len(), 2);
    assert_eq!(diff["resolved"].as_array().unwrap().len(), 0);
}

#[test]
fn run_preset_relativizes_absolute_artifacts_inside_check_cwd() {
    let dir = TempDir::new("run-relative-artifacts");
    let source = dir.write("abs.py", "import os\n");
    let fixture = dir.write(
        "ruff-abs.json",
        &json!([{
            "code": "F401",
            "message": "`os` imported but unused",
            "filename": path_str(&source),
            "location": {"row": 1, "column": 8},
            "end_location": {"row": 1, "column": 10},
            "severity": "error",
            "fix": {
                "applicability": "safe",
                "message": "Remove unused import",
                "edits": [{
                    "content": "",
                    "location": {"row": 1, "column": 1},
                    "end_location": {"row": 2, "column": 1}
                }]
            }
        }])
        .to_string(),
    );
    let command = fixture_command(&fixture, 0);
    let mut args = vec![
        "run".to_string(),
        "--preset".to_string(),
        "ruff".to_string(),
        "--".to_string(),
    ];
    args.extend(command);
    let output = run_in(dir.path(), &args);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let payload: Value = serde_json::from_str(&stdout(&output)).unwrap();
    let diagnostic = &payload["diagnostics"][0];
    assert_eq!(diagnostic["location"]["artifact"], "abs.py");
    assert_eq!(
        diagnostic["fix"]["edits"][0]["location"]["artifact"],
        "abs.py"
    );
    assert!(diagnostic["fix"]["edits"][0]["location"]["range"]["start"]["offset"].is_number());
}

#[test]
fn run_scrubs_secret_environment_variables() {
    #[cfg(not(windows))]
    let command = vec![
        "sh".to_string(),
        "-c".to_string(),
        "printf 'src/a.c:1:1: warning: token=%s [-Wtoken]\\n' \"${GITHUB_TOKEN:-missing}\" >&2"
            .to_string(),
    ];
    #[cfg(windows)]
    let command = vec![
        "powershell".to_string(),
        "-NoProfile".to_string(),
        "-Command".to_string(),
        "[Console]::Error.WriteLine('src/a.c:1:1: warning: token=' + $env:GITHUB_TOKEN + ' [-Wtoken]')".to_string(),
    ];
    let dir = TempDir::new("run-env-scrub");
    let mut args = vec![
        "run".to_string(),
        "--preset".to_string(),
        "clang".to_string(),
        "--".to_string(),
    ];
    args.extend(command);
    let output = Command::new(bin())
        .current_dir(dir.path())
        .env("GITHUB_TOKEN", "super-secret-token")
        .args(&args)
        .output()
        .expect("run precono");
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let payload: Value = serde_json::from_str(&stdout(&output)).unwrap();
    let message = payload["diagnostics"][0]["message"].as_str().unwrap();
    assert!(!message.contains("super-secret-token"), "{message}");
    assert!(message.contains("token="), "{message}");
}

#[test]
fn fix_verify_fails_on_new_regressions() {
    let dir = TempDir::new("fix-verify-new");
    let artifact = dir.write("a.txt", "foo\n");
    let before = dir.write(
        "before.json",
        &diagnostics_payload(vec![json!({
            "code": "ACME_FIX",
            "severity": "warning",
            "message": "replace foo",
            "source": "acme",
            "location": {"artifact": "a.txt"},
            "fix": {
                "applicability": "safe",
                "edits": [{
                    "location": {
                        "artifact": "a.txt",
                        "range": {"start": {"offset": 0}, "end": {"offset": 3}}
                    },
                    "replacement": "bar"
                }]
            }
        })])
        .to_string(),
    );
    let after = dir.write(
        "after.json",
        &diagnostics_payload(vec![sample_diagnostic(
            "ACME_REGRESSION",
            "error",
            Some("a.txt"),
        )])
        .to_string(),
    );
    let config = dir.write(
        "config.json",
        &json!({
            "checks": {
                "lint": {
                    "preset": "sarif",
                    "command": [bin(), "report", "--format", "sarif", &path_str(&after)]
                }
            }
        })
        .to_string(),
    );
    let output = run_strs_in(
        dir.path(),
        &[
            "fix",
            "--in-place",
            "--verify",
            "lint",
            "--config",
            &path_str(&config),
            &path_str(&before),
            "a.txt",
        ],
    );
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    let result: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(result["verification"]["remaining"], 0);
    assert_eq!(result["verification"]["new"], 1);
    assert_eq!(result["verification"]["resolved"], 1);
    assert_eq!(fs::read_to_string(&artifact).unwrap(), "bar\n");
}

#[cfg(unix)]
#[test]
fn repair_command_applies_safe_fixes_in_rounds() {
    let dir = TempDir::new("repair-rounds");
    let artifact = dir.join("a.txt");
    fs::write(&artifact, "foo\n").unwrap();
    let script = dir.join("check.sh");
    fs::write(
        &script,
        "#!/bin/sh\nif grep -q foo a.txt 2>/dev/null; then\n  printf '%s' '[{\"code\":\"F001\",\"message\":\"replace foo\",\"filename\":\"a.txt\",\"location\":{\"row\":1,\"column\":1},\"end_location\":{\"row\":1,\"column\":4},\"severity\":\"error\",\"fix\":{\"applicability\":\"safe\",\"message\":\"replace foo with bar\",\"edits\":[{\"content\":\"bar\",\"location\":{\"row\":1,\"column\":1},\"end_location\":{\"row\":1,\"column\":4}}]}}]'\nelse\n  printf '[]'\nfi\n",
    )
    .unwrap();
    let precono_dir = dir.join(".precono");
    fs::create_dir_all(&precono_dir).unwrap();
    fs::write(
        precono_dir.join("config.json"),
        json!({
            "checks": {
                "lint": {
                    "preset": "ruff",
                    "command": ["sh", path_str(&script)]
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let output = run_strs_in(dir.path(), &["repair", "--check", "lint"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let result: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(result["applied"], 1);
    assert_eq!(result["resolved"], 1);
    assert_eq!(result["remaining"], 0);
    assert_eq!(result["new"], 0);
    assert_eq!(result["rounds"], 1);
    assert_eq!(fs::read_to_string(&artifact).unwrap(), "bar\n");
}

#[test]
fn run_configured_custom_json_and_regex_adapters() {
    let dir = TempDir::new("run-custom-adapters");
    let json_path = dir.write(
        "tool.json",
        r#"{"results":[{"rule":"X1","msg":"bad thing","level":"error","path":"src/a.py","line":3,"col":4,"end_line":3,"end_col":9,"notes":["fix it"]}]}"#,
    );
    let text_path = dir.write(
        "tool.txt",
        "src/b.c:5:2: warning: RX001: careful [-Wcareful]\n",
    );
    let json_command = fixture_command(&json_path, 0);
    let regex_command = fixture_command(&text_path, 0);
    let config = dir.write(
        "config.json",
        &json!({
            "checks": {
                "json-tool": {
                    "preset": "custom",
                    "command": json_command,
                    "adapter": {
                        "format": "json",
                        "items": "results",
                        "source": "myjson",
                        "fields": {
                            "code": "rule",
                            "message": "msg",
                            "severity": "level",
                            "file": "path",
                            "line": "line",
                            "column": "col",
                            "end_line": "end_line",
                            "end_column": "end_col",
                            "notes": "notes"
                        }
                    }
                },
                "regex-tool": {
                    "preset": "custom",
                    "command": regex_command,
                    "adapter": {
                        "format": "regex",
                        "source": "myregex",
                        "code_prefix": "RX",
                        "pattern": "^(?P<file>[^:]+):(?P<line>[0-9]+):(?P<column>[0-9]+): (?P<severity>[a-z]+): (?P<code>[A-Z0-9_]+): (?P<message>.*)$"
                    }
                }
            }
        })
        .to_string(),
    );
    let output = run_strs_in(
        dir.path(),
        &["run", "--all-checks", "--config", &path_str(&config)],
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let payload: Value = serde_json::from_str(&stdout(&output)).unwrap();
    let diagnostics = payload["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 2);
    let json_diag = diagnostics
        .iter()
        .find(|item| item["source"] == "myjson")
        .unwrap();
    assert_eq!(json_diag["code"], "MYJSON_X1");
    assert_eq!(json_diag["severity"], "error");
    assert_eq!(json_diag["message"], "bad thing");
    assert_eq!(json_diag["location"]["artifact"], "src/a.py");
    assert_eq!(json_diag["location"]["range"]["start"]["line"], 3);
    assert_eq!(json_diag["location"]["range"]["start"]["column"], 4);
    assert_eq!(json_diag["location"]["range"]["end"]["column"], 9);
    assert_eq!(json_diag["notes"][0], "fix it");
    let regex_diag = diagnostics
        .iter()
        .find(|item| item["source"] == "myregex")
        .unwrap();
    assert_eq!(regex_diag["code"], "RX_RX001");
    assert_eq!(regex_diag["severity"], "warning");
    assert_eq!(regex_diag["message"], "careful [-Wcareful]");
    assert_eq!(regex_diag["location"]["artifact"], "src/b.c");
    assert_eq!(regex_diag["location"]["range"]["start"]["line"], 5);
    assert_eq!(regex_diag["location"]["range"]["start"]["column"], 2);

    let bad_config = dir.write(
        "bad-config.json",
        &json!({
            "checks": {
                "bad": {"preset": "custom", "command": ["sh", "-c", "true"]}
            }
        })
        .to_string(),
    );
    let output = run_strs_in(
        dir.path(),
        &["run", "--all-checks", "--config", &path_str(&bad_config)],
    );
    assert_eq!(code(&output), 2);
    assert!(stderr(&output).contains("adapter"));
}
