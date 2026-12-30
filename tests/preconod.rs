//! Integration tests for the `preconod` aggregator binary.

mod common;

use common::{path_str, suite_profiles, TempDir};
use precono::{encode_stream, to_otlp, to_sarif};
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::process::{Command, Output, Stdio};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_preconod")
}

fn run_with_stdin(args: &[String], input: &str) -> Output {
    let mut child = Command::new(bin())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn preconod");
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input.as_bytes()).expect("write stdin");
    }
    child.wait_with_output().expect("wait preconod")
}

fn run_strs(args: &[&str], input: &str) -> Output {
    let owned: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    run_with_stdin(&owned, input)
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

fn diagnostic(code_value: &str, severity: &str, message: &str, source: &str) -> Value {
    json!({
        "code": code_value,
        "severity": severity,
        "message": message,
        "source": source
    })
}

fn encode(messages: &[Value]) -> String {
    encode_stream(
        messages,
        None,
        Some("corr-1"),
        Some("2026-12-29T02:00:00Z"),
        0,
    )
    .expect("encode stream")
}

#[test]
fn stdin_default_text_sink() {
    let input = encode(&[
        diagnostic("ACME_PARSE_ERROR", "error", "Unexpected token", "acme"),
        json!({
            "timestamp": "2026-12-29T02:00:00Z",
            "channel": "acme.compile",
            "level": "info",
            "message": "Compiling"
        }),
    ]);
    let output = run_with_stdin(&[], &input);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "error ACME_PARSE_ERROR: Unexpected token\ninfo acme.compile: Compiling\n"
    );
    assert_eq!(stderr(&output), "");
}

#[test]
fn input_files_and_jsonl_sarif_otlp_sinks() {
    let dir = TempDir::new("preconod-sinks");
    let first = [
        diagnostic("ACME_PARSE_ERROR", "error", "Unexpected token", "acme"),
        diagnostic("ACME_NOTICE", "info", "No range here", "acme"),
    ];
    let second = [diagnostic("ACME_WARN", "warning", "Careful", "acme")];
    let first_path = dir.write("first.jsonl", &encode(&first));
    let second_path = dir.write("second.jsonl", &encode(&second));

    let jsonl_out = dir.join("out.jsonl");
    let sarif_out = dir.join("out.sarif.json");
    let otlp_out = dir.join("out.otlp.json");

    let args: Vec<String> = vec![
        "--input".into(),
        path_str(&first_path),
        "--input".into(),
        path_str(&second_path),
        "--sink".into(),
        format!("jsonl://{}", path_str(&jsonl_out)),
        "--sink".into(),
        format!("sarif://{}", path_str(&sarif_out)),
        "--sink".into(),
        format!("otlp://{}", path_str(&otlp_out)),
        "--sink".into(),
        "text://stderr".into(),
    ];
    let output = run_with_stdin(&args, "");
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output), "");

    // text://stderr got one line per message in input order.
    assert_eq!(
        stderr(&output),
        "error ACME_PARSE_ERROR: Unexpected token\ninfo ACME_NOTICE: No range here\nwarning ACME_WARN: Careful\n"
    );

    // jsonl:// got one canonical JSON message per line.
    let jsonl_text = fs::read_to_string(&jsonl_out).expect("jsonl output");
    let lines: Vec<&str> = jsonl_text.lines().collect();
    assert_eq!(lines.len(), 3);
    let mut expected_values: Vec<Value> = Vec::new();
    for message in first.iter().chain(second.iter()) {
        let diagnostic = precono::Diagnostic::from_value(message).expect("diagnostic");
        expected_values.push(diagnostic.to_value());
    }
    for (line, expected) in lines.iter().zip(expected_values.iter()) {
        let parsed: Value = serde_json::from_str(line).expect("line JSON");
        assert_eq!(&parsed, expected);
        assert_eq!(*line, precono::canonical_json(expected));
    }

    // sarif:// and otlp:// match the projections of the collected diagnostics.
    let payload = json!({"diagnostics": expected_values});
    let sarif: Value = serde_json::from_str(&fs::read_to_string(&sarif_out).expect("sarif output"))
        .expect("sarif JSON");
    assert_eq!(sarif, to_sarif(&payload));
    let otlp: Value = serde_json::from_str(&fs::read_to_string(&otlp_out).expect("otlp output"))
        .expect("otlp JSON");
    assert_eq!(otlp, to_otlp(&payload));
}

#[test]
fn dedupe_drops_repeated_diagnostics_and_log_events() {
    let log_event = json!({
        "timestamp": "2026-12-29T02:00:00Z",
        "channel": "acme.compile",
        "level": "info",
        "message": "Compiling"
    });
    let input = encode(&[
        diagnostic("ACME_PARSE_ERROR", "error", "First copy", "acme"),
        diagnostic(
            "ACME_PARSE_ERROR",
            "error",
            "Same code, no location",
            "acme",
        ),
        diagnostic("ACME_NOTICE", "info", "Unique", "acme"),
        log_event.clone(),
        log_event,
    ]);
    let output = run_strs(&["--dedupe", "--sink", "jsonl://stdout"], &input);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let out = stdout(&output);
    let out_lines: Vec<Value> = out
        .lines()
        .map(|line| serde_json::from_str(line).expect("jsonl line"))
        .collect();
    assert_eq!(out_lines.len(), 3);
    assert_eq!(out_lines[0]["message"], "First copy");
    assert_eq!(out_lines[1]["code"], "ACME_NOTICE");
    assert_eq!(out_lines[2]["channel"], "acme.compile");
    assert!(
        stderr(&output).contains("preconod: dedupe: 3 kept, 2 dropped"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn profile_registry_validation_and_strict_errors() {
    let profiles = suite_profiles();
    let dir = TempDir::new("preconod-registry");
    let lifecycle_path = dir.write("lifecycle.json", &profiles["lifecycle"].to_string());

    let unknown = encode(&[diagnostic(
        "LIFECYCLE_OTHER",
        "warning",
        "Unknown",
        "lifecycle",
    )]);
    let base_args: Vec<String> = vec![
        "--profile".into(),
        path_str(&lifecycle_path),
        "--input".into(),
        path_str(&dir.write("unknown.jsonl", &unknown)),
    ];

    // Without --strict-errors violations are reported but the exit code is 0.
    let output = run_with_stdin(&base_args, "");
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("/message/code [unknown_code]"),
        "{}",
        stderr(&output)
    );
    assert_eq!(
        stdout(&output),
        "warning LIFECYCLE_OTHER: Unknown\n",
        "message is still forwarded"
    );

    let mut strict_args = base_args.clone();
    strict_args.push("--strict-errors".into());
    let output = run_with_stdin(&strict_args, "");
    assert_eq!(code(&output), 1);
    assert!(stderr(&output).contains("/message/code [unknown_code]"));

    // --registry accepts a registry object with a profiles map.
    let registry_path = dir.write(
        "registry.json",
        &json!({"profiles": {"lifecycle": profiles["lifecycle"]}}).to_string(),
    );
    let registry_args: Vec<String> = vec![
        "--registry".into(),
        path_str(&registry_path),
        "--input".into(),
        path_str(&dir.write("unknown-registry.jsonl", &unknown)),
        "--strict-errors".into(),
    ];
    let output = run_with_stdin(&registry_args, "");
    assert_eq!(code(&output), 1);
    assert!(stderr(&output).contains("/message/code [unknown_code]"));

    let deprecated = encode(&[diagnostic("LIFECYCLE_OLD", "warning", "Old", "lifecycle")]);
    let deprecated_path = dir.write("deprecated.jsonl", &deprecated);
    let output = run_with_stdin(
        &[
            "--profile".into(),
            path_str(&lifecycle_path),
            "--input".into(),
            path_str(&deprecated_path),
            "--strict-errors".into(),
        ],
        "",
    );
    assert_eq!(code(&output), 1);
    assert!(stderr(&output).contains("/message/code [deprecated_code]"));

    let alias = encode(&[diagnostic(
        "LIFECYCLE_LEGACY",
        "warning",
        "Alias",
        "lifecycle",
    )]);
    let alias_path = dir.write("alias.jsonl", &alias);
    let output = run_with_stdin(
        &[
            "--profile".into(),
            path_str(&lifecycle_path),
            "--input".into(),
            path_str(&alias_path),
            "--strict-errors".into(),
        ],
        "",
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(stderr(&output), "");
}

#[test]
fn invalid_input_lines_are_reported() {
    let valid = encode(&[diagnostic("ACME_PARSE_ERROR", "error", "m", "acme")]);
    let input = format!("{valid}{{not json}}\n");
    let output = run_with_stdin(&[], &input);
    assert_eq!(code(&output), 1);
    assert_eq!(stdout(&output), "error ACME_PARSE_ERROR: m\n");
    assert!(
        stderr(&output).contains("invalid JSON"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn usage_errors_and_help() {
    let output = run_strs(&["--sink", "bogus://stdout"], "");
    assert_eq!(code(&output), 2);
    assert!(
        stderr(&output).contains("unknown sink scheme"),
        "{}",
        stderr(&output)
    );

    let output = run_strs(&["--nope"], "");
    assert_eq!(code(&output), 2);
    assert!(stderr(&output).contains("unknown option"));

    let output = run_strs(&["--input"], "");
    assert_eq!(code(&output), 2);
    assert!(stderr(&output).contains("--input requires a value"));

    let output = run_strs(&["--help"], "");
    assert_eq!(code(&output), 0);
    assert!(stdout(&output).contains("Usage: preconod"));
}

#[cfg(unix)]
#[test]
fn listen_on_unix_socket() {
    use common::wait_until;
    use std::os::unix::net::UnixStream;

    // A short directory and socket name keep the Unix socket path under the
    // platform's sun_path limit.
    let dir = TempDir::new("pl");
    let socket = dir.join("s");
    let out_path = dir.join("out.jsonl");
    let input = encode(&[diagnostic(
        "ACME_PARSE_ERROR",
        "error",
        "Unexpected token",
        "acme",
    )]);

    let mut child = Command::new(bin())
        .args([
            "--listen",
            &path_str(&socket),
            "--sink",
            &format!("jsonl://{}", path_str(&out_path)),
            "--sink",
            "text://stderr",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn preconod --listen");

    if !wait_until(5000, || socket.exists()) {
        let _ = child.kill();
        let _ = child.wait();
        panic!("socket did not appear");
    }

    let mut stream = UnixStream::connect(&socket).expect("connect to preconod");
    stream.write_all(input.as_bytes()).expect("write envelope");
    stream
        .shutdown(std::net::Shutdown::Write)
        .expect("shutdown write");

    let written = wait_until(5000, || {
        fs::read_to_string(&out_path)
            .map(|text| !text.trim().is_empty())
            .unwrap_or(false)
    });
    let _ = child.kill();
    let output = child.wait_with_output().expect("wait preconod");
    assert!(
        written,
        "output not written; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let content = fs::read_to_string(&out_path).expect("jsonl output");
    let line = content.lines().next().expect("jsonl line");
    let parsed: Value = serde_json::from_str(line).expect("line JSON");
    assert_eq!(parsed["code"], "ACME_PARSE_ERROR");
    assert_eq!(parsed["schema_version"], "0.3.0");
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("error ACME_PARSE_ERROR: Unexpected token"),
        "text://stderr did not receive the message"
    );
}

#[test]
fn policy_filters_escalates_and_budgets_messages() {
    let dir = TempDir::new("preconod-policy");
    let policy = dir.write(
        "policy.json",
        &json!({
            "schema_version": "0.3.0",
            "filter": "acme=warn",
            "escalations": [{"selector": "ACME_WARN", "severity": "error"}],
            "budget": {"max": 1}
        })
        .to_string(),
    );
    let input = encode(&[
        diagnostic("ACME_INFO", "info", "filtered out", "acme"),
        diagnostic("ACME_WARN", "warning", "first kept", "acme"),
        diagnostic("ACME_ERROR", "error", "budget dropped", "acme"),
    ]);
    let output = run_strs(&["--policy", &path_str(&policy)], &input);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output), "error ACME_WARN: first kept\n");
    let err = stderr(&output);
    assert!(
        err.contains("preconod: policy: 1 emitted, 2 dropped"),
        "{err}"
    );
    assert!(err.contains("filter=1"), "{err}");
    assert!(err.contains("budget=1"), "{err}");
}

#[test]
fn policy_routes_to_named_sinks() {
    let dir = TempDir::new("preconod-policy-routes");
    let policy = dir.write(
        "policy.json",
        &json!({
            "schema_version": "0.3.0",
            "routing": "ACME_TEXT=>text://stdout,ACME_JSON=>jsonl://stdout"
        })
        .to_string(),
    );
    let input = encode(&[
        diagnostic("ACME_TEXT", "error", "text route", "acme"),
        diagnostic("ACME_JSON", "error", "json route", "acme"),
    ]);
    let output = run_strs(&["--policy", &path_str(&policy)], &input);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let out = stdout(&output);
    assert!(out.contains("error ACME_TEXT: text route\n"), "{out}");
    let json_line = out
        .lines()
        .find(|line| line.starts_with('{'))
        .unwrap_or_else(|| panic!("missing jsonl line in {out}"));
    let parsed: Value = serde_json::from_str(json_line).expect("jsonl message");
    assert_eq!(parsed["code"], "ACME_JSON");
}

#[test]
fn invalid_policy_file_exits_usage() {
    let dir = TempDir::new("preconod-policy-bad");
    let policy = dir.write(
        "policy.json",
        &json!({"schema_version": "0.3.0", "sampling": {"rate": 2}}).to_string(),
    );
    let output = run_strs(&["--policy", &path_str(&policy)], "");
    assert_eq!(code(&output), 2);
    assert!(
        stderr(&output).contains("/sampling/rate [maximum]"),
        "{}",
        stderr(&output)
    );
}

fn serve_one_otlp(status: &'static str) -> (String, std::thread::JoinHandle<String>) {
    use std::io::Read;
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut data = Vec::new();
        let mut buf = [0u8; 4096];
        let mut content_length: usize = 0;
        let mut header_end: Option<usize> = None;
        loop {
            let n = stream.read(&mut buf).expect("read");
            if n == 0 {
                break;
            }
            data.extend_from_slice(&buf[..n]);
            if header_end.is_none() {
                if let Some(pos) = data.windows(4).position(|window| window == b"\r\n\r\n") {
                    header_end = Some(pos + 4);
                    let headers = String::from_utf8_lossy(&data[..pos]);
                    for line in headers.lines() {
                        if let Some((name, value)) = line.split_once(':') {
                            if name.eq_ignore_ascii_case("content-length") {
                                content_length = value.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                }
            }
            if let Some(end) = header_end {
                if data.len() >= end + content_length {
                    break;
                }
            }
        }
        stream
            .write_all(
                format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .expect("respond");
        String::from_utf8_lossy(&data).into_owned()
    });
    (format!("otlp-http://{addr}/v1/logs"), handle)
}

#[test]
fn otlp_http_sink_posts_otlp_json() {
    let (uri, handle) = serve_one_otlp("200 OK");
    let input = encode(&[diagnostic(
        "ACME_PARSE_ERROR",
        "error",
        "Unexpected token",
        "acme",
    )]);
    let output = run_strs(&["--sink", &uri], &input);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let request = handle.join().expect("server thread");
    assert!(
        request.starts_with("POST /v1/logs HTTP/1.1\r\n"),
        "{request}"
    );
    assert!(
        request
            .to_ascii_lowercase()
            .contains("content-type: application/json"),
        "{request}"
    );
    let body = request.split("\r\n\r\n").nth(1).expect("body");
    let parsed: Value = serde_json::from_str(body.trim()).expect("OTLP JSON body");
    let record = &parsed["resourceLogs"][0]["scopeLogs"][0]["logRecords"][0];
    assert_eq!(record["body"]["stringValue"], "Unexpected token");
}

#[test]
fn otlp_http_sink_reports_http_errors() {
    let (uri, handle) = serve_one_otlp("500 Internal Server Error");
    let input = encode(&[diagnostic("ACME_PARSE_ERROR", "error", "m", "acme")]);
    let output = run_strs(&["--sink", &uri, "--http-retries", "0"], &input);
    let _ = handle.join();
    assert_eq!(code(&output), 1);
    assert!(stderr(&output).contains("HTTP 500"), "{}", stderr(&output));
}

#[test]
fn dry_run_evaluates_without_writing_sinks() {
    let dir = TempDir::new("preconod-dry-run");
    let policy = dir.write(
        "policy.json",
        &json!({"schema_version": "0.3.0", "filter": "acme=warn"}).to_string(),
    );
    let out_path = dir.join("out.txt");
    let input = encode(&[
        diagnostic("ACME_INFO", "info", "filtered", "acme"),
        diagnostic("ACME_WARN", "warning", "kept", "acme"),
    ]);
    let args = [
        "--dry-run",
        "--policy",
        &path_str(&policy),
        "--sink",
        &format!("text://{}", path_str(&out_path)),
    ];
    let output = run_strs(&args, &input);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output), "");
    assert!(!out_path.exists(), "dry-run must not create sink files");
    let err = stderr(&output);
    assert!(
        err.contains("preconod: policy: 1 emitted, 1 dropped"),
        "{err}"
    );
}

#[test]
fn explain_prints_policy_decisions() {
    let dir = TempDir::new("preconod-explain");
    let policy = dir.write(
        "policy.json",
        &json!({
            "schema_version": "0.3.0",
            "filter": "acme=warn",
            "escalations": [{"selector": "ACME_WARN", "severity": "error"}]
        })
        .to_string(),
    );
    let input = encode(&[
        diagnostic("ACME_INFO", "info", "filtered", "acme"),
        diagnostic("ACME_WARN", "warning", "kept", "acme"),
    ]);
    let output = run_strs(&["--explain", "--policy", &path_str(&policy)], &input);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let err = stderr(&output);
    assert!(
        err.contains("preconod: explain: ACME_INFO drop reason=filter"),
        "{err}"
    );
    assert!(
        err.contains("preconod: explain: ACME_WARN emit reason=- sinks=- severity=error"),
        "{err}"
    );
}

#[test]
fn metrics_json_writes_summary() {
    let dir = TempDir::new("preconod-metrics");
    let policy = dir.write(
        "policy.json",
        &json!({"schema_version": "0.3.0", "filter": "acme=warn", "budget": {"max": 1}})
            .to_string(),
    );
    let metrics = dir.join("metrics.json");
    let input = encode(&[
        diagnostic("ACME_INFO", "info", "filtered", "acme"),
        diagnostic("ACME_WARN", "warning", "kept", "acme"),
        diagnostic("ACME_ERROR", "error", "over budget", "acme"),
    ]);
    let args = [
        "--policy",
        &path_str(&policy),
        "--metrics-json",
        &path_str(&metrics),
    ];
    let output = run_strs(&args, &input);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let value: Value =
        serde_json::from_str(&fs::read_to_string(&metrics).expect("metrics file")).expect("JSON");
    assert_eq!(value["received"], 3);
    assert_eq!(value["emitted"], 1);
    assert_eq!(value["dropped"], 2);
    assert_eq!(value["by_reason"]["filter"], 1);
    assert_eq!(value["by_reason"]["budget"], 1);
    assert_eq!(value["input_errors"], 0);
    assert_eq!(value["sink_errors"], 0);
}

#[cfg(unix)]
#[test]
fn policy_file_reloads_on_change_and_keeps_last_valid_policy() {
    use common::wait_until;
    use std::os::unix::net::UnixStream;

    let dir = TempDir::new("plr");
    let socket = dir.join("s");
    let out_path = dir.join("out.jsonl");
    let policy_path = dir.write(
        "policy.json",
        &json!({"schema_version": "0.3.0", "filter": "acme=warn"}).to_string(),
    );
    let policy_key = path_str(&policy_path);

    let mut child = Command::new(bin())
        .args([
            "--listen",
            &path_str(&socket),
            "--policy",
            &policy_key,
            "--sink",
            &format!("jsonl://{}", path_str(&out_path)),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn preconod --listen");
    if !wait_until(5000, || socket.exists()) {
        let _ = child.kill();
        let _ = child.wait();
        panic!("socket did not appear");
    }
    let line_for = |seq: u64| {
        encode_stream(
            &[diagnostic("ACME_INFO", "info", "hello", "acme")],
            None,
            None,
            Some("2026-12-29T02:00:00Z"),
            seq,
        )
        .expect("encode stream")
    };
    let send = |seq: u64| {
        use std::io::Read;
        let mut stream = UnixStream::connect(&socket).expect("connect to preconod");
        stream
            .write_all(line_for(seq).as_bytes())
            .expect("write envelope");
        stream
            .shutdown(std::net::Shutdown::Write)
            .expect("shutdown write");
        let mut buffer = Vec::new();
        let _ = stream.read_to_end(&mut buffer);
    };

    // Line 1: dropped by the initial filter (acme=warn).
    send(0);
    // Replace the policy with one that does not match acme: line 2 emits.
    fs::write(
        &policy_path,
        json!({"schema_version": "0.3.0", "filter": "other=error"}).to_string(),
    )
    .expect("rewrite policy");
    send(1);
    let one_line = wait_until(5000, || {
        fs::read_to_string(&out_path)
            .map(|text| text.lines().count() == 1)
            .unwrap_or(false)
    });
    assert!(one_line, "reloaded policy did not emit line 2");
    // Invalid policy: reload fails and the last valid policy stays active.
    fs::write(&policy_path, "{not json").expect("write invalid policy");
    send(2);
    let two_lines = wait_until(5000, || {
        fs::read_to_string(&out_path)
            .map(|text| text.lines().count() == 2)
            .unwrap_or(false)
    });
    let _ = child.kill();
    let output = child.wait_with_output().expect("wait preconod");
    assert!(
        two_lines,
        "expected two emitted lines; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let content = fs::read_to_string(&out_path).expect("jsonl output");
    assert_eq!(content.lines().count(), 2, "unexpected output: {content}");
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(err.contains("preconod: policy: reloaded"), "{err}");
    assert!(err.contains("reload failed"), "{err}");
}

fn serve_one_otlp_bytes(status: &'static str) -> (String, std::thread::JoinHandle<Vec<u8>>) {
    use std::io::Read;
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut data = Vec::new();
        let mut buf = [0u8; 4096];
        let mut content_length: usize = 0;
        let mut header_end: Option<usize> = None;
        loop {
            let n = stream.read(&mut buf).expect("read");
            if n == 0 {
                break;
            }
            data.extend_from_slice(&buf[..n]);
            if header_end.is_none() {
                if let Some(pos) = data.windows(4).position(|window| window == b"\r\n\r\n") {
                    header_end = Some(pos + 4);
                    let headers = String::from_utf8_lossy(&data[..pos]);
                    for line in headers.lines() {
                        if let Some((name, value)) = line.split_once(':') {
                            if name.eq_ignore_ascii_case("content-length") {
                                content_length = value.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                }
            }
            if let Some(end) = header_end {
                if data.len() >= end + content_length {
                    break;
                }
            }
        }
        stream
            .write_all(
                format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .expect("respond");
        data
    });
    (format!("otlp-proto://{addr}/v1/logs"), handle)
}

#[test]
fn otlp_proto_sink_posts_protobuf() {
    let (uri, handle) = serve_one_otlp_bytes("200 OK");
    let input = encode(&[diagnostic(
        "ACME_PARSE_ERROR",
        "error",
        "Unexpected token",
        "acme",
    )]);
    let output = run_strs(&["--sink", &uri], &input);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let raw = handle.join().expect("server thread");
    let header_end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("header end")
        + 4;
    let headers = String::from_utf8_lossy(&raw[..header_end]);
    assert!(
        headers.starts_with("POST /v1/logs HTTP/1.1\r\n"),
        "{headers}"
    );
    assert!(
        headers
            .to_ascii_lowercase()
            .contains("content-type: application/x-protobuf"),
        "{headers}"
    );
    let body = &raw[header_end..];
    let contains = |needle: &[u8]| body.windows(needle.len()).any(|window| window == needle);
    assert!(contains(b"Unexpected token"));
    assert!(contains(b"precono.code"));
    assert!(contains(b"https://precono.org/schema/0.3/"));
}

#[test]
fn agent_and_ci_sink_formats() {
    let dir = TempDir::new("preconod-ci-sinks");
    let input = encode(&[
        diagnostic("ACME_PARSE_ERROR", "error", "Unexpected token", "acme"),
        diagnostic("ACME_WARN", "warning", "Careful", "acme"),
    ]);
    let junit = dir.join("out.xml");
    let checkstyle = dir.join("checkstyle.xml");
    let codeclimate = dir.join("cc.json");
    let annotations = dir.join("annotations.txt");
    let agent = dir.join("agent.txt");
    let args: Vec<String> = vec![
        "--sink".into(),
        format!("junit://{}", path_str(&junit)),
        "--sink".into(),
        format!("checkstyle://{}", path_str(&checkstyle)),
        "--sink".into(),
        format!("codeclimate://{}", path_str(&codeclimate)),
        "--sink".into(),
        format!("github-annotations://{}", path_str(&annotations)),
        "--sink".into(),
        format!("agent://{}", path_str(&agent)),
    ];
    let output = run_with_stdin(&args, &input);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(fs::read_to_string(&junit).unwrap().contains("<testsuite"));
    assert!(fs::read_to_string(&checkstyle)
        .unwrap()
        .contains("<checkstyle"));
    assert!(fs::read_to_string(&codeclimate)
        .unwrap()
        .contains("check_name"));
    assert!(fs::read_to_string(&annotations)
        .unwrap()
        .contains("::error"));
    let agent_text = fs::read_to_string(&agent).unwrap();
    assert!(agent_text.contains("ACME_PARSE_ERROR"), "{agent_text}");
}

#[test]
fn classification_redaction_drop_and_per_sink_clearance() {
    let dir = TempDir::new("preconod-redaction");
    let secret = json!({
        "code": "ACME_SECRET",
        "severity": "error",
        "message": "secret text",
        "source": "acme",
        "classification": "secret",
        "metadata": {"acme.record_id": "secret-id"},
        "notes": ["secret note"]
    });
    let public = diagnostic("ACME_PUBLIC", "info", "public text", "acme");
    let input = encode(&[secret, public]);

    let redacted = run_strs(
        &[
            "--max-classification",
            "internal",
            "--sink",
            "jsonl://stdout",
        ],
        &input,
    );
    assert_eq!(code(&redacted), 0, "stderr: {}", stderr(&redacted));
    let lines: Vec<Value> = stdout(&redacted)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["message"], "[redacted]");
    assert!(!stdout(&redacted).contains("secret text"));
    assert!(!stdout(&redacted).contains("secret note"));
    assert_eq!(lines[1]["message"], "public text");

    let metrics = dir.join("metrics.json");
    let dropped = run_strs(
        &[
            "--max-classification",
            "internal",
            "--redaction-mode",
            "drop",
            "--sink",
            "jsonl://stdout",
            "--metrics-json",
            &path_str(&metrics),
        ],
        &input,
    );
    assert_eq!(code(&dropped), 0, "stderr: {}", stderr(&dropped));
    let dropped_stdout = stdout(&dropped);
    let output_lines: Vec<&str> = dropped_stdout.lines().collect();
    assert_eq!(output_lines.len(), 1);
    assert!(!dropped_stdout.contains("ACME_SECRET"));
    let metrics_value: Value =
        serde_json::from_str(&fs::read_to_string(&metrics).unwrap()).unwrap();
    assert_eq!(metrics_value["classification_dropped"], 1);

    let public_out = dir.join("public.jsonl");
    let secret_out = dir.join("secret.jsonl");
    let out1 = format!("jsonl://{}", path_str(&public_out));
    let out2 = format!("jsonl://{}", path_str(&secret_out));
    let clearance = format!("{}=secret", out2);
    let output = run_strs(
        &[
            "--max-classification",
            "public",
            "--sink",
            &out1,
            "--sink",
            &out2,
            "--sink-clearance",
            &clearance,
        ],
        &input,
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(!fs::read_to_string(&public_out)
        .unwrap()
        .contains("secret text"));
    assert!(fs::read_to_string(&secret_out)
        .unwrap()
        .contains("secret text"));
}

#[test]
fn classification_from_profile_extension_and_dry_run_metrics() {
    let dir = TempDir::new("preconod-profile-redaction");
    let profile = dir.write(
        "acme-profile.json",
        &json!({
            "profile": "acme",
            "source": "acme",
            "schema_version": "0.3.0",
            "code_prefixes": ["ACME_"],
            "extensions": {
                "acme.secret_note": {
                    "type": "string",
                    "description": "sensitive note",
                    "applies_to": ["Diagnostic"],
                    "classification": "secret"
                }
            }
        })
        .to_string(),
    );
    let message = json!({
        "code": "ACME_LEAK",
        "severity": "error",
        "message": "visible?",
        "source": "acme",
        "metadata": {"acme.secret_note": "hidden-value"}
    });
    let input = encode(&[message]);
    let output = run_strs(
        &[
            "--profile",
            &path_str(&profile),
            "--max-classification",
            "internal",
            "--sink",
            "jsonl://stdout",
        ],
        &input,
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let value: Value = serde_json::from_str(stdout(&output).trim()).unwrap();
    assert_eq!(value["message"], "[redacted]");
    assert_eq!(value["metadata"], json!({"[redacted]": "[redacted]"}));

    let metrics = dir.join("dry-metrics.json");
    let output = run_strs(
        &[
            "--profile",
            &path_str(&profile),
            "--max-classification",
            "internal",
            "--dry-run",
            "--sink",
            "text://stdout",
            "--metrics-json",
            &path_str(&metrics),
        ],
        &input,
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output), "");
    let metrics_value: Value =
        serde_json::from_str(&fs::read_to_string(&metrics).unwrap()).unwrap();
    assert_eq!(metrics_value["redacted"], 1);
}

#[test]
fn otlp_http_sink_retries_transient_failure_and_sends_headers() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for attempt in 0..2 {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut raw = Vec::new();
            let mut buffer = [0u8; 4096];
            loop {
                let read = stream.read(&mut buffer).expect("read");
                if read == 0 {
                    break;
                }
                raw.extend_from_slice(&buffer[..read]);
                if let Some(index) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&raw[..index]);
                    let length = head
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            if name.eq_ignore_ascii_case("content-length") {
                                value.trim().parse::<usize>().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    while raw.len() < index + 4 + length {
                        let read = stream.read(&mut buffer).expect("read body");
                        if read == 0 {
                            break;
                        }
                        raw.extend_from_slice(&buffer[..read]);
                    }
                    break;
                }
            }
            requests.push(String::from_utf8_lossy(&raw).into_owned());
            let status = if attempt == 0 {
                "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            } else {
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
            };
            stream.write_all(status.as_bytes()).expect("write response");
        }
        tx.send(requests).ok();
    });
    let uri = format!("otlp-http://{addr}/v1/logs");
    let input = encode(&[diagnostic("ACME_PARSE_ERROR", "error", "retry me", "acme")]);
    let output = run_strs(
        &[
            "--sink",
            &uri,
            "--http-retries",
            "2",
            "--http-retry-delay-ms",
            "10",
            "--http-header",
            "Authorization=Bearer test-token",
        ],
        &input,
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let requests = rx.recv().expect("requests");
    server.join().expect("server thread");
    assert_eq!(requests.len(), 2);
    assert!(requests[0].starts_with("POST /v1/logs HTTP/1.1"));
    assert!(
        requests[1].contains("Authorization: Bearer test-token"),
        "{}",
        requests[1]
    );
}
