//! Tool runner and foreign-format normalizers used by `precono run`,
//! `precono collect --from`, the MCP workspace tools and the GitHub Action.

use crate::config::{AdapterConfig, CheckConfig};
use crate::diagnostic::Diagnostic;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const PRESET_NAMES: &[&str] = &[
    "cargo-json",
    "clippy",
    "sarif",
    "gcc",
    "clang",
    "eslint",
    "ruff",
    "mypy",
    "pyright",
    "go-vet",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputStream {
    Stdout,
    Stderr,
}

pub fn is_known_preset(name: &str) -> bool {
    PRESET_NAMES.contains(&name)
}

pub fn preset_stream(preset: &str) -> Option<OutputStream> {
    match preset {
        "cargo-json" | "clippy" | "sarif" | "eslint" | "ruff" | "mypy" | "pyright" | "go-vet" => {
            Some(OutputStream::Stdout)
        }
        "gcc" | "clang" => Some(OutputStream::Stderr),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunLimits {
    pub timeout: Option<Duration>,
    pub max_output_bytes: usize,
}

impl Default for RunLimits {
    fn default() -> Self {
        Self {
            timeout: None,
            max_output_bytes: 16 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandCapture {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: Option<i32>,
    pub success: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CheckRun {
    pub diagnostics: Vec<Diagnostic>,
    pub exit_code: Option<i32>,
    pub success: bool,
    /// The tool stream that was not parsed; callers may forward it to stderr.
    pub passthrough: Vec<u8>,
}

fn read_limited<R: Read>(mut reader: R, max: usize) -> std::io::Result<(Vec<u8>, bool)> {
    let mut out = Vec::new();
    let mut buffer = [0u8; 8192];
    let mut truncated = false;
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        if out.len() < max {
            let take = (max - out.len()).min(count);
            out.extend_from_slice(&buffer[..take]);
            if take < count {
                truncated = true;
            }
        } else {
            truncated = true;
        }
    }
    Ok((out, truncated))
}

/// Environment variables passed through to configured check commands.
///
/// Everything else (tokens, cloud credentials, API keys, CI secrets) is
/// dropped so an untrusted check command cannot exfiltrate the host
/// environment. Only toolchain and platform plumbing is inherited.
pub const SAFE_CHECK_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "TMPDIR",
    "TMP",
    "TEMP",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TERM",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    "CARGO_TARGET_DIR",
    "GOPATH",
    "GOMODCACHE",
    "GOCACHE",
    "GOENV",
    "VIRTUAL_ENV",
    "CONDA_PREFIX",
    "PYTHONPATH",
    "SystemRoot",
    "SYSTEMROOT",
    "WINDIR",
    "ComSpec",
    "COMSPEC",
    "PATHEXT",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "PROGRAMDATA",
];

fn build_check_command(program: &str, args: &[String], cwd: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in SAFE_CHECK_ENV {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
}

/// Execute an argv command without a shell, capturing both output streams.
/// The child environment is scrubbed to [`SAFE_CHECK_ENV`].
pub fn run_command(
    command: &[String],
    cwd: &Path,
    limits: &RunLimits,
) -> Result<CommandCapture, String> {
    let Some(program) = command.first() else {
        return Err("empty command".to_string());
    };
    let mut child = build_check_command(program, &command[1..], cwd)
        .spawn()
        .map_err(|error| format!("cannot run `{program}`: {error}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "cannot capture command stdout".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "cannot capture command stderr".to_string())?;
    let max = limits.max_output_bytes;
    let stdout_handle = std::thread::spawn(move || read_limited(stdout, max));
    let stderr_handle = std::thread::spawn(move || read_limited(stderr, max));

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if let Some(timeout) = limits.timeout {
                    if start.elapsed() >= timeout {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = stdout_handle.join();
                        let _ = stderr_handle.join();
                        return Err(format!(
                            "command `{program}` timed out after {} seconds",
                            timeout.as_secs()
                        ));
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("cannot wait for `{program}`: {error}"));
            }
        }
    };

    let (stdout, stdout_truncated) = stdout_handle
        .join()
        .map_err(|_| format!("stdout reader for `{program}` panicked"))?
        .map_err(|error| format!("cannot read stdout of `{program}`: {error}"))?;
    let (stderr, stderr_truncated) = stderr_handle
        .join()
        .map_err(|_| format!("stderr reader for `{program}` panicked"))?
        .map_err(|error| format!("cannot read stderr of `{program}`: {error}"))?;
    if stdout_truncated || stderr_truncated {
        return Err(format!(
            "command `{program}` output exceeded the {} byte limit",
            limits.max_output_bytes
        ));
    }
    Ok(CommandCapture {
        stdout,
        stderr,
        exit_code: status.code(),
        success: status.success(),
    })
}

fn resolve_check_cwd(check: &CheckConfig, root_dir: &Path) -> Result<std::path::PathBuf, String> {
    let root = crate::workspace::canonical_root(root_dir)?;
    let relative = check.cwd.as_deref().unwrap_or(".");
    let candidate = root.join(relative);
    let canonical = std::fs::canonicalize(&candidate).map_err(|error| {
        format!(
            "check `{}` cwd `{relative}` is not accessible: {error}",
            check.name
        )
    })?;
    if !canonical.starts_with(&root) {
        return Err(format!(
            "check `{}` cwd `{relative}` escapes the project root",
            check.name
        ));
    }
    if !canonical.is_dir() {
        return Err(format!(
            "check `{}` cwd `{relative}` is not a directory",
            check.name
        ));
    }
    Ok(canonical)
}

/// Execute one configured check and parse its output with its preset.
pub fn run_check(
    check: &CheckConfig,
    root_dir: &Path,
    limits: &RunLimits,
) -> Result<CheckRun, String> {
    let stream = if let Some(adapter) = &check.adapter {
        match adapter.stream.as_deref() {
            Some("stderr") => OutputStream::Stderr,
            _ => OutputStream::Stdout,
        }
    } else {
        preset_stream(&check.preset).ok_or_else(|| {
            format!(
                "check `{}` uses unknown preset `{}`; expected one of: {}",
                check.name,
                check.preset,
                PRESET_NAMES.join(", ")
            )
        })?
    };
    let cwd = resolve_check_cwd(check, root_dir)?;
    let capture = run_command(&check.command, &cwd, limits)?;
    let (primary, passthrough) = match stream {
        OutputStream::Stdout => (capture.stdout, capture.stderr),
        OutputStream::Stderr => (capture.stderr, capture.stdout),
    };
    let text = String::from_utf8_lossy(&primary);
    let diagnostics = match &check.adapter {
        Some(adapter) => parse_adapter_output(adapter, &text),
        None => parse_primary_output(&check.preset, &text),
    }
    .map_err(|error| format!("check `{}` ({}): {error}", check.name, check.preset))?;
    let diagnostics = relativize_artifacts(diagnostics, &cwd);
    let diagnostics = hydrate_line_column_fixes(diagnostics, &[cwd.as_path(), root_dir]);
    Ok(CheckRun {
        diagnostics,
        exit_code: capture.exit_code,
        success: capture.success,
        passthrough,
    })
}

fn relative_artifact(value: &str, cwd: &Path) -> Option<String> {
    let candidate = Path::new(value);
    if !candidate.is_absolute() {
        return None;
    }
    let relative = if let Ok(relative) = candidate.strip_prefix(cwd) {
        relative.to_path_buf()
    } else {
        let canonical = std::fs::canonicalize(candidate).ok()?;
        canonical.strip_prefix(cwd).ok()?.to_path_buf()
    };
    let text = relative.to_string_lossy().replace('\\', "/");
    if text.is_empty() || text == "." {
        None
    } else {
        Some(text)
    }
}

fn relativize_value(value: &mut Value, cwd: &Path) {
    match value {
        Value::Object(object) => {
            if let Some(artifact) = object.get("artifact").and_then(Value::as_str) {
                if let Some(relative) = relative_artifact(artifact, cwd) {
                    object.insert("artifact".to_string(), Value::String(relative));
                }
            }
            for child in object.values_mut() {
                relativize_value(child, cwd);
            }
        }
        Value::Array(items) => {
            for item in items {
                relativize_value(item, cwd);
            }
        }
        _ => {}
    }
}

/// Make absolute artifact paths inside the check working directory relative so
/// diagnostics, content keys and baselines are stable across machines.
fn relativize_artifacts(diagnostics: Vec<Diagnostic>, cwd: &Path) -> Vec<Diagnostic> {
    diagnostics
        .into_iter()
        .map(|diagnostic| {
            let mut value = diagnostic.to_value();
            relativize_value(&mut value, cwd);
            Diagnostic::from_value(&value).unwrap_or(diagnostic)
        })
        .collect()
}

fn line_column_offset(text: &str, position: &Map<String, Value>) -> Option<u64> {
    if let Some(offset) = position.get("offset").and_then(Value::as_u64) {
        return Some(offset);
    }
    let line = position.get("line").and_then(Value::as_u64)?;
    let column = position.get("column").and_then(Value::as_u64).unwrap_or(1);
    if line == 0 || column == 0 {
        return None;
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let line_index = (line - 1) as usize;
    if line_index >= lines.len() {
        return None;
    }
    let mut base = 0u64;
    for item in &lines[..line_index] {
        base += item.chars().count() as u64 + 1;
    }
    let target = lines[line_index].trim_end_matches('\r');
    let length = target.chars().count() as u64;
    if column > length + 1 {
        return None;
    }
    Some(base + column - 1)
}

/// Fill missing offset coordinates on fix edits from line/column ranges by
/// reading the artifact text from the workspace. The shared fix-applier
/// contract only applies offset edits; presets such as Ruff provide
/// line/column edits and gain offset ranges here when the file is available.
fn hydrate_line_column_fixes(diagnostics: Vec<Diagnostic>, roots: &[&Path]) -> Vec<Diagnostic> {
    let mut cache: BTreeMap<String, Option<String>> = BTreeMap::new();
    diagnostics
        .into_iter()
        .map(|diagnostic| {
            let mut value = diagnostic.to_value();
            let Some(edits) = value
                .get_mut("fix")
                .and_then(Value::as_object_mut)
                .and_then(|fix| fix.get_mut("edits"))
                .and_then(Value::as_array_mut)
            else {
                return diagnostic;
            };
            let mut changed = false;
            for edit in edits {
                let Some(location) = edit.get_mut("location").and_then(Value::as_object_mut) else {
                    continue;
                };
                let Some(artifact) = location
                    .get("artifact")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                else {
                    continue;
                };
                let Some(range) = location.get("range").and_then(Value::as_object).cloned() else {
                    continue;
                };
                let start = range.get("start").and_then(Value::as_object);
                let end = range.get("end").and_then(Value::as_object);
                let (Some(start), Some(end)) = (start, end) else {
                    continue;
                };
                if start.get("offset").is_some() && end.get("offset").is_some() {
                    continue;
                }
                let text = cache
                    .entry(artifact.clone())
                    .or_insert_with(|| {
                        roots.iter().find_map(|root| {
                            let (_key, path) =
                                crate::workspace::resolve_artifact(root, &artifact).ok()?;
                            std::fs::read_to_string(path).ok()
                        })
                    })
                    .as_ref()
                    .cloned();
                let Some(text) = text else {
                    continue;
                };
                let start_offset = line_column_offset(&text, start);
                let end_offset = line_column_offset(&text, end);
                let (Some(start_offset), Some(end_offset)) = (start_offset, end_offset) else {
                    continue;
                };
                if let Some(range_mut) = location.get_mut("range").and_then(Value::as_object_mut) {
                    if let Some(start_mut) =
                        range_mut.get_mut("start").and_then(Value::as_object_mut)
                    {
                        start_mut.insert("offset".to_string(), json!(start_offset));
                    }
                    if let Some(end_mut) = range_mut.get_mut("end").and_then(Value::as_object_mut) {
                        end_mut.insert("offset".to_string(), json!(end_offset));
                    }
                }
                changed = true;
            }
            if changed {
                Diagnostic::from_value(&value).unwrap_or(diagnostic)
            } else {
                diagnostic
            }
        })
        .collect()
}

/// Parse output for a named preset from whichever stream the preset reads.
pub fn parse_preset_output(
    preset: &str,
    stdout: &str,
    stderr: &str,
) -> Result<Vec<Diagnostic>, String> {
    let stream = preset_stream(preset).ok_or_else(|| {
        format!(
            "unknown preset `{preset}`; expected one of: {}",
            PRESET_NAMES.join(", ")
        )
    })?;
    let text = match stream {
        OutputStream::Stdout => stdout,
        OutputStream::Stderr => stderr,
    };
    parse_primary_output(preset, text)
}

fn parse_primary_output(preset: &str, text: &str) -> Result<Vec<Diagnostic>, String> {
    match preset {
        "cargo-json" | "clippy" => parse_cargo_json(text),
        "sarif" => parse_sarif_output(text),
        "gcc" => parse_gcc_clang_output(text, "gcc", "GCC"),
        "clang" => parse_gcc_clang_output(text, "clang", "CLANG"),
        "eslint" => parse_eslint_output(text),
        "ruff" => parse_ruff_output(text),
        "mypy" => parse_mypy_output(text),
        "pyright" => parse_pyright_output(text),
        "go-vet" => parse_go_vet_output(text),
        other => Err(format!("unknown preset `{other}`")),
    }
}

fn value_path<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = value;
    for segment in path.split('.') {
        current = current.get(segment)?;
    }
    Some(current)
}

fn adapter_string(entry: &Value, adapter: &AdapterConfig, field: &str) -> Option<String> {
    let path = adapter
        .fields
        .get(field)
        .map(String::as_str)
        .unwrap_or(field);
    let value = value_path(entry, path)?;
    match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn adapter_u64(entry: &Value, adapter: &AdapterConfig, field: &str) -> Option<u64> {
    let path = adapter
        .fields
        .get(field)
        .map(String::as_str)
        .unwrap_or(field);
    let value = value_path(entry, path)?;
    match value {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.parse::<u64>().ok(),
        _ => None,
    }
}

fn parse_adapter_output(adapter: &AdapterConfig, text: &str) -> Result<Vec<Diagnostic>, String> {
    let entries: Vec<Value> = match adapter.format.as_str() {
        "json" => {
            let value: Value = serde_json::from_str(text)
                .map_err(|error| format!("invalid adapter JSON: {error}"))?;
            let array = if let Some(items_path) = &adapter.items {
                value_path(&value, items_path).and_then(Value::as_array)
            } else if let Some(items) = value.as_array() {
                Some(items)
            } else {
                value
                    .get("diagnostics")
                    .or_else(|| value.get("results"))
                    .and_then(Value::as_array)
            };
            let array = array.ok_or_else(|| {
                "adapter JSON must be an array or use `items` to select an array path".to_string()
            })?;
            array.clone()
        }
        "jsonl" => {
            let mut entries = Vec::new();
            for (index, line) in text.lines().enumerate() {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let value: Value = serde_json::from_str(line).map_err(|error| {
                    format!("invalid adapter JSONL on line {}: {error}", index + 1)
                })?;
                entries.push(value);
            }
            entries
        }
        "regex" => {
            let pattern = adapter
                .pattern
                .as_deref()
                .ok_or_else(|| "regex adapter is missing a pattern".to_string())?;
            let regex = regex::Regex::new(pattern)
                .map_err(|error| format!("invalid adapter regex: {error}"))?;
            let group_names: Vec<String> = regex
                .capture_names()
                .flatten()
                .map(str::to_string)
                .collect();
            let mut entries = Vec::new();
            for line in text.lines() {
                let Some(captures) = regex.captures(line) else {
                    continue;
                };
                let mut object = Map::new();
                for name in &group_names {
                    if let Some(value) = captures.name(name) {
                        object.insert(name.clone(), Value::String(value.as_str().to_string()));
                    }
                }
                entries.push(Value::Object(object));
            }
            entries
        }
        other => return Err(format!("unknown adapter format `{other}`")),
    };
    let mut diagnostics = Vec::new();
    for entry in &entries {
        if !entry.is_object() {
            continue;
        }
        let source = adapter
            .source
            .clone()
            .unwrap_or_else(|| "custom".to_string());
        let prefix = adapter
            .code_prefix
            .clone()
            .unwrap_or_else(|| source.to_ascii_uppercase());
        let raw_code = adapter_string(entry, adapter, "code");
        let code = normalize_tool_code(&prefix, raw_code.as_deref(), "DIAGNOSTIC");
        let severity = match adapter_string(entry, adapter, "severity") {
            Some(value) => severity_from_text(&value),
            None => adapter.default_severity.as_deref().unwrap_or("warning"),
        };
        let message = adapter_string(entry, adapter, "message").unwrap_or_else(|| code.clone());
        let file = adapter_string(entry, adapter, "file");
        let location = location_value(
            file.as_deref(),
            adapter_u64(entry, adapter, "line"),
            adapter_u64(entry, adapter, "column"),
            adapter_u64(entry, adapter, "end_line"),
            adapter_u64(entry, adapter, "end_column"),
        );
        let notes_path = adapter
            .fields
            .get("notes")
            .map(String::as_str)
            .unwrap_or("notes");
        let notes = value_path(entry, notes_path)
            .map(|value| match value {
                Value::Array(items) => items
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|note| !note.is_empty())
                    .map(str::to_string)
                    .collect::<Vec<_>>(),
                Value::String(note) if !note.is_empty() => vec![note.clone()],
                _ => Vec::new(),
            })
            .unwrap_or_default();
        diagnostics.push(build_diagnostic(
            &source,
            code,
            severity,
            message,
            location,
            notes,
            metadata_with_raw(raw_code.as_deref()),
            None,
        )?);
    }
    Ok(diagnostics)
}

fn normalized_upper_token(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for character in raw.to_ascii_uppercase().chars() {
        if character.is_ascii_alphanumeric() {
            out.push(character);
        } else if !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').to_string()
}

/// Normalize a raw tool rule id to a schema-valid Precono code using the
/// tool's namespace prefix.
pub fn normalize_tool_code(prefix: &str, raw: Option<&str>, fallback: &str) -> String {
    let prefix = prefix.to_ascii_uppercase();
    let token = raw
        .map(normalized_upper_token)
        .filter(|value| !value.is_empty());
    match token {
        Some(token) if token.starts_with(&format!("{prefix}_")) => token,
        Some(token) => format!("{prefix}_{token}"),
        None => format!("{prefix}_{fallback}"),
    }
}

fn positive_u64(value: Option<&Value>) -> Option<u64> {
    value.and_then(Value::as_u64).filter(|value| *value >= 1)
}

fn location_value(
    artifact: Option<&str>,
    start_line: Option<u64>,
    start_column: Option<u64>,
    end_line: Option<u64>,
    end_column: Option<u64>,
) -> Option<Value> {
    let mut location = Map::new();
    if let Some(artifact) = artifact.filter(|value| !value.is_empty()) {
        location.insert("artifact".to_string(), Value::String(artifact.to_string()));
    }
    let mut start = Map::new();
    if let Some(line) = start_line {
        start.insert("line".to_string(), json!(line));
    }
    if let Some(column) = start_column {
        start.insert("column".to_string(), json!(column));
    }
    if !start.is_empty() {
        let mut end = Map::new();
        if let Some(line) = end_line.or(start_line) {
            end.insert("line".to_string(), json!(line));
        }
        if let Some(column) = end_column.or(start_column) {
            end.insert("column".to_string(), json!(column));
        }
        location.insert(
            "range".to_string(),
            json!({"start": Value::Object(start), "end": Value::Object(end)}),
        );
    }
    if location.is_empty() {
        None
    } else {
        Some(Value::Object(location))
    }
}

fn severity_from_text(level: &str) -> &'static str {
    match level.to_ascii_lowercase().as_str() {
        "error" | "fatal" | "critical" | "ice" => "error",
        "warning" | "warn" => "warning",
        "note" | "info" | "information" | "notice" => "info",
        "help" | "hint" | "remark" | "debug" | "trace" => "hint",
        _ => "warning",
    }
}

#[allow(clippy::too_many_arguments)]
fn build_diagnostic(
    source: &str,
    code: String,
    severity: &str,
    message: String,
    location: Option<Value>,
    notes: Vec<String>,
    metadata: Map<String, Value>,
    fix: Option<Value>,
) -> Result<Diagnostic, String> {
    let mut object = Map::new();
    object.insert(
        "schema_version".to_string(),
        Value::String(crate::SCHEMA_VERSION.to_string()),
    );
    object.insert("code".to_string(), Value::String(code));
    object.insert("severity".to_string(), Value::String(severity.to_string()));
    object.insert(
        "message".to_string(),
        Value::String(if message.trim().is_empty() {
            "diagnostic".to_string()
        } else {
            message
        }),
    );
    object.insert("source".to_string(), Value::String(source.to_string()));
    if let Some(location) = location {
        object.insert("location".to_string(), location);
    }
    if !notes.is_empty() {
        object.insert(
            "notes".to_string(),
            Value::Array(notes.into_iter().map(Value::String).collect()),
        );
    }
    if !metadata.is_empty() {
        object.insert("metadata".to_string(), Value::Object(metadata));
    }
    if let Some(fix) = fix {
        object.insert("fix".to_string(), fix);
    }
    let value = Value::Object(object);
    Diagnostic::from_value(&value)
        .map_err(|errors| format!("normalized diagnostic is invalid: {errors}"))
}

fn metadata_with_raw(raw: Option<&str>) -> Map<String, Value> {
    let mut metadata = Map::new();
    if let Some(raw) = raw.filter(|value| !value.is_empty()) {
        metadata.insert("raw_rule_id".to_string(), Value::String(raw.to_string()));
    }
    metadata
}

fn child_messages(value: &Value) -> Vec<String> {
    let mut notes = Vec::new();
    let Some(children) = value.get("children").and_then(Value::as_array) else {
        return notes;
    };
    for child in children {
        if let Some(message) = child.get("message").and_then(Value::as_str) {
            if !message.trim().is_empty() {
                notes.push(message.to_string());
            }
        }
    }
    notes
}

fn parse_cargo_json(text: &str) -> Result<Vec<Diagnostic>, String> {
    let mut diagnostics = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(line)
            .map_err(|error| format!("invalid cargo JSON on line {}: {error}", index + 1))?;
        let Some(object) = value.as_object() else {
            continue;
        };
        if object.get("reason").and_then(Value::as_str) == Some("compiler-message") {
            if let Some(message) = object.get("message") {
                diagnostics.push(map_rustc_message(message)?);
            }
        } else if object.get("$message_type").and_then(Value::as_str) == Some("diagnostic") {
            diagnostics.push(map_rustc_message(&value)?);
        }
    }
    Ok(diagnostics)
}

fn map_rustc_message(message: &Value) -> Result<Diagnostic, String> {
    let object = message
        .as_object()
        .ok_or_else(|| "rustc diagnostic message is not an object".to_string())?;
    let raw_code = object
        .get("code")
        .and_then(|code| code.get("code"))
        .and_then(Value::as_str)
        .or_else(|| object.get("code").and_then(Value::as_str))
        .filter(|value| !value.is_empty());
    let (source, prefix) = if raw_code.is_some_and(|raw| raw.starts_with("clippy::")) {
        ("clippy", "CLIPPY")
    } else {
        ("rustc", "RUSTC")
    };
    let code = normalize_tool_code(prefix, raw_code, "UNKNOWN");
    let level = object
        .get("level")
        .and_then(Value::as_str)
        .unwrap_or("warning");
    let severity = severity_from_text(level);
    let message_text = object
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let spans = object.get("spans").and_then(Value::as_array);
    let span = spans.and_then(|spans| {
        spans
            .iter()
            .find(|span| span.get("is_primary").and_then(Value::as_bool) == Some(true))
            .or_else(|| spans.first())
    });
    let location = span.and_then(|span| {
        let artifact = span.get("file_name").and_then(Value::as_str);
        let start_line = positive_u64(span.get("line_start"));
        let start_column = positive_u64(span.get("column_start"));
        let end_line = positive_u64(span.get("line_end"));
        let end_column = positive_u64(span.get("column_end"));
        location_value(artifact, start_line, start_column, end_line, end_column)
    });
    let notes = child_messages(message);
    build_diagnostic(
        source,
        code,
        severity,
        message_text,
        location,
        notes,
        metadata_with_raw(raw_code),
        None,
    )
}

fn parse_sarif_output(text: &str) -> Result<Vec<Diagnostic>, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("invalid SARIF JSON: {error}"))?;
    let converted = crate::from_sarif(&value);
    let items = converted
        .get("diagnostics")
        .and_then(Value::as_array)
        .ok_or_else(|| "SARIF conversion did not produce diagnostics".to_string())?;
    items
        .iter()
        .map(|item| {
            Diagnostic::from_value(item)
                .map_err(|errors| format!("SARIF diagnostic is invalid: {errors}"))
        })
        .collect()
}

fn parse_gcc_clang_output(
    text: &str,
    source: &str,
    prefix: &str,
) -> Result<Vec<Diagnostic>, String> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let trimmed = text.trim_start();
    if !trimmed.starts_with('{') && !trimmed.starts_with('[') {
        return parse_gcc_clang_text(text, source, prefix);
    }
    let value: Value = serde_json::from_str(text)
        .map_err(|error| format!("invalid {source} JSON diagnostics: {error}"))?;
    let entries = value
        .as_array()
        .or_else(|| value.get("diagnostics").and_then(Value::as_array))
        .ok_or_else(|| format!("{source} JSON diagnostics must be an array"))?;
    let mut diagnostics = Vec::new();
    for entry in entries {
        let Some(object) = entry.as_object() else {
            continue;
        };
        let kind = object
            .get("kind")
            .or_else(|| object.get("level"))
            .and_then(Value::as_str)
            .unwrap_or("warning");
        let severity = severity_from_text(kind);
        let message = object
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let option = object
            .get("option")
            .or_else(|| object.get("flag"))
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty());
        let fallback = normalized_upper_token(kind);
        let (code_prefix, code_raw) = match option {
            Some(option) if option.starts_with("-W") => (format!("{prefix}_W"), Some(&option[2..])),
            Some(option) => (prefix.to_string(), Some(option.trim_start_matches('-'))),
            None => (prefix.to_string(), None),
        };
        let code = normalize_tool_code(
            &code_prefix,
            code_raw,
            if fallback.is_empty() {
                "UNKNOWN"
            } else {
                &fallback
            },
        );
        let location = gcc_location(object);
        let notes = child_messages(entry);
        diagnostics.push(build_diagnostic(
            source,
            code,
            severity,
            message,
            location,
            notes,
            metadata_with_raw(option),
            None,
        )?);
    }
    Ok(diagnostics)
}

fn parse_gcc_clang_text(text: &str, source: &str, prefix: &str) -> Result<Vec<Diagnostic>, String> {
    struct Pending {
        kind: String,
        message: String,
        option: Option<String>,
        file: Option<String>,
        line: Option<u64>,
        column: Option<u64>,
        notes: Vec<String>,
    }
    let located = regex::Regex::new(
        r"^(?P<file>.+?):(?P<line>[0-9]+)(?::(?P<col>[0-9]+))?:\s*(?P<kind>fatal error|error|warning|note|remark):\s*(?P<msg>.*?)(?:\s+\[(?P<opt>-W[^\]]+)\])?$",
    )
    .map_err(|error| format!("compiler text pattern error: {error}"))?;
    let unlocated = regex::Regex::new(
        r"^(?P<program>[^:\s]+):\s*(?P<kind>fatal error|error|warning):\s*(?P<msg>.*)$",
    )
    .map_err(|error| format!("compiler text pattern error: {error}"))?;
    let mut pending: Vec<Pending> = Vec::new();
    for line in text.lines() {
        let line = line.trim_end();
        let caps = if let Some(caps) = located.captures(line) {
            caps
        } else if let Some(caps) = unlocated.captures(line) {
            caps
        } else {
            continue;
        };
        let kind = caps
            .name("kind")
            .map(|value| value.as_str().to_string())
            .unwrap_or_default();
        let message = caps
            .name("msg")
            .map(|value| value.as_str().trim().to_string())
            .unwrap_or_default();
        if kind == "note" || kind == "remark" {
            if let Some(last) = pending.last_mut() {
                if !message.is_empty() {
                    last.notes.push(message);
                }
            }
            continue;
        }
        let option = caps
            .name("opt")
            .map(|value| value.as_str().to_string())
            .filter(|value| !value.is_empty());
        let file = caps
            .name("file")
            .map(|value| value.as_str().trim().to_string())
            .filter(|value| !value.is_empty());
        let line_number = caps
            .name("line")
            .and_then(|value| value.as_str().parse::<u64>().ok());
        let column = caps
            .name("col")
            .and_then(|value| value.as_str().parse::<u64>().ok());
        pending.push(Pending {
            kind,
            message,
            option,
            file,
            line: line_number,
            column,
            notes: Vec::new(),
        });
    }
    let mut diagnostics = Vec::new();
    for entry in pending {
        let severity = severity_from_text(&entry.kind);
        let fallback = normalized_upper_token(&entry.kind);
        let (code_prefix, code_raw) = match entry.option.as_deref() {
            Some(option) if option.starts_with("-W") => (format!("{prefix}_W"), Some(&option[2..])),
            Some(option) => (prefix.to_string(), Some(option.trim_start_matches('-'))),
            None => (prefix.to_string(), None),
        };
        let code = normalize_tool_code(
            &code_prefix,
            code_raw,
            if fallback.is_empty() {
                "UNKNOWN"
            } else {
                &fallback
            },
        );
        let location = location_value(entry.file.as_deref(), entry.line, entry.column, None, None);
        diagnostics.push(build_diagnostic(
            source,
            code,
            severity,
            entry.message,
            location,
            entry.notes,
            metadata_with_raw(entry.option.as_deref()),
            None,
        )?);
    }
    Ok(diagnostics)
}

fn gcc_location(object: &Map<String, Value>) -> Option<Value> {
    let locations = object.get("locations").and_then(Value::as_array);
    let primary = locations.and_then(|locations| {
        locations
            .iter()
            .find(|location| location.get("caret").is_some() || location.get("file").is_some())
            .or_else(|| locations.first())
    });
    if let Some(location) = primary {
        let location = location.as_object()?;
        let caret = location
            .get("caret")
            .and_then(Value::as_object)
            .unwrap_or(location);
        let artifact = caret
            .get("file")
            .and_then(Value::as_str)
            .or_else(|| location.get("file").and_then(Value::as_str));
        let start_line =
            positive_u64(caret.get("line")).or_else(|| positive_u64(caret.get("line")));
        let start_column = positive_u64(caret.get("column"));
        let finish = location
            .get("finish")
            .or_else(|| location.get("end"))
            .and_then(Value::as_object);
        let end_line = finish.and_then(|finish| positive_u64(finish.get("line")));
        let end_column = finish.and_then(|finish| positive_u64(finish.get("column")));
        return location_value(artifact, start_line, start_column, end_line, end_column);
    }
    let artifact = object.get("file").and_then(Value::as_str);
    let start_line = positive_u64(object.get("line"));
    let start_column = positive_u64(object.get("column"));
    location_value(artifact, start_line, start_column, None, None)
}

fn parse_eslint_output(text: &str) -> Result<Vec<Diagnostic>, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("invalid ESLint JSON: {error}"))?;
    let results = match &value {
        Value::Array(items) => items.as_slice(),
        Value::Object(object) => object
            .get("results")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .ok_or_else(|| {
                "ESLint JSON must be an array or an object with `results`".to_string()
            })?,
        _ => return Err("ESLint JSON must be an array or an object with `results`".to_string()),
    };
    let mut diagnostics = Vec::new();
    for result in results {
        let Some(result) = result.as_object() else {
            continue;
        };
        let file_path = result.get("filePath").and_then(Value::as_str);
        let Some(messages) = result.get("messages").and_then(Value::as_array) else {
            continue;
        };
        for message in messages {
            let Some(message) = message.as_object() else {
                continue;
            };
            let fatal = message
                .get("fatal")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let raw_rule = message
                .get("ruleId")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty());
            let severity = if fatal {
                "error"
            } else {
                match message.get("severity") {
                    Some(Value::Number(number)) if number.as_u64() == Some(2) => "error",
                    Some(Value::Number(number)) if number.as_u64() == Some(1) => "warning",
                    Some(Value::String(text)) => severity_from_text(text),
                    _ => "warning",
                }
            };
            let fallback = if fatal { "FATAL" } else { "UNKNOWN" };
            let code = normalize_tool_code("ESLINT", raw_rule, fallback);
            let text = message
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let start_line = positive_u64(message.get("line"));
            let start_column = positive_u64(message.get("column"));
            let end_line = positive_u64(message.get("endLine"));
            let end_column = positive_u64(message.get("endColumn"));
            let location =
                location_value(file_path, start_line, start_column, end_line, end_column);
            diagnostics.push(build_diagnostic(
                "eslint",
                code,
                severity,
                text,
                location,
                Vec::new(),
                metadata_with_raw(raw_rule),
                None,
            )?);
        }
    }
    Ok(diagnostics)
}

fn parse_ruff_output(text: &str) -> Result<Vec<Diagnostic>, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("invalid Ruff JSON: {error}"))?;
    let entries = match &value {
        Value::Array(items) => items.as_slice(),
        Value::Object(object) => object
            .get("diagnostics")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .ok_or_else(|| "Ruff JSON must be an array".to_string())?,
        _ => return Err("Ruff JSON must be an array".to_string()),
    };
    let mut diagnostics = Vec::new();
    for entry in entries {
        let Some(entry) = entry.as_object() else {
            continue;
        };
        let raw_code = entry
            .get("code")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty());
        let code = normalize_tool_code("RUFF", raw_code, "UNKNOWN");
        let severity = entry
            .get("severity")
            .and_then(Value::as_str)
            .map(severity_from_text)
            .unwrap_or("warning");
        let message = entry
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let filename = entry.get("filename").and_then(Value::as_str);
        let start = entry.get("location").and_then(Value::as_object);
        let end = entry.get("end_location").and_then(Value::as_object);
        let start_line = start.and_then(|point| positive_u64(point.get("row")));
        let start_column = start.and_then(|point| positive_u64(point.get("column")));
        let end_line = end.and_then(|point| positive_u64(point.get("row")));
        let end_column = end.and_then(|point| positive_u64(point.get("column")));
        let location = location_value(filename, start_line, start_column, end_line, end_column);
        let fix = ruff_fix(entry, filename);
        diagnostics.push(build_diagnostic(
            "ruff",
            code,
            severity,
            message,
            location,
            Vec::new(),
            metadata_with_raw(raw_code),
            fix,
        )?);
    }
    Ok(diagnostics)
}

fn ruff_fix(entry: &Map<String, Value>, filename: Option<&str>) -> Option<Value> {
    let fix = entry.get("fix")?.as_object()?;
    let edits = fix.get("edits")?.as_array()?;
    if edits.is_empty() {
        return None;
    }
    let applicability = match fix.get("applicability").and_then(Value::as_str) {
        Some("safe") => "safe",
        Some("unsafe") => "unsafe",
        _ => "manual",
    };
    let mut mapped_edits = Vec::new();
    for edit in edits {
        let Some(edit) = edit.as_object() else {
            continue;
        };
        let Some(start) = edit.get("location").and_then(Value::as_object) else {
            continue;
        };
        let end = edit.get("end_location").and_then(Value::as_object);
        let start_line = positive_u64(start.get("row"))?;
        let start_column = positive_u64(start.get("column"));
        let end_line = end.and_then(|point| positive_u64(point.get("row")));
        let end_column = end.and_then(|point| positive_u64(point.get("column")));
        let location = location_value(
            filename,
            Some(start_line),
            start_column,
            end_line,
            end_column,
        )?;
        let content = edit.get("content").and_then(Value::as_str).unwrap_or("");
        let mut mapped = Map::new();
        mapped.insert("location".to_string(), location);
        if !content.is_empty() {
            mapped.insert(
                "replacement".to_string(),
                Value::String(content.to_string()),
            );
        }
        mapped_edits.push(Value::Object(mapped));
    }
    if mapped_edits.is_empty() {
        return None;
    }
    let mut value = Map::new();
    value.insert(
        "applicability".to_string(),
        Value::String(applicability.to_string()),
    );
    if let Some(message) = fix.get("message").and_then(Value::as_str) {
        value.insert("rationale".to_string(), Value::String(message.to_string()));
    }
    value.insert("edits".to_string(), Value::Array(mapped_edits));
    Some(Value::Object(value))
}

fn parse_mypy_output(text: &str) -> Result<Vec<Diagnostic>, String> {
    let entries: Vec<Value> = match serde_json::from_str::<Value>(text) {
        Ok(Value::Array(items)) => items,
        Ok(Value::Object(object)) => {
            if object.contains_key("file") && object.contains_key("message") {
                vec![Value::Object(object)]
            } else if let Some(items) = object.get("diagnostics").and_then(Value::as_array) {
                items.clone()
            } else {
                return Err("mypy JSON must be an array, object or JSONL lines".to_string());
            }
        }
        Err(_) => {
            let mut entries = Vec::new();
            for (index, line) in text.lines().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                let value: Value = serde_json::from_str(line)
                    .map_err(|error| format!("invalid mypy JSON on line {}: {error}", index + 1))?;
                entries.push(value);
            }
            entries
        }
        Ok(_) => return Err("mypy JSON must be an object or array".to_string()),
    };
    let mut diagnostics = Vec::new();
    for entry in &entries {
        let Some(entry) = entry.as_object() else {
            continue;
        };
        let raw_code = entry
            .get("code")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty());
        let severity = entry
            .get("severity")
            .and_then(Value::as_str)
            .map(severity_from_text)
            .unwrap_or("error");
        let fallback = normalized_upper_token(severity);
        let code = normalize_tool_code(
            "MYPY",
            raw_code,
            if fallback.is_empty() {
                "UNKNOWN"
            } else {
                &fallback
            },
        );
        let message = entry
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let file = entry.get("file").and_then(Value::as_str);
        let start_line = positive_u64(entry.get("line"));
        let start_column = entry
            .get("column")
            .and_then(Value::as_u64)
            .map(|value| value.saturating_add(1));
        let end_line = positive_u64(entry.get("end_line"));
        let end_column = entry
            .get("end_column")
            .and_then(Value::as_u64)
            .map(|value| value.saturating_add(1));
        let location = location_value(file, start_line, start_column, end_line, end_column);
        let mut notes = Vec::new();
        if let Some(hint) = entry.get("hint").and_then(Value::as_str) {
            if !hint.trim().is_empty() {
                notes.push(hint.to_string());
            }
        }
        diagnostics.push(build_diagnostic(
            "mypy",
            code,
            severity,
            message,
            location,
            notes,
            metadata_with_raw(raw_code),
            None,
        )?);
    }
    Ok(diagnostics)
}

fn parse_pyright_output(text: &str) -> Result<Vec<Diagnostic>, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("invalid pyright JSON: {error}"))?;
    let entries = value
        .get("generalDiagnostics")
        .and_then(Value::as_array)
        .or_else(|| value.as_array())
        .ok_or_else(|| "pyright JSON must contain generalDiagnostics".to_string())?;
    let mut diagnostics = Vec::new();
    for entry in entries {
        let Some(entry) = entry.as_object() else {
            continue;
        };
        let raw_rule = entry
            .get("rule")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty());
        let code = normalize_tool_code("PYRIGHT", raw_rule, "UNKNOWN");
        let severity = entry
            .get("severity")
            .and_then(Value::as_str)
            .map(severity_from_text)
            .unwrap_or("error");
        let message = entry
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let file = entry.get("file").and_then(Value::as_str);
        let range = entry.get("range").and_then(Value::as_object);
        let start = range
            .and_then(|range| range.get("start"))
            .and_then(Value::as_object);
        let end = range
            .and_then(|range| range.get("end"))
            .and_then(Value::as_object);
        let convert = |point: Option<&Map<String, Value>>, key: &str| {
            point
                .and_then(|point| point.get(key))
                .and_then(Value::as_u64)
                .map(|value| value.saturating_add(1))
        };
        let start_line = convert(start, "line");
        let start_column = convert(start, "character");
        let end_line = convert(end, "line");
        let end_column = convert(end, "character");
        let location = location_value(file, start_line, start_column, end_line, end_column);
        diagnostics.push(build_diagnostic(
            "pyright",
            code,
            severity,
            message,
            location,
            Vec::new(),
            metadata_with_raw(raw_rule),
            None,
        )?);
    }
    Ok(diagnostics)
}

fn parse_position(text: &str) -> Option<(&str, u64, u64)> {
    let mut parts = text.rsplitn(3, ':');
    let column = parts.next()?.parse::<u64>().ok()?;
    let line = parts.next()?.parse::<u64>().ok()?;
    let file = parts.next()?;
    if file.is_empty() || line == 0 || column == 0 {
        return None;
    }
    Some((file, line, column))
}

fn parse_go_vet_output(text: &str) -> Result<Vec<Diagnostic>, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("invalid go vet JSON: {error}"))?;
    let Some(packages) = value.as_object() else {
        return Err("go vet JSON must be an object keyed by package".to_string());
    };
    let mut package_names: Vec<&String> = packages.keys().collect();
    package_names.sort();
    let mut diagnostics = Vec::new();
    for package_name in package_names {
        let Some(analyzers) = packages[package_name].as_object() else {
            continue;
        };
        let mut analyzer_names: Vec<&String> = analyzers.keys().collect();
        analyzer_names.sort();
        for analyzer_name in analyzer_names {
            let Some(entries) = analyzers[analyzer_name].as_array() else {
                continue;
            };
            let code = normalize_tool_code("GO_VET", Some(analyzer_name), "UNKNOWN");
            for entry in entries {
                let Some(entry) = entry.as_object() else {
                    continue;
                };
                let message = entry
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let position = entry.get("posn").and_then(Value::as_str);
                let (artifact, start_line, start_column) = position
                    .and_then(parse_position)
                    .map(|(file, line, column)| (Some(file), Some(line), Some(column)))
                    .unwrap_or((None, None, None));
                let end = entry
                    .get("end")
                    .and_then(Value::as_str)
                    .and_then(parse_position);
                let (end_line, end_column) = match end {
                    Some((_, line, column)) => (Some(line), Some(column)),
                    None => (None, None),
                };
                let location =
                    location_value(artifact, start_line, start_column, end_line, end_column);
                diagnostics.push(build_diagnostic(
                    "go_vet",
                    code.clone(),
                    "warning",
                    message,
                    location,
                    Vec::new(),
                    metadata_with_raw(Some(analyzer_name)),
                    None,
                )?);
            }
        }
    }
    Ok(diagnostics)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let high = (bytes[index + 1] as char).to_digit(16);
            let low = (bytes[index + 2] as char).to_digit(16);
            if let (Some(high), Some(low)) = (high, low) {
                out.push(((high << 4) | low) as u8);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parse GitHub Actions workflow-command annotations (`::error`, `::warning`,
/// `::notice`) into Precono diagnostics.
pub fn parse_github_annotations(text: &str) -> Result<Vec<Diagnostic>, String> {
    let mut diagnostics = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        let Some(rest) = line.strip_prefix("::") else {
            continue;
        };
        let Some((header, message_text)) = rest.split_once("::") else {
            continue;
        };
        let mut parts = header.splitn(2, ' ');
        let command = parts.next().unwrap_or("");
        let severity = match command {
            "error" => "error",
            "warning" => "warning",
            "notice" => "info",
            _ => continue,
        };
        let props_text = parts.next().unwrap_or("");
        let mut file: Option<String> = None;
        let mut line_no: Option<u64> = None;
        let mut column: Option<u64> = None;
        let mut end_line: Option<u64> = None;
        let mut end_column: Option<u64> = None;
        let mut title: Option<String> = None;
        for prop in props_text.split(',') {
            let Some((key, value)) = prop.split_once('=') else {
                continue;
            };
            let value = percent_decode(value);
            match key {
                "file" if !value.is_empty() => file = Some(value),
                "line" => line_no = value.parse::<u64>().ok().filter(|value| *value >= 1),
                "col" => column = value.parse::<u64>().ok().filter(|value| *value >= 1),
                "endLine" => end_line = value.parse::<u64>().ok().filter(|value| *value >= 1),
                "endColumn" => end_column = value.parse::<u64>().ok().filter(|value| *value >= 1),
                "title" if !value.is_empty() => title = Some(value),
                _ => {}
            }
        }
        let message = percent_decode(message_text);
        let code = normalize_tool_code("GITHUB", title.as_deref(), "ANNOTATION");
        let location = location_value(file.as_deref(), line_no, column, end_line, end_column);
        diagnostics.push(build_diagnostic(
            "github",
            code,
            severity,
            message,
            location,
            Vec::new(),
            metadata_with_raw(title.as_deref()),
            None,
        )?);
    }
    Ok(diagnostics)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_tool_codes() {
        assert_eq!(
            normalize_tool_code("RUSTC", Some("E0308"), "UNKNOWN"),
            "RUSTC_E0308"
        );
        assert_eq!(
            normalize_tool_code("CLIPPY", Some("clippy::needless_return"), "UNKNOWN"),
            "CLIPPY_NEEDLESS_RETURN"
        );
        assert_eq!(
            normalize_tool_code("ESLINT", Some("no-unused-vars"), "UNKNOWN"),
            "ESLINT_NO_UNUSED_VARS"
        );
        assert_eq!(normalize_tool_code("RUFF", None, "UNKNOWN"), "RUFF_UNKNOWN");
    }

    #[test]
    fn parses_github_annotations() {
        let diagnostics = parse_github_annotations(
            "::error file=src/a.rs,line=2,col=3,endLine=2,endColumn=5,title=unused%20var::bad%0Athing\nplain\n::notice::hello%2C world\n",
        )
        .unwrap();
        assert_eq!(diagnostics.len(), 2);
        assert_eq!(diagnostics[0].source, "github");
        assert_eq!(diagnostics[0].code, "GITHUB_UNUSED_VAR");
        assert_eq!(diagnostics[0].severity.as_str(), "error");
        assert_eq!(diagnostics[0].message, "bad\nthing");
        assert_eq!(diagnostics[1].severity.as_str(), "info");
        assert_eq!(diagnostics[1].message, "hello, world");
    }

    #[test]
    fn parses_go_vet_fixture() {
        let diagnostics = parse_go_vet_output(
            r#"{"example.com/t":{"printf":[{"posn":"/tmp/a.go:3:26","end":"/tmp/a.go:3:28","message":"bad printf"}]}}"#,
        )
        .unwrap();
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].source, "go_vet");
        assert_eq!(diagnostics[0].code, "GO_VET_PRINTF");
    }
}
