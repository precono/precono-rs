#![forbid(unsafe_code)]

//! `preconod` — a thin, model-aware local aggregator for Precono JSONL
//! streams.
//!
//! Reads JSONL stream envelopes from stdin, `--input FILE...` or a Unix
//! socket (`--listen PATH`), optionally validates diagnostics against
//! profiles, deduplicates repeated diagnostics/log events, evaluates a
//! `--policy` document (filtering, escalation, suppression, sampling,
//! routing and budget) and routes the messages to one or more sinks:
//!
//! `text://`, `jsonl://`, `sarif://`, `otlp://` with target `stdout`,
//! `stderr` or a file path (default `text://stdout`), or an OTLP/HTTP
//! receiver at `otlp-http://HOST:PORT[/path]` (JSON) or
//! `otlp-proto://HOST:PORT[/path]` (protobuf).

#[path = "../cli_support.rs"]
mod cli_support;

use cli_support::{
    format_violation, load_profiles, parse_route_sink, parse_sink, read_file, SinkFormat, SinkSpec,
    SinkTarget, EXIT_OK, EXIT_USAGE,
};
use precono::datetime::now_utc_rfc3339;
use precono::{
    apply_classification_boundary_value, canonical_json, content_key, evaluate_policy,
    otlp_protobuf, parse_policy, to_agent_context, to_checkstyle, to_codeclimate,
    to_github_annotations, to_junit, to_otlp, to_sarif, validate_with_registry_strict,
    Classification, Diagnostic, Diagnostics, Message, Policy, RedactionMode, Severity,
    StreamEnvelope, ValidationError,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

fn usage() -> String {
    "Usage: preconod [options]

Reads JSONL stream envelopes from stdin, --input FILE... or --listen SOCKET.

Options:
  --input FILE       Read JSONL stream envelopes from FILE (repeatable)
  --listen SOCKET    Listen on a Unix domain socket (Unix only)
  --profile FILE     Profile fragment JSON file (repeatable)
  --registry FILE    Profile-registry JSON file (repeatable)
  --policy FILE      Policy JSON file: filter, escalation, suppression,
                     sampling, routing and budget (invalid files exit 2;
                     re-read automatically when the file changes)
  --dry-run          Evaluate policy and count decisions without writing sinks
  --explain          Print one policy decision line per message on stderr
  --metrics-json FILE
                     Write a final JSON metrics summary to FILE
  --strict-errors    Exit 1 when registry validation reports violations
  --dedupe           Drop repeated diagnostics/log events and report counts
  --max-classification LEVEL
                     Boundary clearance for sinks without a per-sink override
  --redaction-mode MODE
                     redact (default) or drop content above a sink clearance
  --sink-clearance URI=LEVEL
                     Set a per-sink maximum classification (repeatable)
  --http-retries N   Retries for OTLP HTTP/protobuf delivery (default: 2)
  --http-retry-delay-ms N  Delay between retries in ms (default: 200)
  --http-header NAME=VALUE  Extra HTTP header for OTLP HTTP sinks (repeatable)
  --sink URI         Output sink: text://, jsonl://, sarif://, otlp://,
                     agent://, github-annotations://, junit://, checkstyle://
                     or codeclimate:// with target stdout, stderr or a file path,
                     otlp-http://HOST:PORT[/path] (OTLP/HTTP JSON, default
                     /v1/logs) or otlp-proto://HOST:PORT[/path] (OTLP/HTTP
                     protobuf) (repeatable; default text://stdout)
  -h, --help         Show this help
"
    .to_string()
}

struct Options {
    inputs: Vec<String>,
    listen: Option<String>,
    profile_paths: Vec<String>,
    registry_paths: Vec<String>,
    policy_path: Option<String>,
    strict_errors: bool,
    dedupe: bool,
    dry_run: bool,
    explain: bool,
    metrics_path: Option<String>,
    sinks: Vec<SinkSpec>,
    max_classification: Option<Classification>,
    redaction_mode: RedactionMode,
    sink_clearances: BTreeMap<String, Classification>,
    http_retries: u32,
    http_retry_delay_ms: u64,
    http_headers: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default)]
struct HttpDelivery {
    retries: u32,
    retry_delay_ms: u64,
    headers: Vec<(String, String)>,
}

fn take_value(args: &[String], index: &mut usize, name: &str) -> Result<String, (i32, String)> {
    *index += 1;
    args.get(*index)
        .cloned()
        .ok_or_else(|| (EXIT_USAGE, format!("preconod: {name} requires a value")))
}

fn parse_args(args: &[String]) -> Result<Option<Options>, (i32, String)> {
    let mut options = Options {
        inputs: Vec::new(),
        listen: None,
        profile_paths: Vec::new(),
        registry_paths: Vec::new(),
        policy_path: None,
        strict_errors: false,
        dedupe: false,
        dry_run: false,
        explain: false,
        metrics_path: None,
        sinks: Vec::new(),
        max_classification: None,
        redaction_mode: RedactionMode::Redact,
        sink_clearances: BTreeMap::new(),
        http_retries: 2,
        http_retry_delay_ms: 200,
        http_headers: Vec::new(),
    };
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        match flag {
            "--input" => options
                .inputs
                .push(take_value(args, &mut index, "--input")?),
            "--listen" => options.listen = Some(take_value(args, &mut index, "--listen")?),
            "--profile" => options
                .profile_paths
                .push(take_value(args, &mut index, "--profile")?),
            "--registry" => {
                options
                    .registry_paths
                    .push(take_value(args, &mut index, "--registry")?)
            }
            "--policy" => options.policy_path = Some(take_value(args, &mut index, "--policy")?),
            "--sink" => {
                let uri = take_value(args, &mut index, "--sink")?;
                let spec = parse_sink(&uri)
                    .map_err(|message| (EXIT_USAGE, format!("preconod: {message}")))?;
                options.sinks.push(spec);
            }
            "--strict-errors" => options.strict_errors = true,
            "--dedupe" => options.dedupe = true,
            "--dry-run" => options.dry_run = true,
            "--explain" => options.explain = true,
            "--max-classification" => {
                let value = take_value(args, &mut index, "--max-classification")?;
                options.max_classification = Some(
                    value
                        .parse::<Classification>()
                        .map_err(|message| (EXIT_USAGE, format!("preconod: {message}")))?,
                );
            }
            "--redaction-mode" => {
                let value = take_value(args, &mut index, "--redaction-mode")?;
                options.redaction_mode = value
                    .parse::<RedactionMode>()
                    .map_err(|message| (EXIT_USAGE, format!("preconod: {message}")))?;
            }
            "--sink-clearance" => {
                let value = take_value(args, &mut index, "--sink-clearance")?;
                let Some((uri, level)) = value.split_once('=') else {
                    return Err((
                        EXIT_USAGE,
                        "preconod: --sink-clearance requires URI=LEVEL".to_string(),
                    ));
                };
                let level = level
                    .parse::<Classification>()
                    .map_err(|message| (EXIT_USAGE, format!("preconod: {message}")))?;
                options.sink_clearances.insert(uri.to_string(), level);
            }
            "--http-retries" => {
                let value = take_value(args, &mut index, "--http-retries")?;
                options.http_retries = value.parse::<u32>().map_err(|_| {
                    (
                        EXIT_USAGE,
                        "preconod: --http-retries must be a non-negative integer".to_string(),
                    )
                })?;
            }
            "--http-retry-delay-ms" => {
                let value = take_value(args, &mut index, "--http-retry-delay-ms")?;
                options.http_retry_delay_ms = value.parse::<u64>().map_err(|_| {
                    (
                        EXIT_USAGE,
                        "preconod: --http-retry-delay-ms must be a non-negative integer"
                            .to_string(),
                    )
                })?;
            }
            "--http-header" => {
                let value = take_value(args, &mut index, "--http-header")?;
                let Some((name, header_value)) = value.split_once('=') else {
                    return Err((
                        EXIT_USAGE,
                        "preconod: --http-header requires NAME=VALUE".to_string(),
                    ));
                };
                let valid_name = !name.is_empty()
                    && name.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
                    });
                if !valid_name || header_value.contains('\r') || header_value.contains('\n') {
                    return Err((
                        EXIT_USAGE,
                        "preconod: invalid --http-header name or value".to_string(),
                    ));
                }
                options
                    .http_headers
                    .push((name.to_string(), header_value.to_string()));
            }
            "--metrics-json" => {
                options.metrics_path = Some(take_value(args, &mut index, "--metrics-json")?)
            }
            "-h" | "--help" => {
                print!("{}", usage());
                return Ok(None);
            }
            other => {
                return Err((
                    EXIT_USAGE,
                    format!("preconod: unknown option: {other}\n{}", usage()),
                ));
            }
        }
        index += 1;
    }
    if options.sinks.is_empty() {
        options
            .sinks
            .push(parse_sink("text://stdout").expect("default sink URI is valid"));
    }
    Ok(Some(options))
}

struct SinkState {
    spec: SinkSpec,
    text: String,
    written: usize,
    diagnostics: Vec<Diagnostic>,
    file: Option<File>,
    failed: bool,
    http: HttpDelivery,
}

impl SinkState {
    fn open(spec: SinkSpec, dry_run: bool, http: HttpDelivery) -> Result<Self, String> {
        let file = match &spec.target {
            SinkTarget::File(path) if !dry_run => Some(
                File::create(path)
                    .map_err(|error| format!("cannot open sink file {path}: {error}"))?,
            ),
            _ => None,
        };
        Ok(Self {
            spec,
            text: String::new(),
            written: 0,
            diagnostics: Vec::new(),
            file,
            failed: false,
            http,
        })
    }

    fn write_target(&mut self, bytes: &[u8], rewrite: bool) {
        match &self.spec.target {
            SinkTarget::Stdout => {
                let mut stdout = std::io::stdout().lock();
                let _ = stdout.write_all(bytes);
                let _ = stdout.flush();
            }
            SinkTarget::Stderr => {
                let mut stderr = std::io::stderr().lock();
                let _ = stderr.write_all(bytes);
                let _ = stderr.flush();
            }
            SinkTarget::File(_) => {
                if let Some(file) = &mut self.file {
                    if rewrite {
                        let _ = file.set_len(0);
                        let _ = file.seek(SeekFrom::Start(0));
                    }
                    let _ = file.write_all(bytes);
                    let _ = file.flush();
                }
            }
            SinkTarget::Http { authority, path } => {
                let content_type = if self.spec.format == SinkFormat::OtlpProto {
                    "application/x-protobuf"
                } else {
                    "application/json"
                };
                if let Err(error) = post_otlp_http(authority, path, bytes, content_type, &self.http)
                {
                    eprintln!("preconod: {error}");
                    self.failed = true;
                }
            }
        }
    }

    fn emit(&mut self, message: &Message) {
        match self.spec.format {
            SinkFormat::Text => {
                for line in text_lines(message) {
                    self.text.push_str(&line);
                    self.text.push('\n');
                }
            }
            SinkFormat::Jsonl => {
                self.text.push_str(&canonical_json(&message.to_value()));
                self.text.push('\n');
            }
            SinkFormat::Sarif
            | SinkFormat::Otlp
            | SinkFormat::OtlpHttp
            | SinkFormat::OtlpProto
            | SinkFormat::Agent
            | SinkFormat::GithubAnnotations
            | SinkFormat::Junit
            | SinkFormat::Checkstyle
            | SinkFormat::Codeclimate => {
                self.diagnostics.extend(message_diagnostics(message));
            }
        }
    }

    fn flush(&mut self) {
        match self.spec.format {
            SinkFormat::Text | SinkFormat::Jsonl => {
                if self.text.len() > self.written {
                    let delta = self.text.as_bytes()[self.written..].to_vec();
                    self.write_target(&delta, false);
                    self.written = self.text.len();
                }
            }
            SinkFormat::Sarif => {
                let payload = diagnostics_payload(&self.diagnostics);
                let value = to_sarif(&payload);
                let mut text = serde_json::to_string(&value).expect("sarif serializes");
                text.push('\n');
                self.write_target(text.as_bytes(), true);
            }
            SinkFormat::Otlp | SinkFormat::OtlpHttp => {
                let payload = diagnostics_payload(&self.diagnostics);
                let value = to_otlp(&payload);
                let mut text = serde_json::to_string(&value).expect("otlp serializes");
                text.push('\n');
                self.write_target(text.as_bytes(), true);
            }
            SinkFormat::OtlpProto => {
                let payload = diagnostics_payload(&self.diagnostics);
                let body = otlp_protobuf(&payload);
                self.write_target(&body, true);
            }
            SinkFormat::Agent
            | SinkFormat::GithubAnnotations
            | SinkFormat::Junit
            | SinkFormat::Checkstyle
            | SinkFormat::Codeclimate => {
                let values: Vec<Value> = self
                    .diagnostics
                    .iter()
                    .map(|diagnostic| diagnostic.to_value())
                    .collect();
                let text = match self.spec.format {
                    SinkFormat::Agent => to_agent_context(&values, None),
                    SinkFormat::GithubAnnotations => to_github_annotations(&values),
                    SinkFormat::Junit => to_junit(&values),
                    SinkFormat::Checkstyle => to_checkstyle(&values),
                    SinkFormat::Codeclimate => to_codeclimate(&values),
                    _ => unreachable!("handled sink format"),
                };
                self.write_target(text.as_bytes(), true);
            }
        }
    }
}

fn post_otlp_http_once(
    authority: &str,
    path: &str,
    body: &[u8],
    content_type: &str,
    headers: &[(String, String)],
) -> Result<(), (String, bool)> {
    let address = authority
        .to_socket_addrs()
        .map_err(|error| (format!("cannot resolve {authority}: {error}"), true))?
        .next()
        .ok_or_else(|| (format!("cannot resolve {authority}"), true))?;
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(5))
        .map_err(|error| (format!("cannot connect to {authority}: {error}"), true))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut head = format!(
        "POST {path} HTTP/1.1\r\nHost: {authority}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream
        .write_all(head.as_bytes())
        .map_err(|error| (format!("cannot write to {authority}: {error}"), true))?;
    stream
        .write_all(body)
        .map_err(|error| (format!("cannot write to {authority}: {error}"), true))?;
    let _ = stream.flush();
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let status = response
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| (format!("invalid HTTP response from {authority}"), true))?;
    if (200..300).contains(&status) {
        Ok(())
    } else {
        let retryable = status == 429 || (500..600).contains(&status);
        Err((
            format!("OTLP/HTTP endpoint {authority}{path} returned HTTP {status}"),
            retryable,
        ))
    }
}

fn post_otlp_http(
    authority: &str,
    path: &str,
    body: &[u8],
    content_type: &str,
    delivery: &HttpDelivery,
) -> Result<(), String> {
    let mut attempt = 0u32;
    loop {
        match post_otlp_http_once(authority, path, body, content_type, &delivery.headers) {
            Ok(()) => return Ok(()),
            Err((message, retryable)) => {
                if !retryable || attempt >= delivery.retries {
                    return Err(message);
                }
                attempt += 1;
                if delivery.retry_delay_ms > 0 {
                    std::thread::sleep(Duration::from_millis(delivery.retry_delay_ms));
                }
            }
        }
    }
}

fn diagnostics_payload(diagnostics: &[Diagnostic]) -> Diagnostics {
    Diagnostics {
        schema_version: precono::SCHEMA_VERSION.to_string(),
        diagnostics: diagnostics.to_vec(),
        provenance: None,
        jsonld_context: None,
        jsonld_type: None,
        jsonld_id: None,
        unmapped: Default::default(),
    }
}

fn text_lines(message: &Message) -> Vec<String> {
    match message {
        Message::Diagnostic(diagnostic) => vec![format!(
            "{} {}: {}",
            diagnostic.severity, diagnostic.code, diagnostic.message
        )],
        Message::LogEvent(event) => vec![format!(
            "{} {}: {}",
            event.level,
            event.channel,
            event.message.clone().unwrap_or_default()
        )],
        Message::Channel(channel) => {
            vec![format!("channel {} ({})", channel.name, channel.level)]
        }
        Message::Diagnostics(payload) => payload
            .diagnostics
            .iter()
            .map(|diagnostic| {
                format!(
                    "{} {}: {}",
                    diagnostic.severity, diagnostic.code, diagnostic.message
                )
            })
            .collect(),
    }
}

fn message_diagnostics(message: &Message) -> Vec<Diagnostic> {
    match message {
        Message::Diagnostic(diagnostic) => vec![diagnostic.clone()],
        Message::Diagnostics(payload) => payload.diagnostics.clone(),
        _ => Vec::new(),
    }
}

fn dedupe_key(message: &Message) -> Option<String> {
    match message {
        Message::Diagnostic(diagnostic) => Some(content_key(diagnostic, None)),
        Message::LogEvent(event) => Some(canonical_json(&event.to_value())),
        _ => None,
    }
}

enum BoundaryOutcome {
    Unchanged,
    Redacted(Box<Message>),
    Dropped,
}

struct Aggregator {
    profiles: Vec<Value>,
    strict_errors: bool,
    dedupe: bool,
    sinks: Vec<SinkState>,
    policy: Option<Policy>,
    policy_path: Option<String>,
    policy_last_text: Option<String>,
    policy_sinks: Vec<(String, SinkState)>,
    policy_emitted: u64,
    policy_dropped: u64,
    policy_reasons: BTreeMap<String, u64>,
    seen: BTreeSet<String>,
    kept: u64,
    dropped: u64,
    received: u64,
    registry_violations: bool,
    input_errors: u64,
    dry_run: bool,
    explain: bool,
    max_classification: Option<Classification>,
    redaction_mode: RedactionMode,
    sink_clearances: BTreeMap<String, Classification>,
    classification_redacted: u64,
    classification_dropped: u64,
    http_delivery: HttpDelivery,
}

impl Aggregator {
    fn report_violations(&mut self, violations: Vec<ValidationError>, prefix: &str) {
        for violation in violations {
            self.registry_violations = true;
            let pointer = if violation.pointer.is_empty() {
                prefix.to_string()
            } else {
                format!("{prefix}{}", violation.pointer)
            };
            let mut line = format!("preconod: {pointer} [{}]", violation.keyword);
            if let Some(message) = &violation.message {
                line.push(' ');
                line.push_str(message);
            }
            eprintln!("{line}");
        }
    }

    fn validate_message(&mut self, message: &Message) {
        if self.profiles.is_empty() {
            return;
        }
        let value = message.to_value();
        match precono::stream_envelope::detect_message_target(&value) {
            Some("diagnostic") => {
                // Registry validation is always strict here: violations are
                // reported on stderr, and `--strict-errors` decides whether
                // they fail the run.
                let violations =
                    validate_with_registry_strict("diagnostic", &value, &self.profiles);
                self.report_violations(violations, "/message");
            }
            Some("diagnostics") => {
                if let Some(items) = value.get("diagnostics").and_then(Value::as_array) {
                    for (index, item) in items.iter().enumerate() {
                        let violations =
                            validate_with_registry_strict("diagnostic", item, &self.profiles);
                        self.report_violations(
                            violations,
                            &format!("/message/diagnostics/{index}"),
                        );
                    }
                }
            }
            _ => {}
        }
    }

    fn sync_policy_sinks(&mut self) {
        let mut wanted: Vec<String> = Vec::new();
        if let Some(policy) = &self.policy {
            if let Some(routing) = &policy.routing {
                for rule in &routing.rules {
                    if !wanted.contains(&rule.sink) {
                        wanted.push(rule.sink.clone());
                    }
                }
            }
        }
        self.policy_sinks.retain(|(uri, _)| wanted.contains(uri));
        for uri in wanted {
            if self
                .policy_sinks
                .iter()
                .any(|(existing, _)| existing == &uri)
            {
                continue;
            }
            let http_delivery = self.http_delivery.clone();
            match parse_route_sink(&uri)
                .and_then(|spec| SinkState::open(spec, self.dry_run, http_delivery))
            {
                Ok(state) => self.policy_sinks.push((uri, state)),
                Err(message) => eprintln!("preconod: {message}"),
            }
        }
    }

    fn maybe_reload_policy(&mut self) {
        let Some(path) = self.policy_path.clone() else {
            return;
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        if self.policy_last_text.as_deref() == Some(text.as_str()) {
            return;
        }
        self.policy_last_text = Some(text.clone());
        let parsed = match serde_json::from_str::<Value>(&text) {
            Ok(value) => parse_policy(&value),
            Err(error) => {
                eprintln!("preconod: policy: reload failed for {path}: invalid JSON: {error}");
                return;
            }
        };
        match parsed {
            Ok(policy) => {
                self.policy = Some(policy);
                self.sync_policy_sinks();
                eprintln!("preconod: policy: reloaded {path}");
            }
            Err(errors) => {
                eprintln!("preconod: policy: reload failed for {path}: {errors}");
            }
        }
    }

    fn process_line(&mut self, line: &str, source: &str) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return;
        }
        self.received += 1;
        self.maybe_reload_policy();
        let value: Value = match serde_json::from_str(trimmed) {
            Ok(value) => value,
            Err(error) => {
                eprintln!("preconod: {source}: invalid JSON: {error}");
                self.input_errors += 1;
                return;
            }
        };
        let envelope = match StreamEnvelope::from_value(&value) {
            Ok(envelope) => envelope,
            Err(errors) => {
                eprintln!("preconod: {source}: {errors}");
                self.input_errors += 1;
                return;
            }
        };
        self.validate_message(&envelope.message);
        let mut message = envelope.message.clone();
        let mut routed_sinks: Option<Vec<String>> = None;
        if let Some(policy) = self.policy.clone() {
            let now = envelope.timestamp.clone().unwrap_or_else(now_utc_rfc3339);
            let decision = evaluate_policy(&policy, &message.to_value(), &now);
            let label = message_label(&message);
            if let Some(severity) = decision.severity.as_deref() {
                message = apply_escalated_severity(message, severity);
            }
            if !decision.emit {
                let reason = decision
                    .reason
                    .clone()
                    .unwrap_or_else(|| "dropped".to_string());
                *self.policy_reasons.entry(reason.clone()).or_insert(0) += 1;
                self.policy_dropped += 1;
                if self.explain {
                    eprintln!("preconod: explain: {label} drop reason={reason}");
                }
                return;
            }
            if let Some(max) = policy.budget {
                if self.policy_emitted >= max {
                    *self.policy_reasons.entry("budget".to_string()).or_insert(0) += 1;
                    self.policy_dropped += 1;
                    if self.explain {
                        eprintln!("preconod: explain: {label} drop reason=budget");
                    }
                    return;
                }
            }
            self.policy_emitted += 1;
            if self.explain {
                let sinks = if decision.sinks.is_empty() {
                    "-".to_string()
                } else {
                    decision.sinks.join(",")
                };
                let reason = decision.reason.clone().unwrap_or_else(|| "-".to_string());
                let severity = decision.severity.clone().unwrap_or_else(|| "-".to_string());
                eprintln!(
                    "preconod: explain: {label} emit reason={reason} sinks={sinks} severity={severity}"
                );
            }
            if !decision.sinks.is_empty() {
                routed_sinks = Some(decision.sinks);
            }
        }
        if self.dedupe {
            if let Some(key) = dedupe_key(&message) {
                if !self.seen.insert(key) {
                    self.dropped += 1;
                    return;
                }
            }
        }
        self.kept += 1;
        let boundary_active = self.max_classification.is_some() || !self.sink_clearances.is_empty();
        if boundary_active {
            let mut outcomes: Vec<(bool, usize, BoundaryOutcome)> = Vec::new();
            if let Some(uris) = &routed_sinks {
                for (index, (uri, sink)) in self.policy_sinks.iter().enumerate() {
                    if uris.iter().any(|wanted| wanted == uri) {
                        let clearance = self.sink_clearance(uri, &sink.spec.uri);
                        let outcome = self.boundary_outcome(&message, clearance);
                        outcomes.push((true, index, outcome));
                    }
                }
            } else {
                for (index, sink) in self.sinks.iter().enumerate() {
                    let clearance = self.sink_clearance(&sink.spec.uri, &sink.spec.uri);
                    let outcome = self.boundary_outcome(&message, clearance);
                    outcomes.push((false, index, outcome));
                }
            }
            if self.dry_run {
                for (_, _, outcome) in outcomes {
                    match outcome {
                        BoundaryOutcome::Unchanged => {}
                        BoundaryOutcome::Redacted(_) => self.classification_redacted += 1,
                        BoundaryOutcome::Dropped => self.classification_dropped += 1,
                    }
                }
                return;
            }
            for (policy, index, outcome) in outcomes {
                match outcome {
                    BoundaryOutcome::Unchanged => {
                        if policy {
                            self.policy_sinks[index].1.emit(&message);
                        } else {
                            self.sinks[index].emit(&message);
                        }
                    }
                    BoundaryOutcome::Redacted(redacted) => {
                        self.classification_redacted += 1;
                        if policy {
                            self.policy_sinks[index].1.emit(&redacted);
                        } else {
                            self.sinks[index].emit(&redacted);
                        }
                    }
                    BoundaryOutcome::Dropped => {
                        self.classification_dropped += 1;
                    }
                }
            }
            return;
        }
        if self.dry_run {
            return;
        }
        if let Some(uris) = routed_sinks {
            for (uri, sink) in &mut self.policy_sinks {
                if uris.iter().any(|wanted| wanted == uri) {
                    sink.emit(&message);
                }
            }
        } else {
            for sink in &mut self.sinks {
                sink.emit(&message);
            }
        }
    }

    fn sink_clearance(&self, raw_uri: &str, spec_uri: &str) -> Option<Classification> {
        self.sink_clearances
            .get(raw_uri)
            .or_else(|| self.sink_clearances.get(spec_uri))
            .copied()
            .or(self.max_classification)
    }

    fn boundary_outcome(
        &self,
        message: &Message,
        clearance: Option<Classification>,
    ) -> BoundaryOutcome {
        let Some(max) = clearance else {
            return BoundaryOutcome::Unchanged;
        };
        let original = message.to_value();
        match apply_classification_boundary_value(
            &original,
            &self.profiles,
            max,
            self.redaction_mode,
        ) {
            None => BoundaryOutcome::Dropped,
            Some(value) if value == original => BoundaryOutcome::Unchanged,
            Some(value) => match Message::from_value(&value) {
                Ok(redacted) => BoundaryOutcome::Redacted(Box::new(redacted)),
                Err(_) => BoundaryOutcome::Dropped,
            },
        }
    }

    fn flush(&mut self) {
        for sink in &mut self.sinks {
            sink.flush();
        }
        for (_, sink) in &mut self.policy_sinks {
            sink.flush();
        }
    }

    fn report_dedupe(&self) {
        if self.dedupe {
            eprintln!(
                "preconod: dedupe: {} kept, {} dropped",
                self.kept, self.dropped
            );
        }
    }

    fn report_policy(&self) {
        if self.policy.is_some() {
            let details: Vec<String> = self
                .policy_reasons
                .iter()
                .map(|(reason, count)| format!("{reason}={count}"))
                .collect();
            let suffix = if details.is_empty() {
                String::new()
            } else {
                format!(" ({})", details.join(", "))
            };
            eprintln!(
                "preconod: policy: {} emitted, {} dropped{}",
                self.policy_emitted, self.policy_dropped, suffix
            );
        }
    }

    fn report_classification(&self) {
        if self.max_classification.is_some() || !self.sink_clearances.is_empty() {
            eprintln!(
                "preconod: classification: {} redacted, {} dropped",
                self.classification_redacted, self.classification_dropped
            );
        }
    }

    fn metrics_value(&self) -> Value {
        let sink_errors = self
            .sinks
            .iter()
            .chain(self.policy_sinks.iter().map(|(_, sink)| sink))
            .filter(|sink| sink.failed)
            .count();
        serde_json::json!({
            "received": self.received,
            "emitted": self.kept,
            "dropped": self.policy_dropped + self.dropped,
            "by_reason": self.policy_reasons,
            "input_errors": self.input_errors,
            "sink_errors": sink_errors,
            "redacted": self.classification_redacted,
            "classification_dropped": self.classification_dropped
        })
    }

    fn write_metrics(&self, path: &str) -> Result<(), String> {
        let mut text = canonical_json(&self.metrics_value());
        text.push('\n');
        std::fs::write(path, text).map_err(|error| format!("cannot write metrics {path}: {error}"))
    }

    fn exit_code(&self) -> i32 {
        if self.input_errors > 0 {
            return 1;
        }
        if self.sinks.iter().any(|sink| sink.failed)
            || self.policy_sinks.iter().any(|(_, sink)| sink.failed)
        {
            return 1;
        }
        if self.strict_errors && self.registry_violations {
            return 1;
        }
        EXIT_OK
    }
}

fn message_label(message: &Message) -> String {
    match message {
        Message::Diagnostic(diagnostic) => diagnostic.code.clone(),
        Message::Channel(channel) => channel.name.clone(),
        Message::LogEvent(event) => event.channel.clone(),
        Message::Diagnostics(_) => "diagnostics".to_string(),
    }
}

fn apply_escalated_severity(message: Message, severity: &str) -> Message {
    let Ok(severity) = serde_json::from_value::<Severity>(Value::String(severity.to_string()))
    else {
        return message;
    };
    match message {
        Message::Diagnostic(mut diagnostic) => {
            diagnostic.severity = severity;
            Message::Diagnostic(diagnostic)
        }
        other => other,
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = run(&args);
    std::process::exit(code);
}

fn run(args: &[String]) -> i32 {
    let options = match parse_args(args) {
        Ok(Some(options)) => options,
        Ok(None) => return EXIT_OK,
        Err((code, message)) => {
            eprintln!("{message}");
            return code;
        }
    };

    let mut paths = options.profile_paths.clone();
    paths.extend(options.registry_paths.clone());
    let loaded = match load_profiles(&paths) {
        Ok(loaded) => loaded,
        Err(message) => {
            eprintln!("preconod: {message}");
            return EXIT_USAGE;
        }
    };
    let mut input_errors: u64 = 0;
    for message in &loaded.json_errors {
        eprintln!("{message}");
        input_errors += 1;
    }
    for (path, violation) in &loaded.violations {
        eprintln!("{}", format_violation(path, violation));
    }

    let http_delivery = HttpDelivery {
        retries: options.http_retries,
        retry_delay_ms: options.http_retry_delay_ms,
        headers: options.http_headers.clone(),
    };
    let mut sinks = Vec::new();
    for spec in options.sinks {
        match SinkState::open(spec, options.dry_run, http_delivery.clone()) {
            Ok(sink) => sinks.push(sink),
            Err(message) => {
                eprintln!("preconod: {message}");
                return EXIT_USAGE;
            }
        }
    }

    let mut initial_policy_text: Option<String> = None;
    let policy = match &options.policy_path {
        Some(path) => {
            let text = match read_file(path) {
                Ok(text) => text,
                Err(message) => {
                    eprintln!("preconod: {message}");
                    return EXIT_USAGE;
                }
            };
            initial_policy_text = Some(text.clone());
            let value: Value = match serde_json::from_str(&text) {
                Ok(value) => value,
                Err(error) => {
                    eprintln!("preconod: {path}: invalid JSON: {error}");
                    return EXIT_USAGE;
                }
            };
            match parse_policy(&value) {
                Ok(policy) => Some(policy),
                Err(errors) => {
                    for violation in errors.violations() {
                        eprintln!(
                            "preconod: {path}: {} [{}]",
                            if violation.pointer.is_empty() {
                                "/"
                            } else {
                                violation.pointer.as_str()
                            },
                            violation.keyword
                        );
                    }
                    return EXIT_USAGE;
                }
            }
        }
        None => None,
    };

    let mut policy_sinks: Vec<(String, SinkState)> = Vec::new();
    if let Some(policy) = &policy {
        if let Some(routing) = &policy.routing {
            for rule in &routing.rules {
                if policy_sinks.iter().any(|(uri, _)| uri == &rule.sink) {
                    continue;
                }
                let spec = match parse_route_sink(&rule.sink) {
                    Ok(spec) => spec,
                    Err(message) => {
                        eprintln!("preconod: {message}");
                        return EXIT_USAGE;
                    }
                };
                match SinkState::open(spec, options.dry_run, http_delivery.clone()) {
                    Ok(state) => policy_sinks.push((rule.sink.clone(), state)),
                    Err(message) => {
                        eprintln!("preconod: {message}");
                        return EXIT_USAGE;
                    }
                }
            }
        }
    }

    let mut aggregator = Aggregator {
        profiles: loaded.profiles,
        strict_errors: options.strict_errors,
        dedupe: options.dedupe,
        sinks,
        policy,
        policy_path: options.policy_path.clone(),
        policy_last_text: initial_policy_text,
        policy_sinks,
        policy_emitted: 0,
        policy_dropped: 0,
        policy_reasons: BTreeMap::new(),
        seen: BTreeSet::new(),
        kept: 0,
        dropped: 0,
        received: 0,
        registry_violations: false,
        input_errors,
        dry_run: options.dry_run,
        explain: options.explain,
        max_classification: options.max_classification,
        redaction_mode: options.redaction_mode,
        sink_clearances: options.sink_clearances,
        classification_redacted: 0,
        classification_dropped: 0,
        http_delivery,
    };

    if let Some(socket) = &options.listen {
        return run_listen(&mut aggregator, socket);
    }

    if options.inputs.is_empty() {
        let mut text = String::new();
        if let Err(error) = std::io::stdin().read_to_string(&mut text) {
            eprintln!("preconod: cannot read stdin: {error}");
            return EXIT_USAGE;
        }
        for line in text.lines() {
            aggregator.process_line(line, "stdin");
        }
    } else {
        for path in &options.inputs {
            let text = match read_file(path) {
                Ok(text) => text,
                Err(message) => {
                    eprintln!("preconod: {message}");
                    return EXIT_USAGE;
                }
            };
            for line in text.lines() {
                aggregator.process_line(line, path);
            }
        }
    }
    aggregator.flush();
    aggregator.report_dedupe();
    aggregator.report_policy();
    aggregator.report_classification();
    if let Some(path) = &options.metrics_path {
        if let Err(message) = aggregator.write_metrics(path) {
            eprintln!("preconod: {message}");
            return EXIT_USAGE;
        }
    }
    aggregator.exit_code()
}

#[cfg(unix)]
fn run_listen(aggregator: &mut Aggregator, socket: &str) -> i32 {
    use std::io::BufRead;
    use std::os::unix::net::UnixListener;
    let listener = match UnixListener::bind(socket) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("preconod: cannot listen on {socket}: {error}");
            return EXIT_USAGE;
        }
    };
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let mut reader = std::io::BufReader::new(stream);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) => break,
                        Ok(_) => aggregator.process_line(&line, socket),
                        Err(error) => {
                            eprintln!("preconod: read error on {socket}: {error}");
                            aggregator.input_errors += 1;
                            break;
                        }
                    }
                }
                aggregator.flush();
                aggregator.report_dedupe();
                aggregator.report_policy();
                aggregator.report_classification();
            }
            Err(error) => {
                eprintln!("preconod: accept failed on {socket}: {error}");
                aggregator.input_errors += 1;
            }
        }
    }
    aggregator.exit_code()
}

#[cfg(not(unix))]
fn run_listen(_aggregator: &mut Aggregator, _socket: &str) -> i32 {
    eprintln!("preconod: --listen is only supported on Unix");
    EXIT_USAGE
}
