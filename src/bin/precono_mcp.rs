#![forbid(unsafe_code)]

//! `precono-mcp` - Model Context Protocol server for Precono over stdio.
//!
//! Supports the stateless MCP 2026-07-28 revision (`server/discover`,
//! per-request protocol version metadata, `resultType`, cache hints) and
//! legacy JSON-RPC clients (`initialize`, `ping`). Tool calls are pure
//! computations over JSON values; no files are read or written.

use precono::{
    apply_classification_boundary_value, apply_fixes, canonical_json, content_key,
    embedded_schema_source, migrate, negotiate_schema, profile_trust, run_check, to_agent_context,
    to_checkstyle, to_codeclimate, to_github_annotations, to_junit, unified_diff, validate,
    validate_profile, Baseline, CheckConfig, Classification, Diagnostic, ProjectConfig,
    RedactionMode, RunLimits, EMBEDDED_SCHEMA_TARGETS,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

#[path = "../cli_support.rs"]
mod cli_support;

const MODERN_VERSION: &str = "2026-07-28";
const LEGACY_VERSIONS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];
const SERVER_NAME: &str = "precono-mcp";
const CACHE_TTL_MS: u64 = 3_600_000;
const SCHEMA_PATH: &str = "0.3";
const INSTRUCTIONS: &str = "Precono is the shared diagnostics and logging-channel contract (schema 0.3.0). Use precono_validate to check Precono JSON documents (Diagnostic, Location, Channel, LogEvent, Diagnostics, Provenance, StreamEnvelope, Policy or profile), precono_migrate to upgrade schema 0.1/0.2 documents, precono_fix to apply safe diagnostic edits to source texts, precono_agent_context to render diagnostics for agents, precono_ci_format for CI-native outputs, and precono_schema / resources for the embedded schema. Workspace tools (precono_list_checks, precono_collect, precono_context, precono_preview_fix, precono_apply_fix, precono_verify) use the configured checks in .precono/config.json; writes require --allow-write and configured check execution requires --allow-exec. See https://www.precono.org/.";

struct ServerState {
    workspace: PathBuf,
    config_override: Option<PathBuf>,
    allow_write: bool,
    allow_exec: bool,
    trusted_config_hashes: Vec<String>,
    http_addr: Option<String>,
    http_token: Option<String>,
    limits: RunLimits,
    profiles: Vec<Value>,
    max_classification: Option<Classification>,
    redaction_mode: RedactionMode,
}

impl ServerState {
    fn config_path(&self) -> Result<PathBuf, String> {
        match &self.config_override {
            Some(path) => Ok(path.clone()),
            None => {
                let candidate = self.workspace.join(precono::DEFAULT_CONFIG_RELATIVE);
                if !candidate.is_file() {
                    return Err(format!(
                        "no .precono/config.json found in workspace {}; create one with named checks to use workspace tools",
                        self.workspace.display()
                    ));
                }
                Ok(candidate)
            }
        }
    }

    fn verify_config_trust(&self, path: &std::path::Path) -> Result<(), String> {
        if self.trusted_config_hashes.is_empty() {
            return Ok(());
        }
        let bytes = std::fs::read(path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let found = precono::sha256::sha256_hex(&bytes);
        if self
            .trusted_config_hashes
            .iter()
            .any(|expected| expected.eq_ignore_ascii_case(&found))
        {
            Ok(())
        } else {
            Err(format!(
                "config {} does not match the pinned --trusted-config-sha256 digest (found {found}); refusing to use workspace checks",
                path.display()
            ))
        }
    }

    fn require_exec(&self, operation: &str) -> Result<(), String> {
        if self.allow_exec {
            Ok(())
        } else {
            Err(format!(
                "{operation} executes configured check commands; restart precono-mcp with --allow-exec to permit repository-defined commands"
            ))
        }
    }

    fn load_config(&self) -> Result<ProjectConfig, String> {
        let path = self.config_path()?;
        self.verify_config_trust(&path)?;
        ProjectConfig::load(&path, Some(&self.workspace))
    }

    fn selected_checks(
        &self,
        config: &ProjectConfig,
        names: &[String],
    ) -> Result<Vec<CheckConfig>, String> {
        if names.is_empty() {
            if config.checks.is_empty() {
                return Err(format!(
                    "no checks are configured in {}",
                    config.config_path.display()
                ));
            }
            Ok(config.checks.values().cloned().collect())
        } else {
            let mut selected = Vec::new();
            for name in names {
                selected.push(config.check(name)?.clone());
            }
            Ok(selected)
        }
    }

    fn collect_diagnostics(
        &self,
        names: &[String],
    ) -> Result<(Vec<Diagnostic>, Vec<String>), String> {
        self.require_exec("collecting workspace diagnostics")?;
        let config = self.load_config()?;
        let checks = self.selected_checks(&config, names)?;
        let check_names: Vec<String> = checks.iter().map(|check| check.name.clone()).collect();
        let mut diagnostics = Vec::new();
        for check in &checks {
            let run = run_check(check, &self.workspace, &self.limits)
                .map_err(|error| format!("check `{}`: {error}", check.name))?;
            diagnostics.extend(run.diagnostics);
        }
        let diagnostics = self.redact_diagnostics(diagnostics)?;
        Ok((diagnostics, check_names))
    }

    fn redact_diagnostics(&self, diagnostics: Vec<Diagnostic>) -> Result<Vec<Diagnostic>, String> {
        let Some(max) = self.max_classification else {
            return Ok(diagnostics);
        };
        let mut output = Vec::new();
        for diagnostic in diagnostics {
            let value = diagnostic.to_value();
            if let Some(processed) = apply_classification_boundary_value(
                &value,
                &self.profiles,
                max,
                self.redaction_mode,
            ) {
                output.push(
                    Diagnostic::from_value(&processed)
                        .map_err(|errors| format!("redacted diagnostic is invalid: {errors}"))?,
                );
            }
        }
        Ok(output)
    }

    fn diagnostics_from_args(&self, args: &Map<String, Value>) -> Result<Vec<Value>, String> {
        if let Some(value) = args.get("diagnostics") {
            let Some(items) = value.as_array() else {
                return Err("argument `diagnostics` must be an array".to_string());
            };
            return Ok(items.clone());
        }
        let checks = string_array(args, "checks", false)?;
        let (diagnostics, _) = self.collect_diagnostics(&checks)?;
        Ok(diagnostics
            .into_iter()
            .map(|diagnostic| diagnostic.to_value())
            .collect())
    }

    fn workspace_sources(&self, diagnostics: &[Value]) -> Result<BTreeMap<String, String>, String> {
        let mut artifacts: BTreeSet<String> = BTreeSet::new();
        for diagnostic in diagnostics {
            if let Some(edits) = diagnostic
                .get("fix")
                .and_then(|fix| fix.get("edits"))
                .and_then(Value::as_array)
            {
                for edit in edits {
                    if let Some(artifact) = edit
                        .pointer("/location/artifact")
                        .and_then(Value::as_str)
                        .filter(|value| !value.is_empty())
                    {
                        artifacts.insert(artifact.to_string());
                    }
                }
            }
        }
        let mut sources = BTreeMap::new();
        for artifact in artifacts {
            let (key, path) = precono::workspace::resolve_artifact(&self.workspace, &artifact)?;
            let text = std::fs::read_to_string(&path)
                .map_err(|error| format!("cannot read artifact `{artifact}`: {error}"))?;
            sources.insert(key, text);
        }
        Ok(sources)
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

fn write_annotations(title: &str) -> Value {
    json!({
        "title": title,
        "readOnlyHint": false,
        "destructiveHint": true,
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

fn diagnostic_list_schema() -> Value {
    json!({
        "type": "array",
        "items": {"type": "object"}
    })
}

fn verify_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "resolved": {"type": "integer", "minimum": 0},
            "remaining": {"type": "integer", "minimum": 0},
            "new": {"type": "integer", "minimum": 0},
            "resolved_keys": {"type": "array", "items": {"type": "string"}},
            "remaining_keys": {"type": "array", "items": {"type": "string"}},
            "new_keys": {"type": "array", "items": {"type": "string"}},
            "remaining_diagnostics": diagnostic_list_schema()
        },
        "required": ["resolved", "remaining", "new", "resolved_keys", "remaining_keys", "new_keys"]
    })
}

fn fix_output_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "applied": {"type": "integer", "minimum": 0},
            "skipped": {"type": "integer", "minimum": 0},
            "changed_files": {"type": "array", "items": {"type": "string"}},
            "diffs": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "artifact": {"type": "string"},
                        "diff": {"type": "string"}
                    },
                    "required": ["artifact", "diff"]
                }
            }
        },
        "required": ["applied", "skipped", "changed_files", "diffs"]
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
            "name": "precono_apply_fix",
            "title": "Preview or apply safe fixes",
            "description": "Preview or apply safe fixes from Precono diagnostics to workspace files. Defaults to a read-only unified diff preview; writes require the server --allow-write flag and apply=true. Unsafe and manual fixes are never applied. Optionally re-run configured checks to verify resolved/remaining diagnostics.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "diagnostics": diagnostics_input_schema(),
                    "checks": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Configured check names to collect (when diagnostics is omitted) and verify."
                    },
                    "apply": {"type": "boolean", "default": false},
                    "verify": {"type": "boolean", "default": false}
                }
            },
            "outputSchema": {
                "type": "object",
                "properties": {
                    "applied": {"type": "integer", "minimum": 0},
                    "skipped": {"type": "integer", "minimum": 0},
                    "changed_files": {"type": "array", "items": {"type": "string"}},
                    "diffs": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "artifact": {"type": "string"},
                                "diff": {"type": "string"}
                            },
                            "required": ["artifact", "diff"]
                        }
                    },
                    "verification": verify_schema()
                },
                "required": ["applied", "skipped", "changed_files", "diffs"]
            },
            "annotations": write_annotations("Preview or apply safe fixes")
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
            "name": "precono_collect",
            "title": "Collect workspace diagnostics",
            "description": "Run configured checks from .precono/config.json in the workspace (only configured argv commands, no shell) and return normalized Precono diagnostics.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "checks": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Configured check names to run; omit to run all configured checks."
                    }
                }
            },
            "outputSchema": {
                "type": "object",
                "properties": {
                    "schema_version": {"type": "string"},
                    "diagnostics": diagnostic_list_schema(),
                    "count": {"type": "integer", "minimum": 0},
                    "checks": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["schema_version", "diagnostics", "count", "checks"]
            },
            "annotations": annotations("Collect workspace diagnostics")
        }),
        json!({
            "name": "precono_context",
            "title": "Render workspace agent context",
            "description": "Collect diagnostics from configured workspace checks and render deterministic, optionally token-budgeted agent context. With baseline=true, only diagnostics new relative to the configured baseline are included.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "checks": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Configured check names to run; omit to run all configured checks."
                    },
                    "budget": {
                        "type": ["integer", "null"],
                        "minimum": 0,
                        "description": "Optional token budget (ceil(Unicode scalar length / 4))."
                    },
                    "baseline": {
                        "type": "boolean",
                        "default": false,
                        "description": "Filter diagnostics to those new relative to the configured baseline file."
                    }
                }
            },
            "outputSchema": {
                "type": "object",
                "properties": {
                    "context": {"type": "string"},
                    "count": {"type": "integer", "minimum": 0},
                    "total": {"type": "integer", "minimum": 0},
                    "checks": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["context", "count", "total", "checks"]
            },
            "annotations": annotations("Render workspace agent context")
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
            "name": "precono_list_checks",
            "title": "List workspace checks",
            "description": "List the named checks configured in .precono/config.json for this workspace without running them.",
            "inputSchema": {"type": "object", "properties": {}},
            "outputSchema": {
                "type": "object",
                "properties": {
                    "checks": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": {"type": "string"},
                                "preset": {"type": "string"},
                                "description": {"type": "string"}
                            },
                            "required": ["name", "preset"]
                        }
                    }
                },
                "required": ["checks"]
            },
            "annotations": annotations("List workspace checks")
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
            "outputSchema": {
                "type": "object",
                "description": "Migrated Precono document.",
                "additionalProperties": true
            },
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
            "name": "precono_preview_fix",
            "title": "Preview safe fix diffs",
            "description": "Compute a read-only unified diff preview for safe fixes from supplied or collected workspace diagnostics. Never writes files.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "diagnostics": diagnostics_input_schema(),
                    "checks": {"type": "array", "items": {"type": "string"}}
                }
            },
            "outputSchema": fix_output_schema(),
            "annotations": annotations("Preview safe fix diffs")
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
            "outputSchema": {
                "type": "object",
                "oneOf": [
                    {
                        "type": "object",
                        "properties": {
                            "targets": {"type": "array", "items": {"type": "string"}}
                        },
                        "required": ["targets"]
                    },
                    {
                        "type": "object",
                        "properties": {
                            "target": {"type": "string"},
                            "document": {"type": "object"}
                        },
                        "required": ["target", "document"]
                    }
                ]
            },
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
        json!({
            "name": "precono_verify",
            "title": "Verify fixes against workspace checks",
            "description": "Run configured workspace checks and compare the result against pre-fix diagnostics using content keys, reporting resolved, remaining and new diagnostics. Does not modify files.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "before": diagnostics_input_schema(),
                    "checks": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["before"]
            },
            "outputSchema": verify_schema(),
            "annotations": annotations("Verify fixes against workspace checks")
        }),
    ]
}

fn prompts() -> Vec<Value> {
    vec![
        json!({
            "name": "precono_triage",
            "title": "Triage workspace diagnostics",
            "description": "List configured checks, collect workspace diagnostics and summarize actionable findings for the user.",
            "arguments": [
                {
                    "name": "checks",
                    "description": "Optional comma-separated configured check names.",
                    "required": false
                }
            ]
        }),
        json!({
            "name": "precono_repair",
            "title": "Repair safe workspace fixes",
            "description": "Preview safe fixes, obtain user consent before writing, apply and verify the result.",
            "arguments": [
                {
                    "name": "check",
                    "description": "Optional configured check name to run and verify.",
                    "required": false
                }
            ]
        }),
    ]
}

fn prompt_result(name: &str, arguments: &Value) -> Result<Value, RpcError> {
    let checks = arguments
        .get("checks")
        .and_then(Value::as_str)
        .unwrap_or("");
    let check = arguments.get("check").and_then(Value::as_str).unwrap_or("");
    let (description, text) = match name {
        "precono_triage" => (
            "Triage configured workspace diagnostics with Precono.",
            format!(
                "Use the Precono workspace workflow. Start with precono_list_checks to inspect configured checks. Then call precono_collect (or precono_context with a token budget) to collect normalized diagnostics. The server requires --allow-exec before it may execute repository-defined check commands; if execution is refused, ask the user to restart it with --allow-exec after reviewing .precono/config.json. {}Summarize findings by severity with code, message and location, respect classification/redaction settings, and do not invent diagnostics.",
                if checks.is_empty() {
                    String::new()
                } else {
                    format!("Focus on configured checks: {checks}. ")
                }
            ),
        ),
        "precono_repair" => (
            "Preview, consent-gate, apply and verify safe fixes.",
            format!(
                "Use the Precono safe-repair workflow. Collect diagnostics with precono_collect or use supplied diagnostics, call precono_preview_fix, and show the proposed diff to the user. Never call precono_apply_fix with apply=true without explicit user confirmation, and only when the server has --allow-write. Apply safe fixes only; never request unsafe or manual edits. After applying, call precono_verify and report resolved, remaining and new counts (new regressions must be reported and are not a success). {}Respect classification redaction; do not exfiltrate secret-classified content.",
                if check.is_empty() {
                    String::new()
                } else {
                    format!("Use configured check `{check}` for collection and verification. ")
                }
            ),
        ),
        other => {
            return Err(RpcError::new(
                -32602,
                format!("Unknown prompt: {other}"),
                None,
            ))
        }
    };
    Ok(json!({
        "description": description,
        "messages": [{
            "role": "user",
            "content": {"type": "text", "text": text}
        }]
    }))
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

fn bool_arg(args: &Map<String, Value>, key: &str, default: bool) -> Result<bool, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(format!("argument `{key}` must be a boolean")),
    }
}

fn diagnostics_json(diagnostics: &[Diagnostic]) -> Vec<Value> {
    diagnostics
        .iter()
        .map(|diagnostic| diagnostic.to_value())
        .collect()
}

fn verification_output(before: &[Value], after: &[Diagnostic]) -> Result<Value, String> {
    let mut before_keys = BTreeSet::new();
    for item in before {
        let diagnostic = Diagnostic::from_value(item)
            .map_err(|errors| format!("invalid diagnostic in `before`: {errors}"))?;
        before_keys.insert(content_key(&diagnostic, None));
    }
    let after_keys: BTreeSet<String> = after
        .iter()
        .map(|diagnostic| content_key(diagnostic, None))
        .collect();
    let resolved_keys: Vec<String> = before_keys.difference(&after_keys).cloned().collect();
    let remaining_keys: Vec<String> = before_keys.intersection(&after_keys).cloned().collect();
    let new_keys: Vec<String> = after_keys.difference(&before_keys).cloned().collect();
    let remaining_diagnostics: Vec<Value> = after
        .iter()
        .filter(|diagnostic| before_keys.contains(&content_key(diagnostic, None)))
        .map(|diagnostic| diagnostic.to_value())
        .collect();
    Ok(json!({
        "resolved": resolved_keys.len(),
        "remaining": remaining_keys.len(),
        "new": new_keys.len(),
        "resolved_keys": resolved_keys,
        "remaining_keys": remaining_keys,
        "new_keys": new_keys,
        "remaining_diagnostics": remaining_diagnostics
    }))
}

fn fix_preview(state: &ServerState, diagnostics: &[Value]) -> Result<Value, String> {
    let sources = state.workspace_sources(diagnostics)?;
    let result = apply_fixes(&sources, diagnostics, false);
    let mut diffs = Vec::new();
    let mut changed_files = Vec::new();
    for (artifact, updated) in &result.sources {
        if let Some(original) = sources.get(artifact) {
            if original != updated {
                let diff = unified_diff(artifact, original, updated);
                if !diff.is_empty() {
                    diffs.push(json!({"artifact": artifact, "diff": diff}));
                }
                changed_files.push(artifact.clone());
            }
        }
    }
    Ok(json!({
        "applied": result.applied,
        "skipped": result.skipped,
        "changed_files": changed_files,
        "diffs": diffs
    }))
}

fn tool_list_checks(state: &ServerState, _args: &Map<String, Value>) -> Result<ToolOutput, String> {
    let config = state.load_config()?;
    let checks: Vec<Value> = config
        .checks
        .values()
        .map(|check| {
            let mut object = Map::new();
            object.insert("name".to_string(), json!(check.name));
            object.insert("preset".to_string(), json!(check.preset));
            if let Some(description) = &check.description {
                object.insert("description".to_string(), json!(description));
            }
            Value::Object(object)
        })
        .collect();
    Ok(ToolOutput::json(json!({"checks": checks})))
}

fn tool_collect(state: &ServerState, args: &Map<String, Value>) -> Result<ToolOutput, String> {
    let checks = string_array(args, "checks", false)?;
    let (diagnostics, ran) = state.collect_diagnostics(&checks)?;
    let values = diagnostics_json(&diagnostics);
    Ok(ToolOutput::json(json!({
        "schema_version": precono::SCHEMA_VERSION,
        "diagnostics": values,
        "count": values.len(),
        "checks": ran
    })))
}

fn tool_context(state: &ServerState, args: &Map<String, Value>) -> Result<ToolOutput, String> {
    let checks = string_array(args, "checks", false)?;
    let budget = match args.get("budget") {
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) => Some(
            number
                .as_u64()
                .ok_or_else(|| "argument `budget` must be a non-negative integer".to_string())?,
        ),
        Some(_) => return Err("argument `budget` must be a non-negative integer".to_string()),
    };
    let use_baseline = bool_arg(args, "baseline", false)?;
    let (diagnostics, ran) = state.collect_diagnostics(&checks)?;
    let total = diagnostics.len();
    let diagnostics = if use_baseline {
        let config = state.load_config()?;
        let path = config.baseline_path();
        if !path.is_file() {
            return Err(format!("baseline file {} was not found", path.display()));
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("cannot read baseline {}: {error}", path.display()))?;
        let value: Value = serde_json::from_str(&text)
            .map_err(|error| format!("baseline {}: invalid JSON: {error}", path.display()))?;
        let baseline = Baseline::from_value(&value)
            .map_err(|errors| format!("baseline {}: {errors}", path.display()))?;
        let diff = baseline.diff(&diagnostics, None);
        let new_keys: BTreeSet<String> = diff.new.into_iter().collect();
        diagnostics
            .into_iter()
            .filter(|diagnostic| new_keys.contains(&content_key(diagnostic, None)))
            .collect()
    } else {
        diagnostics
    };
    let values = diagnostics_json(&diagnostics);
    let context = to_agent_context(&values, budget);
    Ok(ToolOutput::with_text(
        json!({
            "context": context,
            "count": values.len(),
            "total": total,
            "checks": ran
        }),
        context,
    ))
}

fn tool_preview_fix(state: &ServerState, args: &Map<String, Value>) -> Result<ToolOutput, String> {
    let diagnostics = state.diagnostics_from_args(args)?;
    Ok(ToolOutput::json(fix_preview(state, &diagnostics)?))
}

fn tool_apply_fix(state: &ServerState, args: &Map<String, Value>) -> Result<ToolOutput, String> {
    let apply = bool_arg(args, "apply", false)?;
    let verify = bool_arg(args, "verify", false)?;
    let diagnostics = state.diagnostics_from_args(args)?;
    if !apply {
        return Ok(ToolOutput::json(fix_preview(state, &diagnostics)?));
    }
    if !state.allow_write {
        return Err(
            "write access is disabled; restart precono-mcp with --allow-write to apply fixes"
                .to_string(),
        );
    }
    let sources = state.workspace_sources(&diagnostics)?;
    let result = apply_fixes(&sources, &diagnostics, false);
    let mut diffs = Vec::new();
    let mut changed_files = Vec::new();
    let mut changes: Vec<(std::path::PathBuf, Vec<u8>)> = Vec::new();
    for (artifact, updated) in &result.sources {
        if let Some(original) = sources.get(artifact) {
            if original != updated {
                let diff = unified_diff(artifact, original, updated);
                if !diff.is_empty() {
                    diffs.push(json!({"artifact": artifact, "diff": diff}));
                }
                let (_key, path) =
                    precono::workspace::resolve_artifact(&state.workspace, artifact)?;
                changes.push((path, updated.as_bytes().to_vec()));
                changed_files.push(artifact.clone());
            }
        }
    }
    precono::workspace::write_files_transactional(&changes)?;
    let mut output = json!({
        "applied": result.applied,
        "skipped": result.skipped,
        "changed_files": changed_files,
        "diffs": diffs
    });
    if verify {
        let checks = string_array(args, "checks", false)?;
        let (after, _) = state.collect_diagnostics(&checks)?;
        output
            .as_object_mut()
            .expect("apply output is an object")
            .insert(
                "verification".to_string(),
                verification_output(&diagnostics, &after)?,
            );
    }
    Ok(ToolOutput::json(output))
}

fn tool_verify(state: &ServerState, args: &Map<String, Value>) -> Result<ToolOutput, String> {
    let before = require_arg(args, "before")?
        .as_array()
        .ok_or_else(|| "argument `before` must be an array".to_string())?;
    let checks = string_array(args, "checks", false)?;
    let (after, _) = state.collect_diagnostics(&checks)?;
    Ok(ToolOutput::json(verification_output(before, &after)?))
}

fn call_tool(
    state: &ServerState,
    name: &str,
    args: &Map<String, Value>,
) -> Result<ToolOutput, String> {
    match name {
        "precono_agent_context" => tool_agent_context(args),
        "precono_apply_fix" => tool_apply_fix(state, args),
        "precono_canonicalize" => tool_canonicalize(args),
        "precono_ci_format" => tool_ci_format(args),
        "precono_collect" => tool_collect(state, args),
        "precono_context" => tool_context(state, args),
        "precono_fix" => tool_fix(args),
        "precono_list_checks" => tool_list_checks(state, args),
        "precono_migrate" => tool_migrate(args),
        "precono_negotiate_schema" => tool_negotiate(args),
        "precono_preview_fix" => tool_preview_fix(state, args),
        "precono_profile_trust" => tool_profile_trust(args),
        "precono_schema" => tool_schema(args),
        "precono_validate" => tool_validate(args),
        "precono_verify" => tool_verify(state, args),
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
    let message = if message.trim().is_empty() {
        "tool execution failed".to_string()
    } else {
        message.to_string()
    };
    let structured = json!({
        "schema_version": precono::SCHEMA_VERSION,
        "diagnostics": [{
            "schema_version": precono::SCHEMA_VERSION,
            "source": "mcp",
            "code": "MCP_TOOL_ERROR",
            "severity": "error",
            "message": message
        }]
    });
    let result = json!({
        "content": [{"type": "text", "text": format!("Error: {message}")}],
        "structuredContent": structured,
        "isError": true
    });
    modernize(result, modern, false)
}

fn handle_request(
    state: &ServerState,
    method: &str,
    params: &Value,
    modern: bool,
) -> Result<Value, RpcError> {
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
                "capabilities": {"tools": {}, "resources": {}, "prompts": {}},
                "serverInfo": server_info(),
                "instructions": INSTRUCTIONS
            }))
        }
        "server/discover" => Ok(modernize(
            json!({
                "supportedVersions": [MODERN_VERSION],
                "capabilities": {"tools": {}, "resources": {}, "prompts": {}},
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
            match call_tool(state, name, &arguments) {
                Ok(output) => Ok(tool_result_output(output, modern)),
                Err(message) => Ok(tool_result_error(&message, modern)),
            }
        }
        "prompts/list" => Ok(modernize(json!({"prompts": prompts()}), modern, true)),
        "prompts/get" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Err(RpcError::new(
                    -32602,
                    "Invalid params: missing prompt name",
                    None,
                ));
            };
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.is_object() && !arguments.is_null() {
                return Err(RpcError::new(
                    -32602,
                    "Invalid params: prompt arguments must be an object",
                    None,
                ));
            }
            prompt_result(name, &arguments).map(|result| modernize(result, modern, false))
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

fn handle_message(state: &ServerState, message: &Value) -> Option<Value> {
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
    match handle_request(state, method, &params, modern) {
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
    "Usage: precono-mcp [options]\n\nStdio Model Context Protocol server for Precono 0.3.0. Reads newline-delimited\nJSON-RPC 2.0 requests on stdin and writes newline-delimited responses on stdout.\nSupports MCP 2026-07-28 (server/discover) and legacy initialize clients.\n\nOptions:\n  --workspace DIR       Workspace root for workspace tools (default: cwd)\n  --config FILE         Path to .precono/config.json\n  --allow-write         Enable precono_apply_fix file writes (default: off)\n  --allow-exec          Enable configured check command execution (default: off)\n  --trusted-config-sha256 HASH  Pin .precono/config.json SHA-256 (repeatable)\n  --timeout SECONDS     Workspace command timeout (default: 120)\n  --max-output-bytes N  Per-command output cap (default: 8388608)\n  --profile FILE        Profile fragment JSON file (repeatable)\n  --registry FILE       Profile-registry JSON file (repeatable)\n  --max-classification LEVEL  Classification boundary for returned diagnostics\n  --redaction-mode MODE       redact (default) or drop\n  --http ADDR           Serve stateless MCP over HTTP (e.g. 127.0.0.1:8765)\n  --http-token-env NAME Read bearer token from environment variable NAME\n                         (default: PRECONO_MCP_TOKEN)\n  --allow-unauthenticated-http  Allow HTTP transport without a bearer token\n                         (only for explicit local/trusted use)\n  -h, --help            Show this help\n  -v, --version         Show the version\n"
        .to_string()
}

fn parse_server_state(args: &[String]) -> Result<Option<ServerState>, (i32, String)> {
    let mut workspace: Option<PathBuf> = None;
    let mut config_override: Option<PathBuf> = None;
    let mut allow_write = false;
    let mut allow_exec = false;
    let mut trusted_config_hashes: Vec<String> = Vec::new();
    let mut http_addr: Option<String> = None;
    let mut http_token_env = "PRECONO_MCP_TOKEN".to_string();
    let mut allow_unauthenticated_http = false;
    let mut timeout = 120u64;
    let mut max_output_bytes = 8 * 1024 * 1024usize;
    let mut profile_paths: Vec<String> = Vec::new();
    let mut registry_paths: Vec<String> = Vec::new();
    let mut max_classification: Option<Classification> = None;
    let mut redaction_mode = RedactionMode::Redact;
    let mut index = 0;
    while index < args.len() {
        let take = |index: &mut usize, flag: &str| -> Result<String, (i32, String)> {
            *index += 1;
            args.get(*index)
                .cloned()
                .ok_or_else(|| (2, format!("precono-mcp: {flag} requires a value")))
        };
        match args[index].as_str() {
            "-h" | "--help" => {
                print!("{}", usage());
                return Ok(None);
            }
            "-v" | "--version" | "version" => {
                println!("{}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--workspace" => workspace = Some(PathBuf::from(take(&mut index, "--workspace")?)),
            "--config" => config_override = Some(PathBuf::from(take(&mut index, "--config")?)),
            "--allow-write" => allow_write = true,
            "--allow-exec" => allow_exec = true,
            "--trusted-config-sha256" => {
                let value = take(&mut index, "--trusted-config-sha256")?;
                if value.len() != 64
                    || !value.chars().all(|character| character.is_ascii_hexdigit())
                {
                    return Err((
                        2,
                        "precono-mcp: --trusted-config-sha256 must be a 64-character hex SHA-256"
                            .to_string(),
                    ));
                }
                trusted_config_hashes.push(value.to_ascii_lowercase());
            }
            "--http" => {
                let value = take(&mut index, "--http")?;
                if value.is_empty() {
                    return Err((2, "precono-mcp: --http requires an ADDR".to_string()));
                }
                http_addr = Some(value);
            }
            "--http-token-env" => {
                let value = take(&mut index, "--http-token-env")?;
                if value.is_empty() {
                    return Err((
                        2,
                        "precono-mcp: --http-token-env requires a variable name".to_string(),
                    ));
                }
                http_token_env = value;
            }
            "--allow-unauthenticated-http" => allow_unauthenticated_http = true,
            "--timeout" => {
                let value = take(&mut index, "--timeout")?;
                timeout = value
                    .parse::<u64>()
                    .map_err(|_| (2, "precono-mcp: --timeout must be an integer".to_string()))?;
            }
            "--max-output-bytes" => {
                let value = take(&mut index, "--max-output-bytes")?;
                max_output_bytes = value.parse::<usize>().map_err(|_| {
                    (
                        2,
                        "precono-mcp: --max-output-bytes must be an integer".to_string(),
                    )
                })?;
            }
            "--profile" => profile_paths.push(take(&mut index, "--profile")?),
            "--registry" => registry_paths.push(take(&mut index, "--registry")?),
            "--max-classification" => {
                let value = take(&mut index, "--max-classification")?;
                max_classification = Some(
                    value
                        .parse::<Classification>()
                        .map_err(|message| (2, format!("precono-mcp: {message}")))?,
                );
            }
            "--redaction-mode" => {
                let value = take(&mut index, "--redaction-mode")?;
                redaction_mode = value
                    .parse::<RedactionMode>()
                    .map_err(|message| (2, format!("precono-mcp: {message}")))?;
            }
            other => {
                return Err((2, format!("precono-mcp: unknown argument: {other}")));
            }
        }
        index += 1;
    }
    let workspace = match workspace {
        Some(path) => path,
        None => std::env::current_dir()
            .map_err(|error| (2, format!("precono-mcp: cannot determine cwd: {error}")))?,
    };
    let workspace = precono::workspace::canonical_root(&workspace)
        .map_err(|message| (2, format!("precono-mcp: {message}")))?;
    let mut profile_paths_all = profile_paths;
    profile_paths_all.extend(registry_paths);
    let loaded = cli_support::load_profiles(&profile_paths_all)
        .map_err(|message| (2, format!("precono-mcp: {message}")))?;
    if !loaded.json_errors.is_empty() || !loaded.violations.is_empty() {
        let mut messages = loaded.json_errors.clone();
        for (path, violation) in &loaded.violations {
            messages.push(cli_support::format_violation(path, violation));
        }
        return Err((
            2,
            format!("precono-mcp: invalid profiles:\n{}", messages.join("\n")),
        ));
    }
    let http_token = if http_addr.is_some() && !allow_unauthenticated_http {
        let value = std::env::var(&http_token_env).unwrap_or_default();
        if value.trim().is_empty() {
            return Err((
                2,
                format!(
                    "precono-mcp: HTTP transport requires a bearer token in ${http_token_env} or --allow-unauthenticated-http"
                ),
            ));
        }
        Some(value)
    } else {
        None
    };
    Ok(Some(ServerState {
        workspace,
        config_override,
        allow_write,
        allow_exec,
        trusted_config_hashes,
        http_addr,
        http_token,
        limits: RunLimits {
            timeout: Some(Duration::from_secs(timeout)),
            max_output_bytes,
        },
        profiles: loaded.profiles,
        max_classification,
        redaction_mode,
    }))
}

fn handle_json_value(state: &ServerState, value: &Value) -> Option<Value> {
    match value {
        Value::Array(items) => {
            let mut responses = Vec::new();
            for item in items {
                if let Some(response) = handle_message(state, item) {
                    responses.push(response);
                }
            }
            if responses.is_empty() {
                None
            } else {
                Some(Value::Array(responses))
            }
        }
        _ => handle_message(state, value),
    }
}

struct HttpRequest {
    method: String,
    path: String,
    headers: std::collections::BTreeMap<String, String>,
    body: Vec<u8>,
}

fn read_http_request(stream: &mut TcpStream) -> io::Result<Option<HttpRequest>> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Ok(None);
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(index) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            header_end = index;
            break;
        }
        if buffer.len() > 64 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "request headers too large",
            ));
        }
    }
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let path = parts
        .next()
        .unwrap_or("/")
        .split('?')
        .next()
        .unwrap_or("/")
        .to_string();
    let mut headers = std::collections::BTreeMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let content_length = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    if content_length > 8 * 1024 * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "request body too large",
        ));
    }
    let body_start = header_end + 4;
    let mut body = buffer[body_start..].to_vec();
    while body.len() < content_length {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(content_length);
    Ok(Some(HttpRequest {
        method,
        path,
        headers,
        body,
    }))
}

fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
    extra_headers: &[(&str, &str)],
) -> io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in extra_headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn http_response_for(
    state: &ServerState,
    request: &HttpRequest,
) -> (String, String, Vec<u8>, Vec<(&'static str, String)>) {
    let json_type = "application/json".to_string();
    if request.method == "GET" && request.path == "/healthz" {
        return (
            "200 OK".to_string(),
            json_type,
            br#"{"status":"ok","service":"precono-mcp"}"#.to_vec(),
            Vec::new(),
        );
    }
    if request.method == "GET" && request.path == "/.well-known/oauth-protected-resource" {
        let host = request
            .headers
            .get("host")
            .cloned()
            .unwrap_or_else(|| "localhost".to_string());
        let public = std::env::var("PRECONO_MCP_PUBLIC_URL")
            .ok()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| format!("http://{host}"));
        let resource = format!("{}/mcp", public.trim_end_matches('/'));
        let mut metadata = Map::new();
        metadata.insert("resource".to_string(), json!(resource));
        metadata.insert("bearer_methods_supported".to_string(), json!(["header"]));
        if let Ok(servers) = std::env::var("PRECONO_MCP_AUTHORIZATION_SERVER") {
            let servers: Vec<String> = servers
                .split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .collect();
            if !servers.is_empty() {
                metadata.insert("authorization_servers".to_string(), json!(servers));
            }
        }
        return (
            "200 OK".to_string(),
            json_type,
            serde_json::to_vec(&Value::Object(metadata)).unwrap_or_default(),
            Vec::new(),
        );
    }
    if request.path != "/mcp" && request.path != "/" {
        return (
            "404 Not Found".to_string(),
            json_type,
            br#"{"error":"not_found"}"#.to_vec(),
            Vec::new(),
        );
    }
    if request.method != "POST" {
        return (
            "405 Method Not Allowed".to_string(),
            json_type,
            br#"{"error":"method_not_allowed"}"#.to_vec(),
            vec![("Allow", "POST".to_string())],
        );
    }
    if let Some(token) = &state.http_token {
        let expected = format!("Bearer {token}");
        let authorized = request
            .headers
            .get("authorization")
            .map(|value| value.eq_ignore_ascii_case(&expected))
            .unwrap_or(false);
        if !authorized {
            return (
                "401 Unauthorized".to_string(),
                json_type,
                br#"{"error":"unauthorized"}"#.to_vec(),
                vec![(
                    "WWW-Authenticate",
                    "Bearer resource_metadata=\"/.well-known/oauth-protected-resource\""
                        .to_string(),
                )],
            );
        }
    }
    let value: Value = match serde_json::from_slice(&request.body) {
        Ok(value) => value,
        Err(error) => {
            let response = error_response(
                Value::Null,
                &RpcError::new(-32700, format!("Parse error: {error}"), None),
            );
            return (
                "200 OK".to_string(),
                json_type,
                serde_json::to_vec(&response).unwrap_or_default(),
                Vec::new(),
            );
        }
    };
    match handle_json_value(state, &value) {
        Some(response) => (
            "200 OK".to_string(),
            json_type,
            serde_json::to_vec(&response).unwrap_or_default(),
            Vec::new(),
        ),
        None => (
            "202 Accepted".to_string(),
            json_type,
            Vec::new(),
            Vec::new(),
        ),
    }
}

fn run_http_server(state: &ServerState, address: &str) -> i32 {
    let listener = match TcpListener::bind(address) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("precono-mcp: cannot listen on {address}: {error}");
            return 1;
        }
    };
    eprintln!(
        "precono-mcp: HTTP transport listening on http://{} (stateless POST /mcp)",
        listener
            .local_addr()
            .map(|addr| addr.to_string())
            .unwrap_or_else(|_| address.to_string())
    );
    for connection in listener.incoming() {
        let mut stream = match connection {
            Ok(stream) => stream,
            Err(error) => {
                eprintln!("precono-mcp: accept error: {error}");
                continue;
            }
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
        let request = match read_http_request(&mut stream) {
            Ok(Some(request)) => request,
            Ok(None) => continue,
            Err(error) => {
                let _ = write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json",
                    format!("{{\"error\":\"{}\"}}", error).as_bytes(),
                    &[],
                );
                continue;
            }
        };
        let (status, content_type, body, headers) = http_response_for(state, &request);
        let header_refs: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        let _ = write_http_response(&mut stream, &status, &content_type, &body, &header_refs);
    }
    0
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let state = match parse_server_state(&args) {
        Ok(Some(state)) => state,
        Ok(None) => return,
        Err((code, message)) => {
            eprintln!("{message}");
            eprint!("{}", usage());
            std::process::exit(code);
        }
    };
    if let Some(address) = state.http_addr.clone() {
        std::process::exit(run_http_server(&state, &address));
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
            Ok(message) => handle_json_value(&state, &message),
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
