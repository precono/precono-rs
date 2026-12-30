//! `precono-mcp` - Model Context Protocol server for Precono over stdio.
//!
//! Supports the stateless MCP 2026-07-28 revision (`server/discover`,
//! per-request protocol version metadata, `resultType`, cache hints) and
//! legacy JSON-RPC clients (`initialize`, `ping`). Tool calls are pure
//! computations over JSON values; no files are read or written.

use precono::{
    apply_fixes, canonical_json, embedded_schema_source, migrate, negotiate_schema, profile_trust,
    to_agent_context, to_checkstyle, to_codeclimate, to_github_annotations, to_junit, validate,
    validate_profile, EMBEDDED_SCHEMA_TARGETS,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Write};

const MODERN_VERSION: &str = "2026-07-28";
const LEGACY_VERSIONS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];
const SERVER_NAME: &str = "precono-mcp";
const CACHE_TTL_MS: u64 = 3_600_000;
const SCHEMA_PATH: &str = "0.3";
const INSTRUCTIONS: &str = "Precono is the shared diagnostics and logging-channel contract (schema 0.3.0). Use precono_validate to check Precono JSON documents (Diagnostic, Location, Channel, LogEvent, Diagnostics, Provenance, StreamEnvelope, Policy or profile), precono_migrate to upgrade schema 0.1/0.2 documents, precono_fix to apply safe diagnostic edits to source texts, precono_agent_context to render diagnostics for agents, precono_ci_format for CI-native outputs, and precono_schema / resources for the embedded schema. See https://www.precono.org/.";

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

fn detect_document_target(document: &Value) -> Option<&'static str> {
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

fn server_info() -> Value {
    json!({
        "name": SERVER_NAME,
        "title": "Precono",
        "version": env!("CARGO_PKG_VERSION"),
        "description": "Schema-grounded diagnostics and logging-channel tools for Precono 0.3.0.",
        "websiteUrl": "https://www.precono.org/"
    })
}

fn server_meta() -> Value {
    json!({
        "io.modelcontextprotocol/serverInfo": server_info()
    })
}

fn modernize(result: Value, modern: bool, cacheable: bool) -> Value {
    if !modern {
        return result;
    }
    let mut result = result;
    if let Some(object) = result.as_object_mut() {
        if cacheable {
            object
                .entry("ttlMs".to_string())
                .or_insert_with(|| json!(CACHE_TTL_MS));
            object
                .entry("cacheScope".to_string())
                .or_insert_with(|| json!("public"));
        }
        object
            .entry("resultType".to_string())
            .or_insert_with(|| json!("complete"));
        object.insert("_meta".to_string(), server_meta());
    }
    result
}

fn annotations(title: &str) -> Value {
    json!({
        "title": title,
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false
    })
}

fn diagnostics_input_schema() -> Value {
    json!({
        "type": "array",
        "description": "Precono Diagnostic objects.",
        "items": {"type": "object"}
    })
}

fn tools() -> Vec<Value> {
    let schema_targets: Vec<&str> = EMBEDDED_SCHEMA_TARGETS.to_vec();
    vec![
        json!({
            "name": "precono_agent_context",
            "title": "Render agent context",
            "description": "Render deterministic, optionally token-budgeted text for a list of Precono diagnostics (header, severity, code, message, location and fix rationale).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "diagnostics": diagnostics_input_schema(),
                    "budget": {
                        "type": ["integer", "null"],
                        "minimum": 0,
                        "description": "Optional token budget (ceil(Unicode scalar length / 4))."
                    }
                },
                "required": ["diagnostics"]
            },
            "outputSchema": {
                "type": "object",
                "properties": {"context": {"type": "string"}},
                "required": ["context"]
            },
            "annotations": annotations("Render agent context")
        }),
        json!({
            "name": "precono_canonicalize",
            "title": "Canonicalize JSON",
            "description": "Return RFC 8785 (JCS) canonical JSON text for any JSON document.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "document": {"description": "Any JSON value."}
                },
                "required": ["document"]
            },
            "outputSchema": {
                "type": "object",
                "properties": {"canonical": {"type": "string"}},
                "required": ["canonical"]
            },
            "annotations": annotations("Canonicalize JSON")
        }),
        json!({
            "name": "precono_ci_format",
            "title": "Format CI outputs",
            "description": "Project Precono diagnostics into CI-native formats: GitHub Actions annotations, JUnit XML, Checkstyle XML or Code Climate JSON.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "diagnostics": diagnostics_input_schema(),
                    "format": {
                        "type": "string",
                        "enum": ["github_annotations", "junit", "checkstyle", "codeclimate"]
                    }
                },
                "required": ["diagnostics", "format"]
            },
            "outputSchema": {
                "type": "object",
                "properties": {
                    "format": {"type": "string"},
                    "output": {"type": "string"}
                },
                "required": ["format", "output"]
            },
            "annotations": annotations("Format CI outputs")
        }),
        json!({
            "name": "precono_fix",
            "title": "Apply diagnostics fixes",
            "description": "Apply the fix.edits of Precono diagnostics to an in-memory map of artifact path to source text. Only safe fixes apply unless unsafe is true; manual fixes never apply. Returns resulting sources and applied/skipped counters.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "diagnostics": diagnostics_input_schema(),
                    "sources": {
                        "type": "object",
                        "description": "Map of artifact path/URI to source text.",
                        "additionalProperties": {"type": "string"}
                    },
                    "unsafe": {"type": "boolean", "default": false}
                },
                "required": ["diagnostics", "sources"]
            },
            "outputSchema": {
                "type": "object",
                "properties": {
                    "sources": {"type": "object", "additionalProperties": {"type": "string"}},
                    "applied": {"type": "integer"},
                    "skipped": {"type": "integer"}
                },
                "required": ["sources", "applied", "skipped"]
            },
            "annotations": annotations("Apply diagnostics fixes")
        }),
        json!({
            "name": "precono_migrate",
            "title": "Migrate document",
            "description": "Migrate a Precono schema 0.1/0.2 document to schema 0.3.0 (schema_version, legacy Location fields, span and line/column locations).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "document": {"type": "object", "description": "Precono document to migrate."}
                },
                "required": ["document"]
            },
            "outputSchema": {"type": "object"},
            "annotations": annotations("Migrate document")
        }),
        json!({
            "name": "precono_negotiate_schema",
            "title": "Negotiate schema version",
            "description": "Negotiate the highest common MAJOR.MINOR between offered and supported schema-version arrays; returns null when none overlaps.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "offered": {"type": "array", "items": {"type": "string"}},
                    "supported": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["offered", "supported"]
            },
            "outputSchema": {
                "type": "object",
                "properties": {"version": {"type": ["string", "null"]}},
                "required": ["version"]
            },
            "annotations": annotations("Negotiate schema version")
        }),
        json!({
            "name": "precono_profile_trust",
            "title": "Evaluate profile trust",
            "description": "Evaluate a profile's signature metadata against pinned keyid -> profile_digest entries and revoked key ids. Returns unsigned, revoked, unknown_key, digest_mismatch or trusted.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "profile": {"type": "object"},
                    "trusted_keys": {"type": "object", "additionalProperties": {"type": "string"}},
                    "revoked_keyids": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["profile"]
            },
            "outputSchema": {
                "type": "object",
                "properties": {
                    "trust": {
                        "type": "string",
                        "enum": ["unsigned", "revoked", "unknown_key", "digest_mismatch", "trusted"]
                    }
                },
                "required": ["trust"]
            },
            "annotations": annotations("Evaluate profile trust")
        }),
        json!({
            "name": "precono_schema",
            "title": "Read embedded schema",
            "description": "List the embedded Precono 0.3.0 schema and vocabulary targets, or return one embedded schema document.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {
                        "type": "string",
                        "enum": schema_targets
                    }
                }
            },
            "outputSchema": {"type": "object"},
            "annotations": annotations("Read embedded schema")
        }),
        json!({
            "name": "precono_validate",
            "title": "Validate Precono document",
            "description": "Validate a JSON document against the Precono 0.3.0 schema. When target is omitted or auto, the document target is detected from its fields. Returns valid, target and schema errors (pointer/keyword/message).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "document": {"description": "JSON document to validate."},
                    "target": {
                        "type": "string",
                        "enum": [
                            "auto",
                            "diagnostic",
                            "location",
                            "channel",
                            "log_event",
                            "diagnostics",
                            "provenance",
                            "stream_envelope",
                            "policy",
                            "profile"
                        ],
                        "default": "auto"
                    }
                },
                "required": ["document"]
            },
            "outputSchema": {
                "type": "object",
                "properties": {
                    "valid": {"type": "boolean"},
                    "target": {"type": ["string", "null"]},
                    "errors": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "pointer": {"type": "string"},
                                "keyword": {"type": "string"},
                                "message": {"type": "string"}
                            },
                            "required": ["pointer", "keyword", "message"]
                        }
                    }
                },
                "required": ["valid", "target", "errors"]
            },
            "annotations": annotations("Validate Precono document")
        }),
    ]
}

fn resources() -> Vec<Value> {
    EMBEDDED_SCHEMA_TARGETS
        .iter()
        .map(|target| {
            json!({
                "uri": format!("precono://schema/{SCHEMA_PATH}/{target}"),
                "name": format!("precono-{target}"),
                "title": format!("Precono 0.3.0 schema: {target}"),
                "description": format!("Embedded Precono 0.3.0 schema or vocabulary document: {target}."),
                "mimeType": "application/json"
            })
        })
        .collect()
}

struct ToolOutput {
    structured: Value,
    text: String,
}

impl ToolOutput {
    fn json(structured: Value) -> Self {
        let text =
            serde_json::to_string_pretty(&structured).unwrap_or_else(|_| structured.to_string());
        Self { structured, text }
    }

    fn with_text(structured: Value, text: String) -> Self {
        Self { structured, text }
    }
}

fn require_arg<'a>(args: &'a Map<String, Value>, key: &str) -> Result<&'a Value, String> {
    args.get(key)
        .ok_or_else(|| format!("missing required argument `{key}`"))
}

fn string_array(
    args: &Map<String, Value>,
    key: &str,
    required: bool,
) -> Result<Vec<String>, String> {
    let Some(value) = args.get(key) else {
        if required {
            return Err(format!("missing required argument `{key}`"));
        }
        return Ok(Vec::new());
    };
    let Some(items) = value.as_array() else {
        return Err(format!("argument `{key}` must be an array of strings"));
    };
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_string)
                .ok_or_else(|| format!("argument `{key}` must be an array of strings"))
        })
        .collect()
}

fn string_map(
    args: &Map<String, Value>,
    key: &str,
    required: bool,
) -> Result<BTreeMap<String, String>, String> {
    let Some(value) = args.get(key) else {
        if required {
            return Err(format!("missing required argument `{key}`"));
        }
        return Ok(BTreeMap::new());
    };
    let Some(object) = value.as_object() else {
        return Err(format!("argument `{key}` must be an object of strings"));
    };
    let mut map = BTreeMap::new();
    for (name, item) in object {
        let Some(text) = item.as_str() else {
            return Err(format!("argument `{key}` must be an object of strings"));
        };
        map.insert(name.clone(), text.to_string());
    }
    Ok(map)
}

fn tool_validate(args: &Map<String, Value>) -> Result<ToolOutput, String> {
    let document = require_arg(args, "document")?;
    let target_arg = args.get("target").and_then(Value::as_str).unwrap_or("auto");
    let target = if target_arg == "auto" {
        detect_document_target(document)
            .ok_or_else(|| "cannot determine Precono document target".to_string())?
    } else {
        match target_arg {
            "diagnostic" | "location" | "channel" | "log_event" | "diagnostics"
            | "provenance" | "stream_envelope" | "policy" | "profile" => target_arg,
            other => {
                return Err(format!(
                    "unknown target `{other}`; expected auto, diagnostic, location, channel, log_event, diagnostics, provenance, stream_envelope, policy or profile"
                ))
            }
        }
    };
    let violations = if target == "profile" {
        validate_profile(document)
    } else {
        validate(target, document)
    };
    let errors: Vec<Value> = violations
        .iter()
        .map(|violation| {
            json!({
                "pointer": violation.pointer,
                "keyword": violation.keyword,
                "message": violation.message.clone().unwrap_or_default()
            })
        })
        .collect();
    let valid = errors.is_empty();
    Ok(ToolOutput::json(json!({
        "valid": valid,
        "target": target,
        "errors": errors
    })))
}

fn tool_canonicalize(args: &Map<String, Value>) -> Result<ToolOutput, String> {
    let document = require_arg(args, "document")?;
    Ok(ToolOutput::json(json!({
        "canonical": canonical_json(document)
    })))
}

fn tool_migrate(args: &Map<String, Value>) -> Result<ToolOutput, String> {
    let document = require_arg(args, "document")?;
    if !document.is_object() {
        return Err("argument `document` must be an object".to_string());
    }
    let migrated = migrate(document);
    Ok(ToolOutput::json(migrated))
}

fn tool_fix(args: &Map<String, Value>) -> Result<ToolOutput, String> {
    let diagnostics = require_arg(args, "diagnostics")?
        .as_array()
        .ok_or_else(|| "argument `diagnostics` must be an array".to_string())?;
    let sources = string_map(args, "sources", true)?;
    let unsafe_edits = match args.get("unsafe") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err("argument `unsafe` must be a boolean".to_string()),
    };
    let result = apply_fixes(&sources, diagnostics, unsafe_edits);
    Ok(ToolOutput::json(json!({
        "sources": result.sources,
        "applied": result.applied,
        "skipped": result.skipped
    })))
}

fn tool_agent_context(args: &Map<String, Value>) -> Result<ToolOutput, String> {
    let diagnostics = require_arg(args, "diagnostics")?
        .as_array()
        .ok_or_else(|| "argument `diagnostics` must be an array".to_string())?;
    let budget = match args.get("budget") {
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) => Some(
            number
                .as_u64()
                .ok_or_else(|| "argument `budget` must be a non-negative integer".to_string())?,
        ),
        Some(_) => {
            return Err("argument `budget` must be a non-negative integer".to_string());
        }
    };
    let context = to_agent_context(diagnostics, budget);
    Ok(ToolOutput::with_text(json!({"context": context}), context))
}

fn tool_negotiate(args: &Map<String, Value>) -> Result<ToolOutput, String> {
    let offered = string_array(args, "offered", true)?;
    let supported = string_array(args, "supported", true)?;
    let version = negotiate_schema(&offered, &supported);
    Ok(ToolOutput::json(json!({"version": version})))
}

fn tool_profile_trust(args: &Map<String, Value>) -> Result<ToolOutput, String> {
    let profile = require_arg(args, "profile")?;
    if !profile.is_object() {
        return Err("argument `profile` must be an object".to_string());
    }
    let trusted = string_map(args, "trusted_keys", false)?;
    let revoked = string_array(args, "revoked_keyids", false)?;
    let trust = profile_trust(profile, &trusted, &revoked);
    Ok(ToolOutput::json(json!({"trust": trust.as_str()})))
}

fn tool_ci_format(args: &Map<String, Value>) -> Result<ToolOutput, String> {
    let diagnostics = require_arg(args, "diagnostics")?
        .as_array()
        .ok_or_else(|| "argument `diagnostics` must be an array".to_string())?;
    let format = require_arg(args, "format")?
        .as_str()
        .ok_or_else(|| "argument `format` must be a string".to_string())?;
    let output = match format {
        "github_annotations" => to_github_annotations(diagnostics),
        "junit" => to_junit(diagnostics),
        "checkstyle" => to_checkstyle(diagnostics),
        "codeclimate" => to_codeclimate(diagnostics),
        other => {
            return Err(format!(
                "unknown format `{other}`; expected github_annotations, junit, checkstyle or codeclimate"
            ))
        }
    };
    Ok(ToolOutput::with_text(
        json!({"format": format, "output": output}),
        output,
    ))
}

fn tool_schema(args: &Map<String, Value>) -> Result<ToolOutput, String> {
    let Some(target) = args.get("target") else {
        return Ok(ToolOutput::json(json!({
            "targets": EMBEDDED_SCHEMA_TARGETS
        })));
    };
    let Some(target) = target.as_str() else {
        return Err("argument `target` must be a string".to_string());
    };
    let Some(source) = embedded_schema_source(target) else {
        return Err(format!(
            "unknown schema target `{target}`; expected one of: {}",
            EMBEDDED_SCHEMA_TARGETS.join(", ")
        ));
    };
    let document: Value = serde_json::from_str(source)
        .map_err(|error| format!("embedded schema `{target}` is not valid JSON: {error}"))?;
    Ok(ToolOutput::with_text(
        json!({"target": target, "document": document}),
        source.to_string(),
    ))
}

fn call_tool(name: &str, args: &Map<String, Value>) -> Result<ToolOutput, String> {
    match name {
        "precono_agent_context" => tool_agent_context(args),
        "precono_canonicalize" => tool_canonicalize(args),
        "precono_ci_format" => tool_ci_format(args),
        "precono_fix" => tool_fix(args),
        "precono_migrate" => tool_migrate(args),
        "precono_negotiate_schema" => tool_negotiate(args),
        "precono_profile_trust" => tool_profile_trust(args),
        "precono_schema" => tool_schema(args),
        "precono_validate" => tool_validate(args),
        other => Err(format!("unknown tool `{other}`")),
    }
}

#[derive(Debug)]
struct RpcError {
    code: i64,
    message: String,
    data: Option<Value>,
}

impl RpcError {
    fn new(code: i64, message: impl Into<String>, data: Option<Value>) -> Self {
        Self {
            code,
            message: message.into(),
            data,
        }
    }
}

fn error_response(id: Value, error: &RpcError) -> Value {
    let mut body = Map::new();
    body.insert("code".to_string(), json!(error.code));
    body.insert("message".to_string(), json!(error.message));
    if let Some(data) = &error.data {
        body.insert("data".to_string(), data.clone());
    }
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": Value::Object(body)
    })
}

fn tool_result_output(output: ToolOutput, modern: bool) -> Value {
    let result = json!({
        "content": [{"type": "text", "text": output.text}],
        "structuredContent": output.structured
    });
    modernize(result, modern, false)
}

fn tool_result_error(message: &str, modern: bool) -> Value {
    let result = json!({
        "content": [{"type": "text", "text": format!("Error: {message}")}],
        "isError": true
    });
    modernize(result, modern, false)
}

fn handle_request(method: &str, params: &Value, modern: bool) -> Result<Value, RpcError> {
    match method {
        "initialize" => {
            let requested = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("");
            let protocol_version = if LEGACY_VERSIONS.contains(&requested) {
                requested
            } else {
                "2025-11-25"
            };
            Ok(json!({
                "protocolVersion": protocol_version,
                "capabilities": {"tools": {}, "resources": {}},
                "serverInfo": server_info(),
                "instructions": INSTRUCTIONS
            }))
        }
        "server/discover" => Ok(modernize(
            json!({
                "supportedVersions": [MODERN_VERSION],
                "capabilities": {"tools": {}, "resources": {}},
                "instructions": INSTRUCTIONS
            }),
            true,
            true,
        )),
        "ping" => Ok(modernize(json!({}), modern, false)),
        "tools/list" => {
            let result = json!({"tools": tools()});
            Ok(modernize(result, modern, true))
        }
        "tools/call" => {
            let Some(params_object) = params.as_object() else {
                return Err(RpcError::new(
                    -32602,
                    "Invalid params: expected an object",
                    None,
                ));
            };
            let Some(name) = params_object.get("name").and_then(Value::as_str) else {
                return Err(RpcError::new(
                    -32602,
                    "Invalid params: missing tool name",
                    None,
                ));
            };
            let arguments = match params_object.get("arguments") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(object)) => object.clone(),
                Some(_) => {
                    return Err(RpcError::new(
                        -32602,
                        "Invalid params: arguments must be an object",
                        None,
                    ))
                }
            };
            let known = tools()
                .iter()
                .any(|tool| tool.get("name").and_then(Value::as_str) == Some(name));
            if !known {
                return Err(RpcError::new(-32602, format!("Unknown tool: {name}"), None));
            }
            match call_tool(name, &arguments) {
                Ok(output) => Ok(tool_result_output(output, modern)),
                Err(message) => Ok(tool_result_error(&message, modern)),
            }
        }
        "resources/list" => Ok(modernize(json!({"resources": resources()}), modern, true)),
        "resources/templates/list" => Ok(modernize(json!({"resourceTemplates": []}), modern, true)),
        "resources/read" => {
            let Some(uri) = params.get("uri").and_then(Value::as_str) else {
                return Err(RpcError::new(-32602, "Invalid params: missing uri", None));
            };
            let prefix = format!("precono://schema/{SCHEMA_PATH}/");
            let Some(target) = uri.strip_prefix(&prefix) else {
                return Err(RpcError::new(
                    -32602,
                    format!("Resource not found: {uri}"),
                    None,
                ));
            };
            let Some(source) = embedded_schema_source(target) else {
                return Err(RpcError::new(
                    -32602,
                    format!("Resource not found: {uri}"),
                    None,
                ));
            };
            Ok(modernize(
                json!({
                    "contents": [{
                        "uri": uri,
                        "mimeType": "application/json",
                        "text": source
                    }]
                }),
                modern,
                true,
            ))
        }
        other => Err(RpcError::new(
            -32601,
            format!("Method not found: {other}"),
            None,
        )),
    }
}

fn handle_message(message: &Value) -> Option<Value> {
    let Some(object) = message.as_object() else {
        return Some(error_response(
            Value::Null,
            &RpcError::new(-32600, "Invalid Request", None),
        ));
    };
    let id = object.get("id").cloned()?;
    let method = object.get("method").and_then(Value::as_str);
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") || method.is_none() {
        return Some(error_response(
            id,
            &RpcError::new(-32600, "Invalid Request", None),
        ));
    }
    let method = method.unwrap_or("");
    if method.starts_with("notifications/") || method == "$/cancelRequest" {
        return None;
    }
    let params = object.get("params").cloned().unwrap_or_else(|| json!({}));
    let requested_version = params
        .get("_meta")
        .and_then(|meta| meta.get("io.modelcontextprotocol/protocolVersion"));
    let modern = method == "server/discover" || requested_version.is_some();
    if modern && method != "initialize" {
        if let Some(version) = requested_version {
            if version.as_str() != Some(MODERN_VERSION) {
                return Some(error_response(
                    id,
                    &RpcError::new(
                        -32022,
                        "Unsupported protocol version",
                        Some(json!({
                            "supported": [MODERN_VERSION],
                            "requested": version.clone()
                        })),
                    ),
                ));
            }
        }
    }
    match handle_request(method, &params, modern) {
        Ok(result) => Some(json!({"jsonrpc": "2.0", "id": id, "result": result})),
        Err(error) => Some(error_response(id, &error)),
    }
}

fn send_message(out: &mut impl Write, message: &Value) -> io::Result<()> {
    let line = serde_json::to_string(message).map_err(io::Error::other)?;
    writeln!(out, "{line}")?;
    out.flush()
}

fn usage() -> String {
    "Usage: precono-mcp [--help] [--version]\n\nStdio Model Context Protocol server for Precono 0.3.0. Reads newline-delimited\nJSON-RPC 2.0 requests on stdin and writes newline-delimited responses on stdout.\nSupports MCP 2026-07-28 (server/discover) and legacy initialize clients.\n"
        .to_string()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("-h") | Some("--help") => {
            print!("{}", usage());
            return;
        }
        Some("-v") | Some("--version") | Some("version") => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            return;
        }
        Some(other) => {
            eprintln!("precono-mcp: unknown argument: {other}");
            eprint!("{}", usage());
            std::process::exit(2);
        }
        None => {}
    }
    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let stdout = io::stdout();
    let mut out = stdout.lock();
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) => {
                eprintln!("precono-mcp: read error: {error}");
                std::process::exit(1);
            }
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(trimmed) {
            Ok(message) => handle_message(&message),
            Err(error) => Some(error_response(
                Value::Null,
                &RpcError::new(-32700, format!("Parse error: {error}"), None),
            )),
        };
        if let Some(response) = response {
            if let Err(error) = send_message(&mut out, &response) {
                eprintln!("precono-mcp: write error: {error}");
                std::process::exit(1);
            }
        }
    }
}
