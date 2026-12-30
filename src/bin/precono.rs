//! `precono` command-line interface.
//!
//! ```text
//! precono validate [--profile FILE]... [--registry FILE]... [--strict] FILE...
//! precono canonicalize FILE
//! precono collect --merge [--profile FILE]... [--registry FILE]... [--strict] [--output FILE] FILE...
//! ```
//!
//! Exit codes: 0 ok, 1 validation/parse error, 2 usage/IO error.

#[path = "../cli_support.rs"]
mod cli_support;

use cli_support::{
    format_violation, load_profiles, parse_documents, parse_json_document, read_file, EXIT_INVALID,
    EXIT_OK, EXIT_USAGE,
};
use precono::ValidationError;
use precono::{
    canonical_json, validate, validate_with_registry, validate_with_registry_strict, Channel,
    Diagnostic, Diagnostics, LogEvent, Message, StreamEnvelope,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = run(&args);
    std::process::exit(code);
}

fn usage() -> String {
    "Usage: precono COMMAND [options]

Commands:
  validate      Validate Precono JSON documents against the schema
  canonicalize  Print RFC 8785 (JCS) canonical JSON of a JSON document
  collect       Collect Diagnostic messages into one Diagnostics payload
  schema        List or print embedded schema, vocabulary and manifest JSON
  version       Show the precono version
  migrate       Migrate a schema 0.1/0.2 document to schema 0.3.0
  fix           Apply machine-applicable fix edits to source files

Options:
  -h, --help     Show this help
  -v, --version  Show the precono version

Run \"precono COMMAND --help\" for command-specific options.
"
    .to_string()
}

fn run(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        None | Some("-h") | Some("--help") => {
            print!("{}", usage());
            EXIT_OK
        }
        Some("-v") | Some("--version") | Some("version") => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            EXIT_OK
        }
        Some("validate") => run_validate(&args[1..]),
        Some("canonicalize") => run_canonicalize(&args[1..]),
        Some("collect") => run_collect(&args[1..]),
        Some("schema") => run_schema(&args[1..]),
        Some("migrate") => run_migrate(&args[1..]),
        Some("fix") => run_fix(&args[1..]),
        Some(other) => {
            eprintln!("precono: unknown command: {other}");
            eprint!("{}", usage());
            EXIT_USAGE
        }
    }
}

fn schema_usage() -> String {
    format!(
        "Usage: precono schema [NAME]

List the embedded schema, vocabulary and manifest target names, or print the
embedded JSON document for NAME to stdout.

Targets: {}
",
        precono::EMBEDDED_SCHEMA_TARGETS.join(", ")
    )
}

fn run_schema(args: &[String]) -> i32 {
    match args {
        [] => {
            for name in precono::EMBEDDED_SCHEMA_TARGETS {
                println!("{name}");
            }
            EXIT_OK
        }
        [arg] if arg.as_str() == "-h" || arg.as_str() == "--help" => {
            print!("{}", schema_usage());
            EXIT_OK
        }
        [name] => match precono::embedded_schema_source(name) {
            Some(source) => {
                print!("{source}");
                if !source.ends_with('\n') {
                    println!();
                }
                EXIT_OK
            }
            None => {
                eprintln!("precono schema: unknown schema target: {name}");
                eprint!("{}", schema_usage());
                EXIT_USAGE
            }
        },
        _ => {
            eprint!("{}", schema_usage());
            EXIT_USAGE
        }
    }
}

fn migrate_usage() -> String {
    "Usage: precono migrate FILE

Migrate a schema 0.1/0.2 JSON document to schema 0.3.0 and print its
canonical JSON to stdout.

Options:
  -h, --help       Show this help
"
    .to_string()
}

fn run_migrate(args: &[String]) -> i32 {
    match args {
        [arg] if arg.as_str() == "-h" || arg.as_str() == "--help" => {
            print!("{}", migrate_usage());
            EXIT_OK
        }
        [path] if !path.starts_with('-') => {
            let text = match read_file(path) {
                Ok(text) => text,
                Err(message) => {
                    eprintln!("precono migrate: {message}");
                    return EXIT_USAGE;
                }
            };
            let document = match parse_json_document(path, &text) {
                Ok(document) => document,
                Err(message) => {
                    eprintln!("{message}");
                    return EXIT_INVALID;
                }
            };
            let migrated = precono::migrate(&document);
            println!("{}", canonical_json(&migrated));
            EXIT_OK
        }
        _ => {
            eprint!("{}", migrate_usage());
            EXIT_USAGE
        }
    }
}

fn fix_usage() -> String {
    "Usage: precono fix [--unsafe] [--in-place] DIAGNOSTICS_FILE ARTIFACT_FILE...

Apply safe machine-applicable fix edits from a Diagnostics payload (or an
array of diagnostics) to the given source files. Prints the canonical JSON
result {\"sources\": ..., \"applied\": n, \"skipped\": n} to stdout.

Options:
  --unsafe         Also apply fixes whose applicability is unsafe
  --in-place       Rewrite changed artifact files in place
  -h, --help       Show this help
"
    .to_string()
}

fn run_fix(args: &[String]) -> i32 {
    let mut unsafe_edits = false;
    let mut in_place = false;
    let mut paths: Vec<String> = Vec::new();
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{}", fix_usage());
                return EXIT_OK;
            }
            "--unsafe" => unsafe_edits = true,
            "--in-place" => in_place = true,
            other if other.starts_with('-') => {
                eprintln!("precono fix: unknown option: {other}");
                eprint!("{}", fix_usage());
                return EXIT_USAGE;
            }
            other => paths.push(other.to_string()),
        }
    }
    if paths.len() < 2 {
        eprint!("{}", fix_usage());
        return EXIT_USAGE;
    }
    let diagnostics_path = &paths[0];
    let diagnostics_text = match read_file(diagnostics_path) {
        Ok(text) => text,
        Err(message) => {
            eprintln!("precono fix: {message}");
            return EXIT_USAGE;
        }
    };
    let diagnostics_document = match parse_json_document(diagnostics_path, &diagnostics_text) {
        Ok(document) => document,
        Err(message) => {
            eprintln!("{message}");
            return EXIT_INVALID;
        }
    };
    let diagnostics = match diagnostics_document {
        Value::Array(items) => items,
        Value::Object(mut object) => match object.remove("diagnostics") {
            Some(Value::Array(items)) => items,
            _ => {
                eprintln!(
                    "precono fix: {diagnostics_path}: expected a Diagnostics payload or an array of diagnostics"
                );
                return EXIT_INVALID;
            }
        },
        _ => {
            eprintln!(
                "precono fix: {diagnostics_path}: expected a Diagnostics payload or an array of diagnostics"
            );
            return EXIT_INVALID;
        }
    };
    let mut sources: BTreeMap<String, String> = BTreeMap::new();
    for path in &paths[1..] {
        match read_file(path) {
            Ok(text) => {
                sources.insert(path.clone(), text);
            }
            Err(message) => {
                eprintln!("precono fix: {message}");
                return EXIT_USAGE;
            }
        }
    }
    let result = precono::apply_fixes(&sources, &diagnostics, unsafe_edits);
    if in_place {
        for (artifact, text) in &result.sources {
            if sources.get(artifact).map(String::as_str) != Some(text.as_str()) {
                if let Err(error) = std::fs::write(artifact, text) {
                    eprintln!("precono fix: cannot write {artifact}: {error}");
                    return EXIT_USAGE;
                }
            }
        }
    }
    let output = serde_json::json!({
        "sources": result.sources,
        "applied": result.applied,
        "skipped": result.skipped
    });
    println!("{}", canonical_json(&output));
    EXIT_OK
}

const ENVELOPE_EXCLUDED_KEYS: [&str; 6] =
    ["diagnostics", "code", "severity", "name", "level", "source"];
const POLICY_KEYS: [&str; 6] = [
    "filter",
    "routing",
    "escalations",
    "suppressions",
    "sampling",
    "budget",
];

fn detect_target(document: &Value) -> Option<&'static str> {
    let object = document.as_object()?;
    if object.get("message").is_some_and(Value::is_object)
        && !ENVELOPE_EXCLUDED_KEYS
            .iter()
            .any(|key| object.contains_key(*key))
    {
        return Some("stream_envelope");
    }
    if object.contains_key("diagnostics") {
        return Some("diagnostics");
    }
    if object.contains_key("severity") || object.contains_key("code") {
        return Some("diagnostic");
    }
    if object.contains_key("channel") || object.contains_key("timestamp") {
        return Some("log_event");
    }
    if object.contains_key("name")
        || (object.contains_key("level") && object.contains_key("source"))
    {
        return Some("channel");
    }
    if object.contains_key("tool") || object.contains_key("input_digest") {
        return Some("provenance");
    }
    if POLICY_KEYS.iter().any(|key| object.contains_key(*key)) {
        return Some("policy");
    }
    None
}

fn dedupe_errors(errors: Vec<ValidationError>) -> Vec<ValidationError> {
    let mut seen = Vec::new();
    let mut deduped = Vec::new();
    for error in errors {
        let key = (error.pointer.clone(), error.keyword.clone());
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        deduped.push(error);
    }
    deduped
}

fn registry_validate(
    target: &str,
    input: &Value,
    profiles: &[Value],
    strict: bool,
) -> Vec<ValidationError> {
    if strict {
        validate_with_registry_strict(target, input, profiles)
    } else {
        validate_with_registry(target, input, profiles)
    }
}

fn prefix_errors(errors: Vec<ValidationError>, prefix: &str) -> Vec<ValidationError> {
    errors
        .into_iter()
        .map(|error| ValidationError {
            pointer: format!("{prefix}{}", error.pointer),
            keyword: error.keyword,
            message: error.message,
        })
        .collect()
}

fn validate_document(
    target: &str,
    document: &Value,
    profiles: &[Value],
    strict: bool,
) -> Vec<ValidationError> {
    if profiles.is_empty() {
        return validate(target, document);
    }
    match target {
        "diagnostic" => registry_validate("diagnostic", document, profiles, strict),
        "diagnostics" => {
            let mut errors = validate("diagnostics", document);
            if let Some(items) = document.get("diagnostics").and_then(Value::as_array) {
                for (index, item) in items.iter().enumerate() {
                    errors.extend(prefix_errors(
                        registry_validate("diagnostic", item, profiles, strict),
                        &format!("/diagnostics/{index}"),
                    ));
                }
            }
            dedupe_errors(errors)
        }
        "stream_envelope" => {
            let mut errors = validate("stream_envelope", document);
            if let Some(message) = document.get("message") {
                match precono::stream_envelope::detect_message_target(message) {
                    Some("diagnostic") => {
                        errors.extend(prefix_errors(
                            registry_validate("diagnostic", message, profiles, strict),
                            "/message",
                        ));
                    }
                    Some("diagnostics") => {
                        if let Some(items) = message.get("diagnostics").and_then(Value::as_array) {
                            for (index, item) in items.iter().enumerate() {
                                errors.extend(prefix_errors(
                                    registry_validate("diagnostic", item, profiles, strict),
                                    &format!("/message/diagnostics/{index}"),
                                ));
                            }
                        }
                    }
                    _ => {}
                }
            }
            dedupe_errors(errors)
        }
        other => validate(other, document),
    }
}

fn validate_usage() -> String {
    "Usage: precono validate [--profile FILE]... [--registry FILE]... [--strict] FILE...

Validate Precono JSON documents against the schema. The document type is
detected from its fields, in order:

  message (object)       -> StreamEnvelope
  diagnostics            -> Diagnostics
  severity / code        -> Diagnostic
  channel / timestamp    -> LogEvent
  name / (level+source)  -> Channel
  tool / input_digest    -> Provenance
  policy keys            -> Policy

Options:
  --profile FILE   Profile fragment JSON file (repeatable)
  --registry FILE  Profile-registry JSON file: a fragment, an array of
                   fragments, or a \"profiles\" map (repeatable)
  --strict         Strict registry validation (unknown/deprecated codes)
  -h, --help       Show this help
"
    .to_string()
}

fn run_validate(args: &[String]) -> i32 {
    let mut profile_paths: Vec<String> = Vec::new();
    let mut registry_paths: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    let mut strict = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--profile" => {
                index += 1;
                let Some(path) = args.get(index) else {
                    eprintln!("precono validate: --profile requires a FILE");
                    return EXIT_USAGE;
                };
                profile_paths.push(path.clone());
            }
            "--registry" => {
                index += 1;
                let Some(path) = args.get(index) else {
                    eprintln!("precono validate: --registry requires a FILE");
                    return EXIT_USAGE;
                };
                registry_paths.push(path.clone());
            }
            "--strict" => strict = true,
            "-h" | "--help" => {
                print!("{}", validate_usage());
                return EXIT_OK;
            }
            "--" => {
                files.extend(args[index + 1..].iter().cloned());
                break;
            }
            other if other.starts_with('-') => {
                eprintln!("precono validate: unknown option: {other}");
                eprint!("{}", validate_usage());
                return EXIT_USAGE;
            }
            other => files.push(other.to_string()),
        }
        index += 1;
    }

    if files.is_empty() && profile_paths.is_empty() && registry_paths.is_empty() {
        eprint!("{}", validate_usage());
        return EXIT_USAGE;
    }

    let mut failed = false;
    let mut paths = profile_paths;
    paths.extend(registry_paths);
    let loaded = match load_profiles(&paths) {
        Ok(loaded) => loaded,
        Err(message) => {
            eprintln!("precono validate: {message}");
            return EXIT_USAGE;
        }
    };
    for message in &loaded.json_errors {
        eprintln!("{message}");
        failed = true;
    }
    for (path, violation) in &loaded.violations {
        println!("{}", format_violation(path, violation));
        failed = true;
    }
    let profiles = loaded.profiles;

    for path in &files {
        let text = match read_file(path) {
            Ok(text) => text,
            Err(message) => {
                eprintln!("precono validate: {message}");
                return EXIT_USAGE;
            }
        };
        let document = match parse_json_document(path, &text) {
            Ok(document) => document,
            Err(message) => {
                eprintln!("{message}");
                failed = true;
                continue;
            }
        };
        let Some(target) = detect_target(&document) else {
            eprintln!("{path}: cannot determine Precono message type");
            failed = true;
            continue;
        };
        let violations = validate_document(target, &document, &profiles, strict);
        if !violations.is_empty() {
            failed = true;
            for violation in &violations {
                println!("{}", format_violation(path, violation));
            }
        }
    }

    if failed {
        EXIT_INVALID
    } else {
        EXIT_OK
    }
}

fn canonicalize_usage() -> String {
    "Usage: precono canonicalize FILE

Print the RFC 8785 (JCS) canonical JSON of FILE.
"
    .to_string()
}

fn run_canonicalize(args: &[String]) -> i32 {
    let mut files: Vec<String> = Vec::new();
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{}", canonicalize_usage());
                return EXIT_OK;
            }
            other if other.starts_with('-') => {
                eprintln!("precono canonicalize: unknown option: {other}");
                eprint!("{}", canonicalize_usage());
                return EXIT_USAGE;
            }
            other => files.push(other.to_string()),
        }
    }
    if files.len() != 1 {
        eprint!("{}", canonicalize_usage());
        return EXIT_USAGE;
    }
    let path = &files[0];
    let text = match read_file(path) {
        Ok(text) => text,
        Err(message) => {
            eprintln!("precono canonicalize: {message}");
            return EXIT_USAGE;
        }
    };
    let document = match parse_json_document(path, &text) {
        Ok(document) => document,
        Err(message) => {
            eprintln!("{message}");
            return EXIT_INVALID;
        }
    };
    println!("{}", canonical_json(&document));
    EXIT_OK
}

fn collect_usage() -> String {
    "Usage: precono collect --merge [--profile FILE]... [--registry FILE]... [--strict] [--output FILE] FILE...

Read JSON or JSONL inputs (bare messages, Diagnostics payloads or stream
envelopes) and merge all Diagnostic messages, in input order, into one
Diagnostics JSON payload.

Options:
  --merge          Merge diagnostics from all inputs (required)
  --profile FILE   Profile fragment JSON file (repeatable)
  --registry FILE  Profile-registry JSON file (repeatable)
  --strict         Strict registry validation (unknown/deprecated codes)
  --output FILE    Write the Diagnostics payload to FILE instead of stdout
  -h, --help       Show this help
"
    .to_string()
}

fn collect_value(
    path: &str,
    value: &Value,
    diagnostics: &mut Vec<Diagnostic>,
    errors: &mut Vec<String>,
) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_value(path, item, diagnostics, errors);
            }
        }
        Value::Object(object) => {
            if object.get("message").is_some_and(Value::is_object) {
                match StreamEnvelope::from_value(value) {
                    Ok(envelope) => match envelope.message {
                        Message::Diagnostic(diagnostic) => diagnostics.push(diagnostic),
                        Message::Diagnostics(payload) => diagnostics.extend(payload.diagnostics),
                        _ => {}
                    },
                    Err(errors_) => errors.push(format!("{path}: {errors_}")),
                }
            } else if object.contains_key("diagnostics") {
                match Diagnostics::from_value(value) {
                    Ok(payload) => diagnostics.extend(payload.diagnostics),
                    Err(errors_) => errors.push(format!("{path}: {errors_}")),
                }
            } else if object.contains_key("severity") && object.contains_key("code") {
                match Diagnostic::from_value(value) {
                    Ok(diagnostic) => diagnostics.push(diagnostic),
                    Err(errors_) => errors.push(format!("{path}: {errors_}")),
                }
            } else if object.contains_key("channel") && object.contains_key("timestamp") {
                if let Err(errors_) = LogEvent::from_value(value) {
                    errors.push(format!("{path}: {errors_}"));
                }
            } else if object.contains_key("name")
                && object.contains_key("level")
                && object.contains_key("source")
            {
                if let Err(errors_) = Channel::from_value(value) {
                    errors.push(format!("{path}: {errors_}"));
                }
            } else {
                errors.push(format!("{path}: cannot determine Precono message type"));
            }
        }
        _ => errors.push(format!("{path}: cannot determine Precono message type")),
    }
}

fn run_collect(args: &[String]) -> i32 {
    let mut merge = false;
    let mut profile_paths: Vec<String> = Vec::new();
    let mut registry_paths: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    let mut output_path: Option<String> = None;
    let mut strict = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--merge" => merge = true,
            "--profile" => {
                index += 1;
                let Some(path) = args.get(index) else {
                    eprintln!("precono collect: --profile requires a FILE");
                    return EXIT_USAGE;
                };
                profile_paths.push(path.clone());
            }
            "--registry" => {
                index += 1;
                let Some(path) = args.get(index) else {
                    eprintln!("precono collect: --registry requires a FILE");
                    return EXIT_USAGE;
                };
                registry_paths.push(path.clone());
            }
            "--output" => {
                index += 1;
                let Some(path) = args.get(index) else {
                    eprintln!("precono collect: --output requires a FILE");
                    return EXIT_USAGE;
                };
                output_path = Some(path.clone());
            }
            "--strict" => strict = true,
            "-h" | "--help" => {
                print!("{}", collect_usage());
                return EXIT_OK;
            }
            "--" => {
                files.extend(args[index + 1..].iter().cloned());
                break;
            }
            other if other.starts_with('-') => {
                eprintln!("precono collect: unknown option: {other}");
                eprint!("{}", collect_usage());
                return EXIT_USAGE;
            }
            other => files.push(other.to_string()),
        }
        index += 1;
    }

    if !merge || files.is_empty() {
        eprint!("{}", collect_usage());
        return EXIT_USAGE;
    }

    let mut failed = false;
    let mut paths = profile_paths;
    paths.extend(registry_paths);
    let loaded = match load_profiles(&paths) {
        Ok(loaded) => loaded,
        Err(message) => {
            eprintln!("precono collect: {message}");
            return EXIT_USAGE;
        }
    };
    for message in &loaded.json_errors {
        eprintln!("{message}");
        failed = true;
    }
    for (path, violation) in &loaded.violations {
        println!("{}", format_violation(path, violation));
        failed = true;
    }
    let profiles = loaded.profiles;

    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    for path in &files {
        let text = match read_file(path) {
            Ok(text) => text,
            Err(message) => {
                eprintln!("precono collect: {message}");
                return EXIT_USAGE;
            }
        };
        let documents = match parse_documents(path, &text) {
            Ok(documents) => documents,
            Err(message) => {
                eprintln!("{message}");
                failed = true;
                continue;
            }
        };
        for document in &documents {
            collect_value(path, document, &mut diagnostics, &mut errors);
        }
    }
    for message in &errors {
        eprintln!("{message}");
    }
    if !errors.is_empty() {
        failed = true;
    }

    if !profiles.is_empty() {
        for (index, diagnostic) in diagnostics.iter().enumerate() {
            let violations =
                registry_validate("diagnostic", &diagnostic.to_value(), &profiles, strict);
            for violation in &violations {
                let pointer = if violation.pointer.is_empty() {
                    "/".to_string()
                } else {
                    violation.pointer.clone()
                };
                let mut line = format!(
                    "precono collect: /diagnostics/{index}{pointer} [{}]",
                    violation.keyword
                );
                if let Some(message) = &violation.message {
                    line.push(' ');
                    line.push_str(message);
                }
                eprintln!("{line}");
                failed = true;
            }
        }
    }

    if failed {
        return EXIT_INVALID;
    }

    let payload = Diagnostics {
        schema_version: precono::SCHEMA_VERSION.to_string(),
        diagnostics,
        provenance: None,
        jsonld_context: None,
        jsonld_type: None,
        jsonld_id: None,
        unmapped: BTreeMap::new(),
    };
    let value = payload.to_value();
    let mut text = serde_json::to_string(&value).expect("diagnostics payload serializes");
    text.push('\n');
    match output_path {
        Some(path) => {
            if let Err(error) = std::fs::write(&path, text) {
                eprintln!("precono collect: cannot write {path}: {error}");
                return EXIT_USAGE;
            }
        }
        None => {
            let _ = std::io::stdout().write_all(text.as_bytes());
        }
    }
    EXIT_OK
}
