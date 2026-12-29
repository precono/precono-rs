//! `preconod` — a thin, model-aware local aggregator for Precono JSONL
//! streams.
//!
//! Reads JSONL stream envelopes from stdin, `--input FILE...` or a Unix
//! socket (`--listen PATH`), optionally validates diagnostics against
//! profiles, deduplicates repeated diagnostics/log events, and routes the
//! messages to one or more sinks:
//!
//! `text://`, `jsonl://`, `sarif://`, `otlp://` with target `stdout`,
//! `stderr` or a file path (default `text://stdout`).

#[path = "../cli_support.rs"]
mod cli_support;

use cli_support::{
    format_violation, load_profiles, parse_sink, read_file, SinkFormat, SinkSpec, SinkTarget,
    EXIT_OK, EXIT_USAGE,
};
use precono::{
    canonical_json, content_key, to_otlp, to_sarif, validate_with_registry_strict, Diagnostic,
    Diagnostics, Message, StreamEnvelope, ValidationError,
};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};

fn usage() -> String {
    "Usage: preconod [options]

Reads JSONL stream envelopes from stdin, --input FILE... or --listen SOCKET.

Options:
  --input FILE       Read JSONL stream envelopes from FILE (repeatable)
  --listen SOCKET    Listen on a Unix domain socket (Unix only)
  --profile FILE     Profile fragment JSON file (repeatable)
  --registry FILE    Profile-registry JSON file (repeatable)
  --strict-errors    Exit 1 when registry validation reports violations
  --dedupe           Drop repeated diagnostics/log events and report counts
  --sink URI         Output sink: text://, jsonl://, sarif:// or otlp:// with
                     target stdout, stderr or a file path (repeatable;
                     default text://stdout)
  -h, --help         Show this help
"
    .to_string()
}

struct Options {
    inputs: Vec<String>,
    listen: Option<String>,
    profile_paths: Vec<String>,
    registry_paths: Vec<String>,
    strict_errors: bool,
    dedupe: bool,
    sinks: Vec<SinkSpec>,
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
        strict_errors: false,
        dedupe: false,
        sinks: Vec::new(),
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
            "--sink" => {
                let uri = take_value(args, &mut index, "--sink")?;
                let spec = parse_sink(&uri)
                    .map_err(|message| (EXIT_USAGE, format!("preconod: {message}")))?;
                options.sinks.push(spec);
            }
            "--strict-errors" => options.strict_errors = true,
            "--dedupe" => options.dedupe = true,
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
}

impl SinkState {
    fn open(spec: SinkSpec) -> Result<Self, String> {
        let file = match &spec.target {
            SinkTarget::File(path) => Some(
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
            SinkFormat::Sarif | SinkFormat::Otlp => {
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
            SinkFormat::Otlp => {
                let payload = diagnostics_payload(&self.diagnostics);
                let value = to_otlp(&payload);
                let mut text = serde_json::to_string(&value).expect("otlp serializes");
                text.push('\n');
                self.write_target(text.as_bytes(), true);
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

struct Aggregator {
    profiles: Vec<Value>,
    strict_errors: bool,
    dedupe: bool,
    sinks: Vec<SinkState>,
    seen: BTreeSet<String>,
    kept: u64,
    dropped: u64,
    registry_violations: bool,
    input_errors: u64,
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

    fn process_line(&mut self, line: &str, source: &str) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return;
        }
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
        if self.dedupe {
            if let Some(key) = dedupe_key(&envelope.message) {
                if !self.seen.insert(key) {
                    self.dropped += 1;
                    return;
                }
            }
        }
        self.kept += 1;
        for sink in &mut self.sinks {
            sink.emit(&envelope.message);
        }
    }

    fn flush(&mut self) {
        for sink in &mut self.sinks {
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

    fn exit_code(&self) -> i32 {
        if self.input_errors > 0 {
            return 1;
        }
        if self.strict_errors && self.registry_violations {
            return 1;
        }
        EXIT_OK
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

    let mut sinks = Vec::new();
    for spec in options.sinks {
        match SinkState::open(spec) {
            Ok(sink) => sinks.push(sink),
            Err(message) => {
                eprintln!("preconod: {message}");
                return EXIT_USAGE;
            }
        }
    }

    let mut aggregator = Aggregator {
        profiles: loaded.profiles,
        strict_errors: options.strict_errors,
        dedupe: options.dedupe,
        sinks,
        seen: BTreeSet::new(),
        kept: 0,
        dropped: 0,
        registry_violations: false,
        input_errors,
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
