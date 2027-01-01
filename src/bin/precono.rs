#![forbid(unsafe_code)]

//! `precono` command-line interface.
//!
//! ```text
//! precono validate [--profile FILE]... [--registry FILE]... [--strict] FILE...
//! precono canonicalize FILE
//! precono collect --merge [--profile FILE]... [--registry FILE]... [--strict] [--output FILE] FILE...
//! precono init / doctor / run / report / profile / repair / fix / migrate / schema / completions / version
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
    apply_classification_boundary_value, canonical_json, filter_by_artifacts, from_sarif,
    parse_github_annotations, profile_digest, profile_trust, render_report, run_check,
    unified_diff, validate, validate_profile, validate_with_registry,
    validate_with_registry_strict, Baseline, Channel, Classification, Diagnostic, Diagnostics,
    LogEvent, Message, ProjectConfig, RedactionMode, ReportFormat, RunLimits, StreamEnvelope,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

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
  run           Run a tool and normalize its output into Precono diagnostics
  report        Render diagnostics as agent context or CI-native projections
  profile       Validate profiles, compute digests or check profile trust
  schema        List or print embedded schema, vocabulary and manifest JSON
  init          Create .precono/config.json with detected checks
  doctor        Check project config, presets, commands and baseline
  completions   Print a shell completion script (bash, zsh, fish, powershell)
  version       Show the precono version
  migrate       Migrate a schema 0.1/0.2 document to schema 0.3.0
  fix           Apply machine-applicable fix edits to source files
  repair        Run a configured check, apply safe fixes and verify in rounds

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
        Some("run") => run_run(&args[1..]),
        Some("report") => run_report(&args[1..]),
        Some("profile") => run_profile(&args[1..]),
        Some("schema") => run_schema(&args[1..]),
        Some("migrate") => run_migrate(&args[1..]),
        Some("fix") => run_fix(&args[1..]),
        Some("repair") => run_repair(&args[1..]),
        Some("init") => run_init(&args[1..]),
        Some("doctor") => run_doctor(&args[1..]),
        Some("completions") => run_completions(&args[1..]),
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
    "Usage: precono fix [options] DIAGNOSTICS_FILE ARTIFACT_FILE...

Apply safe machine-applicable fix edits from a Diagnostics payload (or an
array of diagnostics) to the given source files. Prints the canonical JSON
result {\"sources\": ..., \"applied\": n, \"skipped\": n} to stdout.

Options:
  --unsafe             Also apply fixes whose applicability is unsafe
  --in-place           Rewrite changed artifact files in place
  --diff               Print a unified diff preview and write nothing
  --verify CHECK       After --in-place, run configured CHECK and report
                       resolved/remaining diagnostics (exit 1 if any remain or new regressions appear)
  --config FILE        Path to .precono/config.json for --verify
  -h, --help           Show this help
"
    .to_string()
}

fn run_fix(args: &[String]) -> i32 {
    let mut unsafe_edits = false;
    let mut in_place = false;
    let mut diff = false;
    let mut verify_check: Option<String> = None;
    let mut config_path: Option<String> = None;
    let mut paths: Vec<String> = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-h" | "--help" => {
                print!("{}", fix_usage());
                return EXIT_OK;
            }
            "--unsafe" => unsafe_edits = true,
            "--in-place" => in_place = true,
            "--diff" => diff = true,
            "--verify" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono fix: --verify requires a CHECK name");
                    return EXIT_USAGE;
                };
                verify_check = Some(value.clone());
            }
            "--config" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono fix: --config requires a FILE");
                    return EXIT_USAGE;
                };
                config_path = Some(value.clone());
            }
            other if other.starts_with('-') => {
                eprintln!("precono fix: unknown option: {other}");
                eprint!("{}", fix_usage());
                return EXIT_USAGE;
            }
            other => paths.push(other.to_string()),
        }
        index += 1;
    }
    if diff && in_place {
        eprintln!("precono fix: --diff and --in-place cannot be combined");
        return EXIT_USAGE;
    }
    if verify_check.is_some() && !in_place {
        eprintln!("precono fix: --verify requires --in-place");
        return EXIT_USAGE;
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
    let verify_config = if let Some(check_name) = &verify_check {
        let path = match &config_path {
            Some(path) => std::path::PathBuf::from(path),
            None => match std::env::current_dir()
                .ok()
                .and_then(|cwd| ProjectConfig::find_from(&cwd))
            {
                Some(path) => path,
                None => {
                    eprintln!(
                        "precono fix: no .precono/config.json found for --verify {check_name}"
                    );
                    return EXIT_USAGE;
                }
            },
        };
        let config = match ProjectConfig::load(&path, None) {
            Ok(config) => config,
            Err(message) => {
                eprintln!("precono fix: {message}");
                return EXIT_USAGE;
            }
        };
        if let Err(message) = config.check(check_name) {
            eprintln!("precono fix: {message}");
            return EXIT_USAGE;
        }
        Some((config, check_name.clone()))
    } else {
        None
    };
    let result = precono::apply_fixes(&sources, &diagnostics, unsafe_edits);
    if diff {
        let mut text = String::new();
        for (artifact, updated) in &result.sources {
            if let Some(original) = sources.get(artifact) {
                if original != updated {
                    text.push_str(&unified_diff(artifact, original, updated));
                }
            }
        }
        print!("{text}");
        return EXIT_OK;
    }
    if in_place {
        let mut changes: Vec<(std::path::PathBuf, Vec<u8>)> = Vec::new();
        for (artifact, text) in &result.sources {
            if sources.get(artifact).map(String::as_str) != Some(text.as_str()) {
                changes.push((std::path::PathBuf::from(artifact), text.as_bytes().to_vec()));
            }
        }
        if let Err(error) = precono::workspace::write_files_transactional(&changes) {
            eprintln!("precono fix: {error}");
            return EXIT_USAGE;
        }
    }
    let mut verification = None;
    let mut verify_exit = EXIT_OK;
    if let Some((config, check_name)) = verify_config {
        let check_cfg = match config.check(&check_name) {
            Ok(check) => check,
            Err(message) => {
                eprintln!("precono fix: {message}");
                return EXIT_USAGE;
            }
        };
        let run = match run_check(check_cfg, &config.root_dir, &RunLimits::default()) {
            Ok(run) => run,
            Err(message) => {
                eprintln!("precono fix: {message}");
                return EXIT_USAGE;
            }
        };
        if !run.passthrough.is_empty() {
            let _ = std::io::stderr().write_all(&run.passthrough);
        }
        let before_keys: BTreeSet<String> = diagnostics
            .iter()
            .filter_map(|item| Diagnostic::from_value(item).ok())
            .map(|diagnostic| precono::content_key(&diagnostic, None))
            .collect();
        let after_keys: BTreeSet<String> = run
            .diagnostics
            .iter()
            .map(|diagnostic| precono::content_key(diagnostic, None))
            .collect();
        let resolved_keys: Vec<String> = before_keys.difference(&after_keys).cloned().collect();
        let remaining_keys: Vec<String> = before_keys.intersection(&after_keys).cloned().collect();
        let new_keys: Vec<String> = after_keys.difference(&before_keys).cloned().collect();
        if !remaining_keys.is_empty() || !new_keys.is_empty() {
            verify_exit = EXIT_INVALID;
        }
        verification = Some(serde_json::json!({
            "check": check_name,
            "resolved": resolved_keys.len(),
            "remaining": remaining_keys.len(),
            "new": new_keys.len(),
            "resolved_keys": resolved_keys,
            "remaining_keys": remaining_keys,
            "new_keys": new_keys
        }));
    }
    let mut output = serde_json::json!({
        "sources": result.sources,
        "applied": result.applied,
        "skipped": result.skipped
    });
    if let Some(verification) = verification {
        output
            .as_object_mut()
            .expect("fix output is an object")
            .insert("verification".to_string(), verification);
    }
    println!("{}", canonical_json(&output));
    verify_exit
}

fn repair_usage() -> String {
    "Usage: precono repair --check NAME [options]

Run a configured check, apply safe machine-applicable fixes in place, rerun
the check and verify the result for up to --max-rounds rounds. Exits 1 when
diagnostics remain or new regressions appear; exits 0 when resolved.

Options:
  --check NAME         Configured check from .precono/config.json (required)
  --max-rounds N       Maximum apply/verify rounds (default: 3)
  --config FILE        Path to .precono/config.json (default: search upward)
  --unsafe             Also apply fixes whose applicability is unsafe
  --output FILE        Write the JSON repair report to FILE instead of stdout
  -h, --help           Show this help
"
    .to_string()
}

fn repair_keys(diagnostics: &[Diagnostic]) -> BTreeSet<String> {
    diagnostics
        .iter()
        .map(|diagnostic| precono::content_key(diagnostic, None))
        .collect()
}

fn run_repair(args: &[String]) -> i32 {
    let mut check_name: Option<String> = None;
    let mut max_rounds: usize = 3;
    let mut config_path: Option<String> = None;
    let mut output_path: Option<String> = None;
    let mut unsafe_edits = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-h" | "--help" => {
                print!("{}", repair_usage());
                return EXIT_OK;
            }
            "--check" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono repair: --check requires a CHECK name");
                    return EXIT_USAGE;
                };
                check_name = Some(value.clone());
            }
            "--max-rounds" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono repair: --max-rounds requires a number");
                    return EXIT_USAGE;
                };
                max_rounds = match value.parse::<usize>() {
                    Ok(number) if number > 0 => number,
                    _ => {
                        eprintln!("precono repair: --max-rounds must be a positive integer");
                        return EXIT_USAGE;
                    }
                };
            }
            "--config" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono repair: --config requires a FILE");
                    return EXIT_USAGE;
                };
                config_path = Some(value.clone());
            }
            "--output" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono repair: --output requires a FILE");
                    return EXIT_USAGE;
                };
                output_path = Some(value.clone());
            }
            "--unsafe" => unsafe_edits = true,
            other => {
                eprintln!("precono repair: unknown argument: {other}");
                eprint!("{}", repair_usage());
                return EXIT_USAGE;
            }
        }
        index += 1;
    }
    let Some(check_name) = check_name else {
        eprintln!("precono repair: --check NAME is required");
        return EXIT_USAGE;
    };
    let config_file = match config_path {
        Some(path) => std::path::PathBuf::from(path),
        None => match std::env::current_dir()
            .ok()
            .and_then(|cwd| ProjectConfig::find_from(&cwd))
        {
            Some(path) => path,
            None => {
                eprintln!("precono repair: no .precono/config.json found");
                return EXIT_USAGE;
            }
        },
    };
    let config = match ProjectConfig::load(&config_file, None) {
        Ok(config) => config,
        Err(message) => {
            eprintln!("precono repair: {message}");
            return EXIT_USAGE;
        }
    };
    let check = match config.check(&check_name) {
        Ok(check) => check.clone(),
        Err(message) => {
            eprintln!("precono repair: {message}");
            return EXIT_USAGE;
        }
    };
    let check_cwd = match config.resolve_cwd(&check) {
        Ok(cwd) => cwd,
        Err(message) => {
            eprintln!("precono repair: {message}");
            return EXIT_USAGE;
        }
    };
    let limits = RunLimits::default();
    let run_once = |check: &precono::CheckConfig| -> Result<Vec<Diagnostic>, String> {
        let run = run_check(check, &config.root_dir, &limits)?;
        if !run.passthrough.is_empty() {
            let _ = std::io::stderr().write_all(&run.passthrough);
        }
        Ok(run.diagnostics)
    };
    let initial = match run_once(&check) {
        Ok(diagnostics) => diagnostics,
        Err(message) => {
            eprintln!("precono repair: {message}");
            return EXIT_USAGE;
        }
    };
    let initial_keys = repair_keys(&initial);
    let mut current = initial;
    let mut total_applied = 0usize;
    let mut total_skipped = 0usize;
    let mut changed_all: BTreeSet<String> = BTreeSet::new();
    let mut round_details: Vec<Value> = Vec::new();
    for round in 1..=max_rounds {
        if current.is_empty() {
            break;
        }
        let current_values: Vec<Value> = current
            .iter()
            .map(|diagnostic| diagnostic.to_value())
            .collect();
        let mut sources: BTreeMap<String, String> = BTreeMap::new();
        let mut artifact_paths: BTreeMap<String, std::path::PathBuf> = BTreeMap::new();
        for diagnostic in &current_values {
            let Some(edits) = diagnostic
                .get("fix")
                .and_then(|fix| fix.get("edits"))
                .and_then(Value::as_array)
            else {
                continue;
            };
            for edit in edits {
                let Some(artifact) = edit
                    .pointer("/location/artifact")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                else {
                    continue;
                };
                if sources.contains_key(artifact) {
                    continue;
                }
                let resolved = precono::workspace::resolve_artifact(&check_cwd, artifact)
                    .or_else(|_| precono::workspace::resolve_artifact(&config.root_dir, artifact));
                let (_, path) = match resolved {
                    Ok(value) => value,
                    Err(message) => {
                        eprintln!("precono repair: {message}");
                        return EXIT_USAGE;
                    }
                };
                let text = match std::fs::read_to_string(&path) {
                    Ok(text) => text,
                    Err(error) => {
                        eprintln!("precono repair: cannot read artifact `{artifact}`: {error}");
                        return EXIT_USAGE;
                    }
                };
                sources.insert(artifact.to_string(), text);
                artifact_paths.insert(artifact.to_string(), path);
            }
        }
        if sources.is_empty() {
            break;
        }
        let result = precono::apply_fixes(&sources, &current_values, unsafe_edits);
        let mut changes: Vec<(std::path::PathBuf, Vec<u8>)> = Vec::new();
        let mut round_changed = Vec::new();
        for (artifact, updated) in &result.sources {
            if sources.get(artifact).map(String::as_str) != Some(updated.as_str()) {
                if let Some(path) = artifact_paths.get(artifact) {
                    changes.push((path.clone(), updated.as_bytes().to_vec()));
                    round_changed.push(artifact.clone());
                }
            }
        }
        if result.applied == 0 || changes.is_empty() {
            break;
        }
        if let Err(error) = precono::workspace::write_files_transactional(&changes) {
            eprintln!("precono repair: {error}");
            return EXIT_USAGE;
        }
        total_applied += result.applied;
        total_skipped += result.skipped;
        for artifact in &round_changed {
            changed_all.insert(artifact.clone());
        }
        round_details.push(serde_json::json!({
            "round": round,
            "applied": result.applied,
            "skipped": result.skipped,
            "changed_files": round_changed
        }));
        current = match run_once(&check) {
            Ok(diagnostics) => diagnostics,
            Err(message) => {
                eprintln!("precono repair: {message}");
                return EXIT_USAGE;
            }
        };
    }
    let after_keys = repair_keys(&current);
    let resolved_keys: Vec<String> = initial_keys.difference(&after_keys).cloned().collect();
    let remaining_keys: Vec<String> = initial_keys.intersection(&after_keys).cloned().collect();
    let new_keys: Vec<String> = after_keys.difference(&initial_keys).cloned().collect();
    let failed = !remaining_keys.is_empty() || !new_keys.is_empty();
    let output = serde_json::json!({
        "check": check_name,
        "rounds": round_details.len(),
        "applied": total_applied,
        "skipped": total_skipped,
        "resolved": resolved_keys.len(),
        "remaining": remaining_keys.len(),
        "new": new_keys.len(),
        "resolved_keys": resolved_keys,
        "remaining_keys": remaining_keys,
        "new_keys": new_keys,
        "changed_files": changed_all.into_iter().collect::<Vec<_>>(),
        "round_details": round_details
    });
    let mut text = canonical_json(&output);
    text.push('\n');
    if let Some(path) = output_path {
        if let Err(error) =
            precono::workspace::write_atomic(std::path::Path::new(&path), text.as_bytes())
        {
            eprintln!("precono repair: {error}");
            return EXIT_USAGE;
        }
    } else {
        print!("{text}");
    }
    if failed {
        EXIT_INVALID
    } else {
        EXIT_OK
    }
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

fn completions_usage() -> String {
    "Usage: precono completions SHELL

Print a shell completion script for SHELL to stdout.

Supported shells: bash, zsh, fish, powershell

Examples:
  precono completions bash > /etc/bash_completion.d/precono
  precono completions zsh > ~/.zsh/completions/_precono
  precono completions fish > ~/.config/fish/completions/precono.fish
"
    .to_string()
}

fn bash_completions() -> &'static str {
    r#"# bash completion for precono
_precono_completions() {
  local cur cmd opts
  cur="${COMP_WORDS[COMP_CWORD]}"
  if [ "${COMP_CWORD}" -eq 1 ]; then
    COMPREPLY=( $(compgen -W "validate canonicalize collect run report profile schema init doctor completions version migrate fix repair help" -- "${cur}") )
    return 0
  fi
  cmd="${COMP_WORDS[1]}"
  case "${cmd}" in
    profile)
      COMPREPLY=( $(compgen -W "validate digest trust" -- "${cur}") )
      return 0
      ;;
    completions)
      COMPREPLY=( $(compgen -W "bash zsh fish powershell" -- "${cur}") )
      return 0
      ;;
    schema)
      COMPREPLY=( $(compgen -W "diagnostic location channel log_event diagnostics profile dictionary provenance stream_envelope policy enums dictionary_data manifest" -- "${cur}") )
      return 0
      ;;
  esac
  if [[ "${cur}" == -* ]]; then
    case "${cmd}" in
      validate) opts="--profile --registry --strict -h --help" ;;
      collect) opts="--merge --from --output --profile --registry --strict --baseline --update-baseline --diff-out --changed-files --diff-base --include-unchanged --max-classification --redaction-mode -h --help" ;;
      run) opts="--preset --check --all-checks --config --profile --registry --strict --output -h --help" ;;
      report) opts="--format --budget --output --profile --registry --strict --baseline --update-baseline --diff-out --changed-files --diff-base --include-unchanged --max-classification --redaction-mode -h --help" ;;
      init) opts="--dir --preset --force -h --help" ;;
      doctor) opts="--config --dir --json -h --help" ;;
      fix) opts="--unsafe --in-place --diff --verify --config -h --help" ;;
      repair) opts="--check --max-rounds --config --output --unsafe -h --help" ;;
      *) opts="-h --help" ;;
    esac
    COMPREPLY=( $(compgen -W "${opts}" -- "${cur}") )
    return 0
  fi
  COMPREPLY=( $(compgen -f -- "${cur}") )
}
complete -F _precono_completions precono
"#
}

fn zsh_completions() -> &'static str {
    r#"#compdef precono

_precono() {
  local -a commands
  commands=(
    'validate:Validate Precono JSON documents'
    'canonicalize:Print RFC 8785 canonical JSON'
    'collect:Collect Diagnostic messages'
    'run:Run a tool and normalize its output'
    'report:Render diagnostics as reports or projections'
    'profile:Validate profiles, compute digests or check trust'
    'schema:List or print embedded schema documents'
    'init:Create .precono/config.json with detected checks'
    'doctor:Check project config, presets, commands and baseline'
    'completions:Print a shell completion script'
    'version:Show the precono version'
    'migrate:Migrate a schema 0.1/0.2 document'
    'fix:Apply machine-applicable fix edits'
    'repair:Run checks, apply safe fixes and verify'
  )
  if (( CURRENT == 2 )); then
    _describe 'command' commands
    return
  fi
  case "$words[2]" in
    profile) _values 'profile command' validate digest trust ;;
    completions) _values 'shell' bash zsh fish powershell ;;
    schema) _values 'schema target' diagnostic location channel log_event diagnostics profile dictionary provenance stream_envelope policy enums dictionary_data manifest ;;
    *) _files ;;
  esac
}
compdef _precono precono
"#
}

fn fish_completions() -> &'static str {
    r#"# fish completion for precono
complete -c precono -f -n '__fish_use_subcommand' -a 'validate' -d 'Validate Precono JSON documents'
complete -c precono -f -n '__fish_use_subcommand' -a 'canonicalize' -d 'Print RFC 8785 canonical JSON'
complete -c precono -f -n '__fish_use_subcommand' -a 'collect' -d 'Collect Diagnostic messages'
complete -c precono -f -n '__fish_use_subcommand' -a 'run' -d 'Run a tool and normalize its output'
complete -c precono -f -n '__fish_use_subcommand' -a 'report' -d 'Render diagnostics as reports or projections'
complete -c precono -f -n '__fish_use_subcommand' -a 'profile' -d 'Validate profiles, compute digests or check trust'
complete -c precono -f -n '__fish_use_subcommand' -a 'schema' -d 'List or print embedded schema documents'
complete -c precono -f -n '__fish_use_subcommand' -a 'init' -d 'Create .precono/config.json with detected checks'
complete -c precono -f -n '__fish_use_subcommand' -a 'doctor' -d 'Check project config, presets, commands and baseline'
complete -c precono -f -n '__fish_use_subcommand' -a 'completions' -d 'Print a shell completion script'
complete -c precono -f -n '__fish_use_subcommand' -a 'version' -d 'Show the precono version'
complete -c precono -f -n '__fish_use_subcommand' -a 'migrate' -d 'Migrate a schema 0.1/0.2 document'
complete -c precono -f -n '__fish_use_subcommand' -a 'fix' -d 'Apply machine-applicable fix edits'
complete -c precono -f -n '__fish_use_subcommand' -a 'repair' -d 'Run checks, apply safe fixes and verify'
complete -c precono -f -n '__fish_seen_subcommand_from profile' -a 'validate digest trust'
complete -c precono -f -n '__fish_seen_subcommand_from completions' -a 'bash zsh fish powershell'
complete -c precono -f -n '__fish_seen_subcommand_from schema' -a 'diagnostic location channel log_event diagnostics profile dictionary provenance stream_envelope policy enums dictionary_data manifest'
complete -c precono -n '__fish_seen_subcommand_from init' -l dir -r -d 'Project directory'
complete -c precono -n '__fish_seen_subcommand_from init' -l preset -r -d 'Preset check name'
complete -c precono -n '__fish_seen_subcommand_from init' -l force -d 'Overwrite existing config'
complete -c precono -n '__fish_seen_subcommand_from doctor' -l config -r -d 'Config file'
complete -c precono -n '__fish_seen_subcommand_from doctor' -l dir -r -d 'Directory to search from'
complete -c precono -n '__fish_seen_subcommand_from doctor' -l json -d 'JSON report'
complete -c precono -n '__fish_seen_subcommand_from fix' -l in-place -d 'Rewrite files in place'
complete -c precono -n '__fish_seen_subcommand_from fix' -l diff -d 'Print a unified diff'
complete -c precono -n '__fish_seen_subcommand_from fix' -l verify -r -d 'Verify with a configured check'
complete -c precono -n '__fish_seen_subcommand_from repair' -l check -r -d 'Configured check name'
"#
}

fn powershell_completions() -> &'static str {
    r#"# PowerShell completion for precono
Register-ArgumentCompleter -Native -CommandName precono -ScriptBlock {
    param($wordToComplete, $commandAst, $cursorPosition)
    $commands = @(
        'validate', 'canonicalize', 'collect', 'run', 'report', 'profile',
        'schema', 'init', 'doctor', 'completions', 'version', 'migrate',
        'fix', 'repair'
    )
    $elements = $commandAst.CommandElements
    if ($elements.Count -le 2) {
        $commands | Where-Object { $_ -like "$wordToComplete*" } | ForEach-Object {
            [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_)
        }
        return
    }
    $subcommand = $elements[1].Value
    $values = switch ($subcommand) {
        'profile' { @('validate', 'digest', 'trust') }
        'completions' { @('bash', 'zsh', 'fish', 'powershell') }
        'schema' { @('diagnostic', 'location', 'channel', 'log_event', 'diagnostics', 'profile', 'dictionary', 'provenance', 'stream_envelope', 'policy', 'enums', 'dictionary_data', 'manifest') }
        default { @() }
    }
    $values | Where-Object { $_ -like "$wordToComplete*" } | ForEach-Object {
        [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_)
    }
}
"#
}

fn run_completions(args: &[String]) -> i32 {
    match args {
        [arg] if arg.as_str() == "-h" || arg.as_str() == "--help" => {
            print!("{}", completions_usage());
            EXIT_OK
        }
        [shell] => {
            let script = match shell.as_str() {
                "bash" => bash_completions(),
                "zsh" => zsh_completions(),
                "fish" => fish_completions(),
                "powershell" => powershell_completions(),
                other => {
                    eprintln!("precono completions: unsupported shell: {other}");
                    eprint!("{}", completions_usage());
                    return EXIT_USAGE;
                }
            };
            print!("{script}");
            EXIT_OK
        }
        _ => {
            eprint!("{}", completions_usage());
            EXIT_USAGE
        }
    }
}

fn init_usage() -> String {
    "Usage: precono init [options]

Create .precono/config.json in the project directory with checks detected from
Cargo.toml, pyproject.toml/setup.py/requirements.txt, package.json and go.mod.
Refuses to overwrite an existing config unless --force is given.

Options:
  --dir DIR        Project directory (default: current directory)
  --preset NAME    Add a preset check instead of auto-detection (repeatable):
                   cargo-json, clippy, eslint, ruff, mypy, pyright or go-vet
  --force          Overwrite an existing .precono/config.json
  -h, --help       Show this help
"
    .to_string()
}

#[derive(Clone, Copy)]
struct InitTemplate {
    name: &'static str,
    preset: &'static str,
    command: &'static [&'static str],
    description: &'static str,
}

fn preset_template(preset: &str) -> Option<InitTemplate> {
    let template = match preset {
        "cargo-json" => InitTemplate {
            name: "rust",
            preset: "cargo-json",
            command: &["cargo", "check", "--message-format=json"],
            description: "Rust compiler diagnostics",
        },
        "clippy" => InitTemplate {
            name: "clippy",
            preset: "clippy",
            command: &["cargo", "clippy", "--message-format=json"],
            description: "Rust Clippy diagnostics",
        },
        "eslint" => InitTemplate {
            name: "eslint",
            preset: "eslint",
            command: &["npx", "eslint", "--format", "json", "."],
            description: "ESLint diagnostics",
        },
        "ruff" => InitTemplate {
            name: "ruff",
            preset: "ruff",
            command: &["ruff", "check", "--output-format", "json", "."],
            description: "Ruff lint diagnostics",
        },
        "mypy" => InitTemplate {
            name: "mypy",
            preset: "mypy",
            command: &["mypy", "--output", "json", "."],
            description: "Mypy type diagnostics",
        },
        "pyright" => InitTemplate {
            name: "pyright",
            preset: "pyright",
            command: &["pyright", "--outputjson"],
            description: "Pyright type diagnostics",
        },
        "go-vet" => InitTemplate {
            name: "go-vet",
            preset: "go-vet",
            command: &["go", "vet", "./..."],
            description: "Go vet diagnostics",
        },
        _ => return None,
    };
    Some(template)
}

fn run_init(args: &[String]) -> i32 {
    let mut dir = PathBuf::from(".");
    let mut force = false;
    let mut presets: Vec<String> = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-h" | "--help" => {
                print!("{}", init_usage());
                return EXIT_OK;
            }
            "--dir" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono init: --dir requires a DIR");
                    return EXIT_USAGE;
                };
                dir = PathBuf::from(value);
            }
            "--force" => force = true,
            "--preset" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono init: --preset requires a NAME");
                    return EXIT_USAGE;
                };
                presets.push(value.clone());
            }
            other if other.starts_with('-') => {
                eprintln!("precono init: unknown option: {other}");
                eprint!("{}", init_usage());
                return EXIT_USAGE;
            }
            other => {
                eprintln!("precono init: unexpected argument: {other}");
                eprint!("{}", init_usage());
                return EXIT_USAGE;
            }
        }
        index += 1;
    }
    let root = match std::fs::canonicalize(&dir) {
        Ok(root) => root,
        Err(error) => {
            eprintln!("precono init: cannot access {}: {error}", dir.display());
            return EXIT_USAGE;
        }
    };
    if !root.is_dir() {
        eprintln!("precono init: {} is not a directory", root.display());
        return EXIT_USAGE;
    }
    let config_path = root.join(".precono").join("config.json");
    if config_path.exists() && !force {
        eprintln!(
            "precono init: {} already exists (use --force to overwrite)",
            config_path.display()
        );
        return EXIT_USAGE;
    }
    let mut templates: Vec<InitTemplate> = Vec::new();
    if presets.is_empty() {
        if root.join("Cargo.toml").is_file() {
            templates.push(preset_template("cargo-json").expect("cargo-json template"));
        }
        if root.join("pyproject.toml").is_file()
            || root.join("setup.py").is_file()
            || root.join("requirements.txt").is_file()
        {
            templates.push(preset_template("ruff").expect("ruff template"));
        }
        if root.join("package.json").is_file() {
            templates.push(preset_template("eslint").expect("eslint template"));
        }
        if root.join("go.mod").is_file() {
            templates.push(preset_template("go-vet").expect("go-vet template"));
        }
    } else {
        for preset in &presets {
            let Some(template) = preset_template(preset) else {
                if ["sarif", "gcc", "clang"].contains(&preset.as_str()) {
                    eprintln!(
                        "precono init: preset `{preset}` requires an explicit command; add it to {} manually",
                        config_path.display()
                    );
                } else {
                    eprintln!(
                        "precono init: unknown preset `{preset}`; supported detection presets: cargo-json, clippy, eslint, ruff, mypy, pyright, go-vet"
                    );
                }
                return EXIT_USAGE;
            };
            if templates
                .iter()
                .any(|existing| existing.name == template.name)
            {
                eprintln!(
                    "precono init: duplicate check name `{}` for preset `{preset}`",
                    template.name
                );
                return EXIT_USAGE;
            }
            templates.push(template);
        }
    }
    let mut checks = serde_json::Map::new();
    for template in &templates {
        checks.insert(
            template.name.to_string(),
            serde_json::json!({
                "preset": template.preset,
                "command": template.command,
                "description": template.description
            }),
        );
    }
    let mut object = serde_json::Map::new();
    object.insert("config_version".to_string(), serde_json::json!(1));
    object.insert(
        "baseline".to_string(),
        serde_json::json!(".precono/baseline.json"),
    );
    object.insert("checks".to_string(), Value::Object(checks));
    let value = Value::Object(object);
    if let Err(message) = ProjectConfig::from_value(&value, root.clone(), config_path.clone()) {
        eprintln!("precono init: generated config is invalid: {message}");
        return EXIT_USAGE;
    }
    if let Some(parent) = config_path.parent() {
        if let Err(error) = std::fs::create_dir_all(parent) {
            eprintln!("precono init: cannot create {}: {error}", parent.display());
            return EXIT_USAGE;
        }
    }
    let mut text = serde_json::to_string_pretty(&value).expect("config serializes");
    text.push('\n');
    if let Err(error) = precono::workspace::write_atomic(&config_path, text.as_bytes()) {
        eprintln!("precono init: {error}");
        return EXIT_USAGE;
    }
    println!("precono init: wrote {}", config_path.display());
    if templates.is_empty() {
        println!(
            "precono init: no checks detected; edit {} or re-run with --preset NAME",
            config_path.display()
        );
    } else {
        let names: Vec<&str> = templates.iter().map(|template| template.name).collect();
        println!(
            "precono init: configured {} check(s): {}",
            templates.len(),
            names.join(", ")
        );
    }
    println!(
        "precono init: next: precono doctor --config {}",
        config_path.display()
    );
    EXIT_OK
}

fn doctor_usage() -> String {
    "Usage: precono doctor [options]

Check the project config, presets, configured check commands and baseline
location. Exits 1 when a check has an error.

Options:
  --config FILE    Path to .precono/config.json (default: search upward)
  --dir DIR        Directory to start the config search from
  --json           Print a canonical JSON report instead of text
  -h, --help       Show this help
"
    .to_string()
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        metadata.is_file()
    }
}

fn find_executable(name: &str, cwd: &Path) -> Option<PathBuf> {
    if name.contains('/') || name.contains('\\') {
        let candidate = if Path::new(name).is_absolute() {
            PathBuf::from(name)
        } else {
            cwd.join(name)
        };
        return is_executable_file(&candidate).then_some(candidate);
    }
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let extensions =
                std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
            for extension in extensions.split(';') {
                if extension.is_empty() {
                    continue;
                }
                let candidate = directory.join(format!("{name}{extension}"));
                if is_executable_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn run_doctor(args: &[String]) -> i32 {
    let mut config_arg: Option<String> = None;
    let mut dir_arg: Option<PathBuf> = None;
    let mut json_output = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-h" | "--help" => {
                print!("{}", doctor_usage());
                return EXIT_OK;
            }
            "--config" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono doctor: --config requires a FILE");
                    return EXIT_USAGE;
                };
                config_arg = Some(value.clone());
            }
            "--dir" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono doctor: --dir requires a DIR");
                    return EXIT_USAGE;
                };
                dir_arg = Some(PathBuf::from(value));
            }
            "--json" => json_output = true,
            other if other.starts_with('-') => {
                eprintln!("precono doctor: unknown option: {other}");
                eprint!("{}", doctor_usage());
                return EXIT_USAGE;
            }
            other => {
                eprintln!("precono doctor: unexpected argument: {other}");
                eprint!("{}", doctor_usage());
                return EXIT_USAGE;
            }
        }
        index += 1;
    }
    let config_path = if let Some(path) = config_arg {
        PathBuf::from(path)
    } else {
        let start = dir_arg
            .clone()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        match ProjectConfig::find_from(&start) {
            Some(path) => path,
            None => {
                let message = format!(
                    "no .precono/config.json found from {} (run precono init first)",
                    start.display()
                );
                if json_output {
                    let report = serde_json::json!({
                        "ok": false,
                        "schema_version": precono::SCHEMA_VERSION,
                        "errors": [message],
                        "warnings": []
                    });
                    println!("{}", canonical_json(&report));
                } else {
                    eprintln!("precono doctor: {message}");
                }
                return EXIT_INVALID;
            }
        }
    };
    let config = match ProjectConfig::load(&config_path, None) {
        Ok(config) => config,
        Err(message) => {
            if json_output {
                let report = serde_json::json!({
                    "ok": false,
                    "config": config_path.display().to_string(),
                    "schema_version": precono::SCHEMA_VERSION,
                    "errors": [message],
                    "warnings": []
                });
                println!("{}", canonical_json(&report));
            } else {
                eprintln!("precono doctor: {message}");
            }
            return EXIT_INVALID;
        }
    };
    let mut errors: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut check_reports: Vec<Value> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    let mut ok_count = 2usize;
    lines.push("precono doctor".to_string());
    lines.push(format!(
        "  schema: {} (ok; {} embedded targets)",
        precono::SCHEMA_VERSION,
        precono::EMBEDDED_SCHEMA_TARGETS.len()
    ));
    lines.push(format!("  config: {} (ok)", config.config_path.display()));
    for check in config.checks.values() {
        let cwd = match config.resolve_cwd(check) {
            Ok(cwd) => cwd,
            Err(message) => {
                let line = format!("check `{}`: {message}", check.name);
                errors.push(line.clone());
                lines.push(format!(
                    "  check {} ({}): error - {}",
                    check.name, check.preset, message
                ));
                check_reports.push(serde_json::json!({
                    "name": check.name,
                    "preset": check.preset,
                    "command": check.command,
                    "status": "error",
                    "message": message
                }));
                continue;
            }
        };
        let executable = find_executable(&check.command[0], &cwd);
        let (status, message) = match &executable {
            Some(path) => (
                "ok",
                format!("`{}` found at {}", check.command[0], path.display()),
            ),
            None => (
                "error",
                format!(
                    "command `{}` not found on PATH or relative to cwd",
                    check.command[0]
                ),
            ),
        };
        if status == "ok" {
            ok_count += 1;
        } else {
            errors.push(format!("check `{}`: {message}", check.name));
        }
        let mut report = serde_json::json!({
            "name": check.name,
            "preset": check.preset,
            "command": check.command,
            "status": status,
            "message": message
        });
        if let Some(path) = &executable {
            report["executable"] = serde_json::json!(path.display().to_string());
        }
        if let Some(adapter) = &check.adapter {
            report["adapter_format"] = serde_json::json!(adapter.format);
        }
        check_reports.push(report);
        lines.push(format!(
            "  check {} ({}): {} - {}",
            check.name, check.preset, status, message
        ));
    }
    let baseline_path = config.baseline_path();
    let (baseline_status, baseline_message) = if config.baseline.is_none()
        && !baseline_path.exists()
    {
        ("ok", "no baseline configured (optional)".to_string())
    } else if baseline_path.is_file() {
        ("ok", "baseline file exists".to_string())
    } else {
        let message = format!(
            "baseline file {} does not exist yet (create it with precono collect --merge --update-baseline)",
            baseline_path.display()
        );
        warnings.push(message.clone());
        ok_count += 1;
        ("warning", message)
    };
    if baseline_status == "ok" {
        ok_count += 1;
    }
    lines.push(format!(
        "  baseline: {} ({} - {})",
        baseline_path.display(),
        baseline_status,
        baseline_message
    ));
    let report = serde_json::json!({
        "ok": errors.is_empty(),
        "root": config.root_dir.display().to_string(),
        "config": config.config_path.display().to_string(),
        "schema_version": precono::SCHEMA_VERSION,
        "checks": check_reports,
        "baseline": {
            "path": baseline_path.display().to_string(),
            "status": baseline_status,
            "message": baseline_message
        },
        "errors": errors,
        "warnings": warnings
    });
    if json_output {
        println!("{}", canonical_json(&report));
    } else {
        for line in &lines {
            println!("{line}");
        }
        println!(
            "Summary: {} ok, {} error(s), {} warning(s)",
            ok_count,
            errors.len(),
            warnings.len()
        );
    }
    if errors.is_empty() {
        EXIT_OK
    } else {
        EXIT_INVALID
    }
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
    "Usage: precono collect [--merge] [--from FORMAT] [options] FILE...

Read JSON or JSONL inputs (bare messages, Diagnostics payloads or stream
envelopes) and merge all Diagnostic messages, in input order, into one
Diagnostics JSON payload. With --from, inputs are foreign artifacts instead:
sarif (SARIF 2.1.0 logs) or github-annotations (GitHub workflow command lines).

Options:
  --merge          Merge diagnostics from all inputs (required unless --from)
  --from FORMAT    Read foreign artifacts: sarif or github-annotations
  --profile FILE   Profile fragment JSON file (repeatable)
  --registry FILE  Profile-registry JSON file (repeatable)
  --strict         Strict registry validation (unknown/deprecated codes)
  --output FILE    Write the Diagnostics payload to FILE instead of stdout
  --baseline FILE  Compare against a Baseline JSON file; emit only new
  --update-baseline FILE  Write the updated baseline after the run
  --diff-out FILE  Write the BaselineDiff JSON to FILE
  --changed-files FILE  Restrict diagnostics to paths listed in FILE
  --diff-base REF  Restrict to `git diff --name-only REF...HEAD`
  --include-unchanged  Keep unchanged diagnostics when a baseline is given
  --max-classification LEVEL  Enforce a classification boundary
  --redaction-mode MODE       redact (default) or drop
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
    let mut from: Option<String> = None;
    let mut profile_paths: Vec<String> = Vec::new();
    let mut registry_paths: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    let mut output_path: Option<String> = None;
    let mut strict = false;
    let mut boundary = BoundaryOptions::new();
    let mut baseline = BaselineOptions::default();
    let mut index = 0;
    while index < args.len() {
        let handled = match parse_boundary_flag(args, &mut index, &mut boundary, "collect") {
            Ok(handled) => handled,
            Err(code) => return code,
        };
        if handled {
            index += 1;
            continue;
        }
        let handled = match parse_baseline_flag(args, &mut index, &mut baseline, "collect") {
            Ok(handled) => handled,
            Err(code) => return code,
        };
        if handled {
            index += 1;
            continue;
        }
        match args[index].as_str() {
            "--merge" => merge = true,
            "--from" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono collect: --from requires a FORMAT");
                    return EXIT_USAGE;
                };
                if value != "sarif" && value != "github-annotations" {
                    eprintln!("precono collect: unknown --from format `{value}`; expected sarif or github-annotations");
                    return EXIT_USAGE;
                }
                from = Some(value.clone());
            }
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
            other if other.starts_with('-') && other != "-" => {
                eprintln!("precono collect: unknown option: {other}");
                eprint!("{}", collect_usage());
                return EXIT_USAGE;
            }
            other => files.push(other.to_string()),
        }
        index += 1;
    }

    if (!merge && from.is_none()) || files.is_empty() {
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
        let text = match read_input_file(path) {
            Ok(text) => text,
            Err(message) => {
                eprintln!("precono collect: {message}");
                return EXIT_USAGE;
            }
        };
        if let Some(format) = &from {
            match format.as_str() {
                "sarif" => {
                    let documents = match parse_documents(path, &text) {
                        Ok(documents) => documents,
                        Err(message) => {
                            eprintln!("{message}");
                            failed = true;
                            continue;
                        }
                    };
                    for document in &documents {
                        let converted = from_sarif(document);
                        let Some(items) = converted.get("diagnostics").and_then(Value::as_array)
                        else {
                            errors
                                .push(format!("{path}: SARIF conversion produced no diagnostics"));
                            continue;
                        };
                        for item in items {
                            match Diagnostic::from_value(item) {
                                Ok(diagnostic) => diagnostics.push(diagnostic),
                                Err(errors_) => errors
                                    .push(format!("{path}: invalid SARIF diagnostic: {errors_}")),
                            }
                        }
                    }
                }
                "github-annotations" => match parse_github_annotations(&text) {
                    Ok(parsed) => diagnostics.extend(parsed),
                    Err(message) => errors.push(format!("{path}: {message}")),
                },
                other => {
                    eprintln!("precono collect: unknown --from format `{other}`");
                    return EXIT_USAGE;
                }
            }
        } else {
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

    let diagnostics = match apply_baseline_workflow(diagnostics, &baseline) {
        Ok(diagnostics) => diagnostics,
        Err(message) => {
            eprintln!("precono collect: {message}");
            return EXIT_USAGE;
        }
    };
    let diagnostics = match apply_boundary(diagnostics, &profiles, &boundary) {
        Ok(diagnostics) => diagnostics,
        Err(message) => {
            eprintln!("precono collect: {message}");
            return EXIT_USAGE;
        }
    };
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
    if let Err(message) = write_output_bytes(output_path.as_deref(), text.as_bytes()) {
        eprintln!("precono collect: {message}");
        return EXIT_USAGE;
    }
    EXIT_OK
}

#[derive(Debug, Clone)]
struct BoundaryOptions {
    max: Option<Classification>,
    mode: RedactionMode,
}

impl BoundaryOptions {
    fn new() -> Self {
        Self {
            max: None,
            mode: RedactionMode::Redact,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct BaselineOptions {
    baseline: Option<String>,
    update_baseline: Option<String>,
    diff_out: Option<String>,
    changed_files: Option<String>,
    diff_base: Option<String>,
    include_unchanged: bool,
}

fn read_input_file(path: &str) -> Result<String, String> {
    if path == "-" {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|error| format!("cannot read stdin: {error}"))?;
        Ok(text)
    } else {
        read_file(path)
    }
}

fn write_output_bytes(path: Option<&str>, bytes: &[u8]) -> Result<(), String> {
    match path {
        Some(path) => precono::workspace::write_atomic(std::path::Path::new(path), bytes),
        None => {
            let mut stdout = std::io::stdout().lock();
            stdout
                .write_all(bytes)
                .map_err(|error| format!("cannot write stdout: {error}"))?;
            stdout
                .flush()
                .map_err(|error| format!("cannot flush stdout: {error}"))
        }
    }
}

fn validate_diagnostics_with_profiles(
    diagnostics: &[Diagnostic],
    profiles: &[Value],
    strict: bool,
) -> Vec<String> {
    let mut errors = Vec::new();
    for (index, diagnostic) in diagnostics.iter().enumerate() {
        let violations = registry_validate("diagnostic", &diagnostic.to_value(), profiles, strict);
        for violation in violations {
            let pointer = if violation.pointer.is_empty() {
                "/".to_string()
            } else {
                violation.pointer.clone()
            };
            let mut line = format!(
                "precono: /diagnostics/{index}{pointer} [{}]",
                violation.keyword
            );
            if let Some(message) = &violation.message {
                line.push(' ');
                line.push_str(message);
            }
            errors.push(line);
        }
    }
    errors
}

fn apply_boundary(
    diagnostics: Vec<Diagnostic>,
    profiles: &[Value],
    options: &BoundaryOptions,
) -> Result<Vec<Diagnostic>, String> {
    let Some(max) = options.max else {
        return Ok(diagnostics);
    };
    let mut output = Vec::new();
    for diagnostic in diagnostics {
        let value = diagnostic.to_value();
        if let Some(processed) =
            apply_classification_boundary_value(&value, profiles, max, options.mode)
        {
            let parsed = Diagnostic::from_value(&processed)
                .map_err(|errors| format!("redacted diagnostic is invalid: {errors}"))?;
            output.push(parsed);
        }
    }
    Ok(output)
}

fn normalize_changed_path(path: &str) -> String {
    let mut value = path.trim();
    if let Some(rest) = value.strip_prefix("file://") {
        value = rest;
    }
    value.strip_prefix("./").unwrap_or(value).to_string()
}

fn load_changed_files(options: &BaselineOptions) -> Result<Option<Vec<String>>, String> {
    if options.changed_files.is_none() && options.diff_base.is_none() {
        return Ok(None);
    }
    let mut paths: BTreeSet<String> = BTreeSet::new();
    if let Some(file) = &options.changed_files {
        for line in read_input_file(file)?.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                paths.insert(normalize_changed_path(trimmed));
            }
        }
    }
    if let Some(base) = &options.diff_base {
        let spec = format!("{base}...HEAD");
        let output = Command::new("git")
            .args(["diff", "--name-only", &spec])
            .output()
            .map_err(|error| format!("cannot run git diff: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "git diff --name-only {spec} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                paths.insert(normalize_changed_path(trimmed));
            }
        }
    }
    Ok(Some(paths.into_iter().collect()))
}

fn filter_changed_files(diagnostics: Vec<Diagnostic>, changed: &[String]) -> Vec<Diagnostic> {
    let mut candidates: Vec<String> = Vec::new();
    for path in changed {
        let normalized = normalize_changed_path(path);
        if !candidates.contains(&normalized) {
            candidates.push(normalized.clone());
        }
        let dotted = format!("./{normalized}");
        if !candidates.contains(&dotted) {
            candidates.push(dotted);
        }
    }
    filter_by_artifacts(&diagnostics, &candidates)
}

fn apply_baseline_workflow(
    mut diagnostics: Vec<Diagnostic>,
    options: &BaselineOptions,
) -> Result<Vec<Diagnostic>, String> {
    let changed = load_changed_files(options)?;
    if options.baseline.is_none() && options.update_baseline.is_none() && options.diff_out.is_none()
    {
        return Ok(match changed {
            Some(changed) => filter_changed_files(diagnostics, &changed),
            None => diagnostics,
        });
    }
    let baseline_path = options
        .baseline
        .clone()
        .or_else(|| options.update_baseline.clone());
    let baseline = match &baseline_path {
        Some(path) if std::path::Path::new(path).exists() => {
            let text = read_input_file(path)?;
            let value = parse_json_document(path, &text)?;
            Baseline::from_value(&value)
                .map_err(|errors| format!("{path}: invalid baseline: {errors}"))?
        }
        _ => Baseline::new(BTreeMap::new()),
    };
    let diff = baseline.diff(&diagnostics, None);
    if let Some(path) = &options.diff_out {
        let mut text = canonical_json(&diff.to_value());
        text.push('\n');
        precono::workspace::write_atomic(std::path::Path::new(path), text.as_bytes())?;
    }
    if let Some(path) = &options.update_baseline {
        let updated = baseline.update(&diagnostics, None);
        let mut text = updated.to_json();
        text.push('\n');
        precono::workspace::write_atomic(std::path::Path::new(path), text.as_bytes())?;
    }
    if options.baseline.is_some() && !options.include_unchanged {
        let new_keys: BTreeSet<String> = diff.new.into_iter().collect();
        diagnostics.retain(|diagnostic| new_keys.contains(&precono::content_key(diagnostic, None)));
    }
    if let Some(changed) = changed {
        diagnostics = filter_changed_files(diagnostics, &changed);
    }
    Ok(diagnostics)
}

fn parse_boundary_flag(
    args: &[String],
    index: &mut usize,
    options: &mut BoundaryOptions,
    command: &str,
) -> Result<bool, i32> {
    match args[*index].as_str() {
        "--max-classification" => {
            *index += 1;
            let Some(value) = args.get(*index) else {
                eprintln!("precono {command}: --max-classification requires a LEVEL");
                return Err(EXIT_USAGE);
            };
            match value.parse::<Classification>() {
                Ok(level) => options.max = Some(level),
                Err(message) => {
                    eprintln!("precono {command}: {message}");
                    return Err(EXIT_USAGE);
                }
            }
            Ok(true)
        }
        "--redaction-mode" => {
            *index += 1;
            let Some(value) = args.get(*index) else {
                eprintln!("precono {command}: --redaction-mode requires redact or drop");
                return Err(EXIT_USAGE);
            };
            match value.parse::<RedactionMode>() {
                Ok(mode) => options.mode = mode,
                Err(message) => {
                    eprintln!("precono {command}: {message}");
                    return Err(EXIT_USAGE);
                }
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn parse_baseline_flag(
    args: &[String],
    index: &mut usize,
    options: &mut BaselineOptions,
    command: &str,
) -> Result<bool, i32> {
    let take = |index: &mut usize, name: &str| -> Result<String, i32> {
        *index += 1;
        args.get(*index).cloned().ok_or_else(|| {
            eprintln!("precono {command}: {name} requires a FILE");
            EXIT_USAGE
        })
    };
    match args[*index].as_str() {
        "--baseline" => {
            options.baseline = Some(take(index, "--baseline")?);
            Ok(true)
        }
        "--update-baseline" => {
            options.update_baseline = Some(take(index, "--update-baseline")?);
            Ok(true)
        }
        "--diff-out" => {
            options.diff_out = Some(take(index, "--diff-out")?);
            Ok(true)
        }
        "--changed-files" => {
            options.changed_files = Some(take(index, "--changed-files")?);
            Ok(true)
        }
        "--diff-base" => {
            options.diff_base = Some(take(index, "--diff-base")?);
            Ok(true)
        }
        "--include-unchanged" => {
            options.include_unchanged = true;
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn load_profiles_for_command(
    profile_paths: &[String],
    registry_paths: &[String],
    command: &str,
) -> Result<(Vec<Value>, bool), i32> {
    let mut failed = false;
    let mut paths = profile_paths.to_vec();
    paths.extend(registry_paths.iter().cloned());
    let loaded = match load_profiles(&paths) {
        Ok(loaded) => loaded,
        Err(message) => {
            eprintln!("precono {command}: {message}");
            return Err(EXIT_USAGE);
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
    Ok((loaded.profiles, failed))
}

fn run_usage() -> String {
    "Usage: precono run [options] -- COMMAND [ARGS...]
       precono run --check NAME [--check NAME]... [--config FILE]
       precono run --all-checks [--config FILE]

Run an existing tool without a shell and normalize its output into one
Precono Diagnostics payload on stdout (or --output FILE). Preserves the
tool's exit status when parsing succeeds.

Options:
  --preset NAME      Built-in output preset: cargo-json, clippy, sarif, gcc,
                     clang, eslint, ruff, mypy, pyright or go-vet
  --check NAME       Configured check from .precono/config.json (repeatable)
  --all-checks       Run every check in the project config
  --config FILE      Path to .precono/config.json (default: search upward)
  --profile FILE     Profile fragment JSON file (repeatable)
  --registry FILE    Profile-registry JSON file (repeatable)
  --strict           Strict registry validation (unknown/deprecated codes)
  --output FILE      Write the Diagnostics payload to FILE
  -h, --help         Show this help
"
    .to_string()
}

fn run_run(args: &[String]) -> i32 {
    let mut preset: Option<String> = None;
    let mut check_names: Vec<String> = Vec::new();
    let mut all_checks = false;
    let mut config_path: Option<String> = None;
    let mut profile_paths: Vec<String> = Vec::new();
    let mut registry_paths: Vec<String> = Vec::new();
    let mut strict = false;
    let mut output_path: Option<String> = None;
    let mut command: Vec<String> = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--preset" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono run: --preset requires a NAME");
                    return EXIT_USAGE;
                };
                preset = Some(value.clone());
            }
            "--check" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono run: --check requires a NAME");
                    return EXIT_USAGE;
                };
                check_names.push(value.clone());
            }
            "--all-checks" => all_checks = true,
            "--config" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono run: --config requires a FILE");
                    return EXIT_USAGE;
                };
                config_path = Some(value.clone());
            }
            "--profile" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono run: --profile requires a FILE");
                    return EXIT_USAGE;
                };
                profile_paths.push(value.clone());
            }
            "--registry" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono run: --registry requires a FILE");
                    return EXIT_USAGE;
                };
                registry_paths.push(value.clone());
            }
            "--strict" => strict = true,
            "--output" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono run: --output requires a FILE");
                    return EXIT_USAGE;
                };
                output_path = Some(value.clone());
            }
            "-h" | "--help" => {
                print!("{}", run_usage());
                return EXIT_OK;
            }
            "--" => {
                command = args[index + 1..].to_vec();
                break;
            }
            other if other.starts_with('-') => {
                eprintln!("precono run: unknown option: {other}");
                eprint!("{}", run_usage());
                return EXIT_USAGE;
            }
            other => {
                eprintln!("precono run: unexpected argument: {other} (use `--` before a command)");
                eprint!("{}", run_usage());
                return EXIT_USAGE;
            }
        }
        index += 1;
    }
    if preset.is_some() && (!check_names.is_empty() || all_checks) {
        eprintln!("precono run: --preset cannot be combined with --check or --all-checks");
        return EXIT_USAGE;
    }
    if all_checks && !check_names.is_empty() {
        eprintln!("precono run: --all-checks cannot be combined with --check");
        return EXIT_USAGE;
    }
    if preset.is_none() && check_names.is_empty() && !all_checks {
        eprint!("{}", run_usage());
        return EXIT_USAGE;
    }
    let limits = RunLimits::default();
    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    let mut exit_code = 0i32;
    if let Some(preset_name) = &preset {
        if command.is_empty() {
            eprintln!("precono run: --preset requires a command after `--`");
            return EXIT_USAGE;
        }
        let root = match std::env::current_dir() {
            Ok(root) => root,
            Err(error) => {
                eprintln!("precono run: cannot determine current directory: {error}");
                return EXIT_USAGE;
            }
        };
        let check = precono::CheckConfig {
            name: "command".to_string(),
            preset: preset_name.clone(),
            command,
            cwd: None,
            description: None,
            adapter: None,
        };
        let result = match run_check(&check, &root, &limits) {
            Ok(result) => result,
            Err(message) => {
                eprintln!("precono run: {message}");
                return EXIT_USAGE;
            }
        };
        if !result.passthrough.is_empty() {
            let _ = std::io::stderr().write_all(&result.passthrough);
        }
        diagnostics.extend(result.diagnostics);
        exit_code = result
            .exit_code
            .unwrap_or(if result.success { 0 } else { 1 });
    } else {
        let path = match config_path {
            Some(path) => std::path::PathBuf::from(path),
            None => match std::env::current_dir()
                .ok()
                .and_then(|cwd| ProjectConfig::find_from(&cwd))
            {
                Some(path) => path,
                None => {
                    eprintln!("precono run: no .precono/config.json found (use --config FILE or --preset)");
                    return EXIT_USAGE;
                }
            },
        };
        let config = match ProjectConfig::load(&path, None) {
            Ok(config) => config,
            Err(message) => {
                eprintln!("precono run: {message}");
                return EXIT_USAGE;
            }
        };
        let checks: Vec<precono::CheckConfig> = if all_checks {
            if config.checks.is_empty() {
                eprintln!(
                    "precono run: no checks are configured in {}",
                    config.config_path.display()
                );
                return EXIT_USAGE;
            }
            config.checks.values().cloned().collect()
        } else {
            let mut selected = Vec::new();
            for name in &check_names {
                match config.check(name) {
                    Ok(check) => selected.push(check.clone()),
                    Err(message) => {
                        eprintln!("precono run: {message}");
                        return EXIT_USAGE;
                    }
                }
            }
            selected
        };
        for check in &checks {
            let result = match run_check(check, &config.root_dir, &limits) {
                Ok(result) => result,
                Err(message) => {
                    eprintln!("precono run: {message}");
                    return EXIT_USAGE;
                }
            };
            if !result.passthrough.is_empty() {
                let _ = std::io::stderr().write_all(&result.passthrough);
            }
            diagnostics.extend(result.diagnostics);
            if exit_code == 0 {
                if let Some(code) = result.exit_code {
                    if code != 0 {
                        exit_code = code;
                    }
                } else if !result.success {
                    exit_code = 1;
                }
            }
        }
    }
    let (profiles, mut failed) =
        match load_profiles_for_command(&profile_paths, &registry_paths, "run") {
            Ok((profiles, failed)) => (profiles, failed),
            Err(code) => return code,
        };
    if !profiles.is_empty() {
        let errors = validate_diagnostics_with_profiles(&diagnostics, &profiles, strict);
        for error in errors {
            eprintln!("{error}");
            failed = true;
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
    let mut text = serde_json::to_string(&payload.to_value()).expect("diagnostics serializes");
    text.push('\n');
    if let Err(message) = write_output_bytes(output_path.as_deref(), text.as_bytes()) {
        eprintln!("precono run: {message}");
        return EXIT_USAGE;
    }
    exit_code
}

fn report_usage() -> String {
    "Usage: precono report --format FORMAT [options] FILE...

Read Precono JSON or JSONL inputs (or `-` for stdin) and render one report.

Options:
  --format FORMAT      text, agent, github-annotations, junit, checkstyle,
                       codeclimate, sarif, otlp-json or otlp-proto
  --budget N           Token budget for --format agent
  --output FILE        Write output to FILE instead of stdout
  --profile FILE       Profile fragment JSON file (repeatable)
  --registry FILE      Profile-registry JSON file (repeatable)
  --strict             Strict registry validation (unknown/deprecated codes)
  --baseline FILE      Compare against a Baseline JSON file; emit only new
  --update-baseline FILE  Write the updated baseline after the run
  --diff-out FILE      Write the BaselineDiff JSON to FILE
  --changed-files FILE  Restrict diagnostics to paths listed in FILE
  --diff-base REF      Restrict to `git diff --name-only REF...HEAD`
  --include-unchanged  Keep unchanged diagnostics when a baseline is given
  --max-classification LEVEL  Enforce a classification boundary
  --redaction-mode MODE       redact (default) or drop
  -h, --help           Show this help
"
    .to_string()
}

fn run_report(args: &[String]) -> i32 {
    let mut format: Option<ReportFormat> = None;
    let mut budget: Option<u64> = None;
    let mut output_path: Option<String> = None;
    let mut profile_paths: Vec<String> = Vec::new();
    let mut registry_paths: Vec<String> = Vec::new();
    let mut strict = false;
    let mut boundary = BoundaryOptions::new();
    let mut baseline = BaselineOptions::default();
    let mut files: Vec<String> = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let handled = match parse_boundary_flag(args, &mut index, &mut boundary, "report") {
            Ok(handled) => handled,
            Err(code) => return code,
        };
        if handled {
            index += 1;
            continue;
        }
        let handled = match parse_baseline_flag(args, &mut index, &mut baseline, "report") {
            Ok(handled) => handled,
            Err(code) => return code,
        };
        if handled {
            index += 1;
            continue;
        }
        match args[index].as_str() {
            "--format" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono report: --format requires a FORMAT");
                    return EXIT_USAGE;
                };
                match value.parse::<ReportFormat>() {
                    Ok(parsed) => format = Some(parsed),
                    Err(message) => {
                        eprintln!("precono report: {message}");
                        return EXIT_USAGE;
                    }
                }
            }
            "--budget" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono report: --budget requires an integer");
                    return EXIT_USAGE;
                };
                match value.parse::<u64>() {
                    Ok(parsed) => budget = Some(parsed),
                    Err(_) => {
                        eprintln!("precono report: --budget must be a non-negative integer");
                        return EXIT_USAGE;
                    }
                }
            }
            "--output" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono report: --output requires a FILE");
                    return EXIT_USAGE;
                };
                output_path = Some(value.clone());
            }
            "--profile" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono report: --profile requires a FILE");
                    return EXIT_USAGE;
                };
                profile_paths.push(value.clone());
            }
            "--registry" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("precono report: --registry requires a FILE");
                    return EXIT_USAGE;
                };
                registry_paths.push(value.clone());
            }
            "--strict" => strict = true,
            "-h" | "--help" => {
                print!("{}", report_usage());
                return EXIT_OK;
            }
            "--" => {
                files.extend(args[index + 1..].iter().cloned());
                break;
            }
            other if other.starts_with('-') && other != "-" => {
                eprintln!("precono report: unknown option: {other}");
                eprint!("{}", report_usage());
                return EXIT_USAGE;
            }
            other => files.push(other.to_string()),
        }
        index += 1;
    }
    let Some(format) = format else {
        eprint!("{}", report_usage());
        return EXIT_USAGE;
    };
    if files.is_empty() {
        eprint!("{}", report_usage());
        return EXIT_USAGE;
    }
    let (profiles, mut failed) =
        match load_profiles_for_command(&profile_paths, &registry_paths, "report") {
            Ok(result) => result,
            Err(code) => return code,
        };
    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    for path in &files {
        let text = match read_input_file(path) {
            Ok(text) => text,
            Err(message) => {
                eprintln!("precono report: {message}");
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
        let mut errors = Vec::new();
        for document in &documents {
            collect_value(path, document, &mut diagnostics, &mut errors);
        }
        for message in errors {
            eprintln!("{message}");
            failed = true;
        }
    }
    if !profiles.is_empty() {
        let errors = validate_diagnostics_with_profiles(&diagnostics, &profiles, strict);
        for error in errors {
            eprintln!("{error}");
            failed = true;
        }
    }
    if failed {
        return EXIT_INVALID;
    }
    let diagnostics = match apply_baseline_workflow(diagnostics, &baseline) {
        Ok(diagnostics) => diagnostics,
        Err(message) => {
            eprintln!("precono report: {message}");
            return EXIT_USAGE;
        }
    };
    let diagnostics = match apply_boundary(diagnostics, &profiles, &boundary) {
        Ok(diagnostics) => diagnostics,
        Err(message) => {
            eprintln!("precono report: {message}");
            return EXIT_USAGE;
        }
    };
    let bytes = match render_report(format, &diagnostics, budget) {
        Ok(bytes) => bytes,
        Err(message) => {
            eprintln!("precono report: {message}");
            return EXIT_USAGE;
        }
    };
    if let Err(message) = write_output_bytes(output_path.as_deref(), &bytes) {
        eprintln!("precono report: {message}");
        return EXIT_USAGE;
    }
    EXIT_OK
}

fn profile_usage() -> String {
    "Usage: precono profile COMMAND [options] FILE...
       precono profile validate [--json] FILE...
       precono profile digest FILE
       precono profile trust FILE --trusted-keys FILE [--revoked-keyids FILE] [--json]

Options:
  --json              Print machine-readable JSON
  --trusted-keys FILE JSON object mapping keyid to pinned profile digest
  --revoked-keyids FILE  JSON array of revoked key ids (or one per line)
  -h, --help          Show this help
"
    .to_string()
}

fn run_profile(args: &[String]) -> i32 {
    let Some(command) = args.first().map(String::as_str) else {
        eprint!("{}", profile_usage());
        return EXIT_USAGE;
    };
    if command == "-h" || command == "--help" {
        print!("{}", profile_usage());
        return EXIT_OK;
    }
    let rest = &args[1..];
    match command {
        "validate" => {
            let mut json_output = false;
            let mut files = Vec::new();
            for arg in rest {
                match arg.as_str() {
                    "--json" => json_output = true,
                    "-h" | "--help" => {
                        print!("{}", profile_usage());
                        return EXIT_OK;
                    }
                    other if other.starts_with('-') => {
                        eprintln!("precono profile validate: unknown option: {other}");
                        return EXIT_USAGE;
                    }
                    other => files.push(other.to_string()),
                }
            }
            if files.is_empty() {
                eprint!("{}", profile_usage());
                return EXIT_USAGE;
            }
            let mut failed = false;
            let mut report_files = Vec::new();
            for path in &files {
                let text = match read_input_file(path) {
                    Ok(text) => text,
                    Err(message) => {
                        eprintln!("precono profile validate: {message}");
                        return EXIT_USAGE;
                    }
                };
                let mut errors = Vec::new();
                match serde_json::from_str::<Value>(&text) {
                    Ok(value) => {
                        for violation in validate_profile(&value) {
                            failed = true;
                            let pointer = if violation.pointer.is_empty() {
                                "/".to_string()
                            } else {
                                violation.pointer.clone()
                            };
                            let message = violation.message.clone().unwrap_or_default();
                            if json_output {
                                errors.push(serde_json::json!({
                                    "pointer": pointer,
                                    "keyword": violation.keyword,
                                    "message": message
                                }));
                            } else {
                                println!("{} [{}] {}", pointer, violation.keyword, message);
                            }
                        }
                    }
                    Err(error) => {
                        failed = true;
                        let message = format!("{path}: invalid JSON: {error}");
                        if json_output {
                            errors.push(serde_json::json!({
                                "pointer": "",
                                "keyword": "parse",
                                "message": message
                            }));
                        } else {
                            eprintln!("{message}");
                        }
                    }
                }
                if json_output {
                    report_files.push(serde_json::json!({"file": path, "errors": errors}));
                }
            }
            if json_output {
                let value = serde_json::json!({"valid": !failed, "files": report_files});
                println!("{}", canonical_json(&value));
            }
            if failed {
                EXIT_INVALID
            } else {
                EXIT_OK
            }
        }
        "digest" => {
            let files: Vec<&String> = rest.iter().filter(|arg| !arg.starts_with('-')).collect();
            if files.len() != 1 {
                eprint!("{}", profile_usage());
                return EXIT_USAGE;
            }
            let path = files[0];
            let text = match read_input_file(path) {
                Ok(text) => text,
                Err(message) => {
                    eprintln!("precono profile digest: {message}");
                    return EXIT_USAGE;
                }
            };
            let value: Value = match serde_json::from_str(&text) {
                Ok(value) => value,
                Err(error) => {
                    eprintln!("{path}: invalid JSON: {error}");
                    return EXIT_INVALID;
                }
            };
            println!("{}", profile_digest(&value));
            EXIT_OK
        }
        "trust" => {
            let mut json_output = false;
            let mut trusted_keys_path: Option<String> = None;
            let mut revoked_path: Option<String> = None;
            let mut files: Vec<String> = Vec::new();
            let mut index = 0;
            while index < rest.len() {
                match rest[index].as_str() {
                    "--json" => json_output = true,
                    "--trusted-keys" => {
                        index += 1;
                        let Some(value) = rest.get(index) else {
                            eprintln!("precono profile trust: --trusted-keys requires a FILE");
                            return EXIT_USAGE;
                        };
                        trusted_keys_path = Some(value.clone());
                    }
                    "--revoked-keyids" => {
                        index += 1;
                        let Some(value) = rest.get(index) else {
                            eprintln!("precono profile trust: --revoked-keyids requires a FILE");
                            return EXIT_USAGE;
                        };
                        revoked_path = Some(value.clone());
                    }
                    "-h" | "--help" => {
                        print!("{}", profile_usage());
                        return EXIT_OK;
                    }
                    other if other.starts_with('-') => {
                        eprintln!("precono profile trust: unknown option: {other}");
                        return EXIT_USAGE;
                    }
                    other => files.push(other.to_string()),
                }
                index += 1;
            }
            let Some(trusted_path) = trusted_keys_path else {
                eprintln!("precono profile trust: --trusted-keys FILE is required");
                return EXIT_USAGE;
            };
            if files.len() != 1 {
                eprint!("{}", profile_usage());
                return EXIT_USAGE;
            }
            let text = match read_input_file(&files[0]) {
                Ok(text) => text,
                Err(message) => {
                    eprintln!("precono profile trust: {message}");
                    return EXIT_USAGE;
                }
            };
            let profile: Value = match serde_json::from_str(&text) {
                Ok(value) => value,
                Err(error) => {
                    eprintln!("{}: invalid JSON: {error}", files[0]);
                    return EXIT_INVALID;
                }
            };
            let trusted_text = match read_input_file(&trusted_path) {
                Ok(text) => text,
                Err(message) => {
                    eprintln!("precono profile trust: {message}");
                    return EXIT_USAGE;
                }
            };
            let trusted_value: Value = match serde_json::from_str(&trusted_text) {
                Ok(value) => value,
                Err(error) => {
                    eprintln!("{trusted_path}: invalid JSON: {error}");
                    return EXIT_INVALID;
                }
            };
            let Some(trusted_object) = trusted_value.as_object() else {
                eprintln!("{trusted_path}: expected a JSON object of keyid -> digest");
                return EXIT_INVALID;
            };
            let mut trusted = BTreeMap::new();
            for (key, value) in trusted_object {
                let Some(digest) = value.as_str() else {
                    eprintln!("{trusted_path}: each trusted digest must be a string");
                    return EXIT_INVALID;
                };
                trusted.insert(key.clone(), digest.to_string());
            }
            let mut revoked: Vec<String> = Vec::new();
            if let Some(path) = &revoked_path {
                let revoked_text = match read_input_file(path) {
                    Ok(text) => text,
                    Err(message) => {
                        eprintln!("precono profile trust: {message}");
                        return EXIT_USAGE;
                    }
                };
                match serde_json::from_str::<Value>(&revoked_text) {
                    Ok(Value::Array(items)) => {
                        for item in items {
                            match item.as_str() {
                                Some(value) => revoked.push(value.to_string()),
                                None => {
                                    eprintln!("{path}: revoked key ids must be strings");
                                    return EXIT_INVALID;
                                }
                            }
                        }
                    }
                    Ok(_) => {
                        eprintln!("{path}: expected a JSON array of key ids");
                        return EXIT_INVALID;
                    }
                    Err(_) => {
                        for line in revoked_text.lines() {
                            let trimmed = line.trim();
                            if !trimmed.is_empty() {
                                revoked.push(trimmed.to_string());
                            }
                        }
                    }
                }
            }
            let trust = profile_trust(&profile, &trusted, &revoked);
            if json_output {
                let value = serde_json::json!({
                    "trust": trust.as_str(),
                    "digest": profile_digest(&profile)
                });
                println!("{}", canonical_json(&value));
            } else {
                println!("{}", trust.as_str());
            }
            EXIT_OK
        }
        other => {
            eprintln!("precono profile: unknown command: {other}");
            eprint!("{}", profile_usage());
            EXIT_USAGE
        }
    }
}
