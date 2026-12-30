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
    OtlpHttp,
    /// OTLP/HTTP with a protobuf `ExportLogsServiceRequest` body.
    OtlpProto,
    Agent,
    GithubAnnotations,
    Junit,
    Checkstyle,
    Codeclimate,
}

fn sink_format_for_scheme(scheme: &str) -> Option<SinkFormat> {
    match scheme {
        "text" => Some(SinkFormat::Text),
        "jsonl" => Some(SinkFormat::Jsonl),
        "sarif" => Some(SinkFormat::Sarif),
        "otlp" => Some(SinkFormat::Otlp),
        "agent" => Some(SinkFormat::Agent),
        "github-annotations" => Some(SinkFormat::GithubAnnotations),
        "junit" => Some(SinkFormat::Junit),
        "checkstyle" => Some(SinkFormat::Checkstyle),
        "codeclimate" => Some(SinkFormat::Codeclimate),
        _ => None,
    }
}

/// Where a sink writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SinkTarget {
    Stdout,
    Stderr,
    File(String),
    /// An `otlp-http://HOST:PORT[/path]` endpoint.
    Http {
        authority: String,
        path: String,
    },
}

/// A parsed `format://target` sink URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SinkSpec {
    pub format: SinkFormat,
    pub target: SinkTarget,
    pub uri: String,
}

fn parse_http_sink(uri: &str, rest: &str, format: SinkFormat) -> Result<SinkSpec, String> {
    if rest.is_empty() {
        return Err(format!("sink URI has no target: {uri}"));
    }
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) if !path.is_empty() => (authority, format!("/{path}")),
        Some((authority, _)) => (authority, "/v1/logs".to_string()),
        None => (rest, "/v1/logs".to_string()),
    };
    validate_http_authority(authority, uri)?;
    Ok(SinkSpec {
        format,
        target: SinkTarget::Http {
            authority: authority.to_string(),
            path,
        },
        uri: uri.to_string(),
    })
}

fn validate_http_authority(authority: &str, uri: &str) -> Result<(), String> {
    if authority.is_empty() {
        return Err(format!("otlp-http sink URI has no host: {uri}"));
    }
    let port_text = if let Some(rest) = authority.strip_prefix('[') {
        let Some((host, port)) = rest.split_once("]:") else {
            return Err(format!("invalid otlp-http sink URI: {uri}"));
        };
        if host.is_empty() {
            return Err(format!("invalid otlp-http sink URI: {uri}"));
        }
        port
    } else {
        let Some((host, port)) = authority.rsplit_once(':') else {
            return Err(format!("otlp-http sink URI requires HOST:PORT: {uri}"));
        };
        if host.is_empty() {
            return Err(format!("invalid otlp-http sink URI: {uri}"));
        }
        port
    };
    if !matches!(port_text.parse::<u16>(), Ok(1..=u16::MAX)) {
        return Err(format!("invalid otlp-http sink port in {uri}"));
    }
    Ok(())
}

/// Parse a sink URI: `text://`, `jsonl://`, `sarif://` or `otlp://` with a
/// target of `stdout`, `stderr` or a file path, `otlp-http://HOST:PORT[/path]`
/// (OTLP/HTTP JSON, default path `/v1/logs`) or `otlp-proto://HOST:PORT[/path]`
/// (OTLP/HTTP protobuf).
pub fn parse_sink(uri: &str) -> Result<SinkSpec, String> {
    let Some((scheme, rest)) = uri.split_once("://") else {
        return Err(format!("invalid sink URI: {uri}"));
    };
    match scheme {
        "otlp-http" => return parse_http_sink(uri, rest, SinkFormat::OtlpHttp),
        "otlp-proto" => return parse_http_sink(uri, rest, SinkFormat::OtlpProto),
        _ => {}
    }
    let Some(format) = sink_format_for_scheme(scheme) else {
        return Err(format!("unknown sink scheme: {scheme}"));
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

/// Parse a policy routing sink URI: a full sink URI (`sarif:///tmp/out.json`)
/// or a bare `scheme://` selecting the default `stdout` target for `text`,
/// `jsonl`, `sarif` or `otlp`.
pub fn parse_route_sink(uri: &str) -> Result<SinkSpec, String> {
    if let Some(scheme) = uri.strip_suffix("://") {
        if scheme == "otlp-http" || scheme == "otlp-proto" {
            return Err(format!("{scheme} sink URI requires HOST:PORT: {uri}"));
        }
        let Some(format) = sink_format_for_scheme(scheme) else {
            return Err(format!("unknown sink scheme: {scheme}"));
        };
        return Ok(SinkSpec {
            format,
            target: SinkTarget::Stdout,
            uri: format!("{scheme}://stdout"),
        });
    }
    parse_sink(uri)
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
    fn parses_otlp_http_sink_uris() {
        let sink = parse_sink("otlp-http://127.0.0.1:4318").unwrap();
        assert_eq!(sink.format, SinkFormat::OtlpHttp);
        assert_eq!(
            sink.target,
            SinkTarget::Http {
                authority: "127.0.0.1:4318".to_string(),
                path: "/v1/logs".to_string()
            }
        );

        let sink = parse_sink("otlp-http://localhost:4318/custom/logs").unwrap();
        assert_eq!(
            sink.target,
            SinkTarget::Http {
                authority: "localhost:4318".to_string(),
                path: "/custom/logs".to_string()
            }
        );

        let sink = parse_sink("otlp-http://[::1]:4318").unwrap();
        assert_eq!(
            sink.target,
            SinkTarget::Http {
                authority: "[::1]:4318".to_string(),
                path: "/v1/logs".to_string()
            }
        );

        assert!(parse_sink("otlp-http://").is_err());
        assert!(parse_sink("otlp-http://127.0.0.1").is_err());
        assert!(parse_sink("otlp-http://:4318").is_err());
        assert!(parse_sink("otlp-http://127.0.0.1:0").is_err());
        assert!(parse_sink("otlp-http://127.0.0.1:notaport").is_err());
    }

    #[test]
    fn parses_policy_route_sink_uris() {
        let sink = parse_route_sink("sarif://").unwrap();
        assert_eq!(sink.format, SinkFormat::Sarif);
        assert_eq!(sink.target, SinkTarget::Stdout);
        assert_eq!(sink.uri, "sarif://stdout");

        let sink = parse_route_sink("jsonl:///tmp/out.jsonl").unwrap();
        assert_eq!(sink.format, SinkFormat::Jsonl);
        assert_eq!(sink.target, SinkTarget::File("/tmp/out.jsonl".to_string()));

        let sink = parse_route_sink("otlp-http://127.0.0.1:4318").unwrap();
        assert_eq!(sink.format, SinkFormat::OtlpHttp);

        assert!(parse_route_sink("otlp-http://").is_err());
        assert!(parse_route_sink("bogus://").is_err());
        assert!(parse_route_sink("bogus://stdout").is_err());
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
