//! Small helpers shared by the `precono` and `preconod` binaries (included
//! with `#[path]`; intentionally not part of the library API).
#![allow(dead_code)]

use ::precono::{validate_profile, ValidationError};
use serde_json::Value;

pub const EXIT_OK: i32 = 0;
pub const EXIT_INVALID: i32 = 1;
pub const EXIT_USAGE: i32 = 2;

/// Format one validation violation as `path: /pointer [keyword] message`.
pub fn format_violation(path: &str, violation: &ValidationError) -> String {
    let pointer = if violation.pointer.is_empty() {
        "/"
    } else {
        violation.pointer.as_str()
    };
    let mut line = format!("{path}: {pointer} [{}]", violation.keyword);
    if let Some(message) = &violation.message {
        line.push(' ');
        line.push_str(message);
    }
    line
}

/// Read a file, reporting the IO error with the path.
pub fn read_file(path: &str) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|error| format!("cannot read {path}: {error}"))
}

/// Parse one JSON document, reporting the path on syntax errors.
pub fn parse_json_document(path: &str, text: &str) -> Result<Value, String> {
    serde_json::from_str(text).map_err(|error| format!("{path}: invalid JSON: {error}"))
}

/// Parse a JSON document or a JSONL stream (one JSON document per non-blank
/// line) into a list of values.
pub fn parse_documents(path: &str, text: &str) -> Result<Vec<Value>, String> {
    if let Ok(value) = serde_json::from_str::<Value>(text) {
        return Ok(vec![value]);
    }
    let mut documents = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let value = serde_json::from_str::<Value>(line)
            .map_err(|error| format!("{path}: invalid JSON on line {}: {error}", index + 1))?;
        documents.push(value);
    }
    Ok(documents)
}

/// Profile fragments held in one JSON document: a single fragment, an array
/// of fragments, or a registry object with a `profiles` map or array.
pub fn profile_fragments(document: &Value) -> Vec<Value> {
    match document {
        Value::Array(items) => items.clone(),
        Value::Object(object) if object.contains_key("profiles") => match &object["profiles"] {
            Value::Object(map) => map.values().cloned().collect(),
            Value::Array(items) => items.clone(),
            _ => vec![document.clone()],
        },
        _ => vec![document.clone()],
    }
}

/// Result of loading profile files: the fragments to register, the profile
/// lint violations to report and the JSON parse errors (non-fatal, mark the
/// run failed).
pub struct LoadedProfiles {
    pub profiles: Vec<Value>,
    pub violations: Vec<(String, ValidationError)>,
    pub json_errors: Vec<String>,
}

/// Load profile fragments from file paths. IO errors are returned as `Err`
/// (exit code 2); JSON parse errors are collected in `json_errors`.
pub fn load_profiles(paths: &[String]) -> Result<LoadedProfiles, String> {
    let mut loaded = LoadedProfiles {
        profiles: Vec::new(),
        violations: Vec::new(),
        json_errors: Vec::new(),
    };
    for path in paths {
        let text = read_file(path)?;
        let document = match serde_json::from_str::<Value>(&text) {
            Ok(document) => document,
            Err(error) => {
                loaded
                    .json_errors
                    .push(format!("{path}: invalid JSON: {error}"));
                continue;
            }
        };
        for fragment in profile_fragments(&document) {
            for violation in validate_profile(&fragment) {
                loaded.violations.push((path.clone(), violation));
            }
            loaded.profiles.push(fragment);
        }
    }
    Ok(loaded)
}

/// Supported sink output formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SinkFormat {
    Text,
    Jsonl,
    Sarif,
    Otlp,
}

/// Where a sink writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SinkTarget {
    Stdout,
    Stderr,
    File(String),
}

/// A parsed `format://target` sink URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SinkSpec {
    pub format: SinkFormat,
    pub target: SinkTarget,
    pub uri: String,
}

/// Parse a sink URI: `text://`, `jsonl://`, `sarif://` or `otlp://` with a
/// target of `stdout`, `stderr` or a file path.
pub fn parse_sink(uri: &str) -> Result<SinkSpec, String> {
    let Some((scheme, rest)) = uri.split_once("://") else {
        return Err(format!("invalid sink URI: {uri}"));
    };
    let format = match scheme {
        "text" => SinkFormat::Text,
        "jsonl" => SinkFormat::Jsonl,
        "sarif" => SinkFormat::Sarif,
        "otlp" => SinkFormat::Otlp,
        other => return Err(format!("unknown sink scheme: {other}")),
    };
    let target = match rest {
        "stdout" => SinkTarget::Stdout,
        "stderr" => SinkTarget::Stderr,
        "" => return Err(format!("sink URI has no target: {uri}")),
        path => SinkTarget::File(path.to_string()),
    };
    Ok(SinkSpec {
        format,
        target,
        uri: uri.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sink_uris() {
        let sink = parse_sink("text://stdout").unwrap();
        assert_eq!(sink.format, SinkFormat::Text);
        assert_eq!(sink.target, SinkTarget::Stdout);
        let sink = parse_sink("jsonl:///tmp/out.jsonl").unwrap();
        assert_eq!(sink.format, SinkFormat::Jsonl);
        assert_eq!(sink.target, SinkTarget::File("/tmp/out.jsonl".to_string()));
        assert!(parse_sink("nope://stdout").is_err());
        assert!(parse_sink("text://").is_err());
        assert!(parse_sink("text:stdout").is_err());
    }

    #[test]
    fn profile_fragments_shapes() {
        assert_eq!(
            profile_fragments(&serde_json::json!({"profile": "x"})).len(),
            1
        );
        assert_eq!(
            profile_fragments(&serde_json::json!([{"profile": "x"}, {"profile": "y"}])).len(),
            2
        );
        assert_eq!(
            profile_fragments(&serde_json::json!({
                "profiles": {"x": {"profile": "x"}, "y": {"profile": "y"}}
            }))
            .len(),
            2
        );
    }
}
