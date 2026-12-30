//! Protocol tests for the precono-mcp stdio MCP server.

mod common;

use common::{path_str, TempDir};
use precono::{content_key, profile_digest, Diagnostic};
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

fn run_lines(lines: &[&str]) -> Vec<Value> {
    run_lines_with_args(&[], lines)
}

fn run_lines_with_args(args: &[&str], lines: &[&str]) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_precono-mcp"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn precono-mcp");
    {
        let mut stdin = child.stdin.take().expect("stdin");
        for line in lines {
            writeln!(stdin, "{line}").expect("write request");
        }
    }
    let output = child.wait_with_output().expect("wait precono-mcp");
    assert!(
        output.status.success(),
        "server exited with {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("utf-8 stdout")
        .lines()
        .map(|line| serde_json::from_str(line).expect("response is JSON"))
        .collect()
}

fn modern_call(id: u64, method: &str, params: Value) -> String {
    let mut params = params;
    if params.is_null() {
        params = json!({});
    }
    if let Some(object) = params.as_object_mut() {
        object.insert(
            "_meta".to_string(),
            json!({
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {},
                "io.modelcontextprotocol/clientInfo": {"name": "test-client", "version": "1.0.0"}
            }),
        );
    }
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
}

fn response_for(responses: &[Value], id: u64) -> &Value {
    responses
        .iter()
        .find(|response| response.get("id").and_then(Value::as_u64) == Some(id))
        .unwrap_or_else(|| panic!("missing response for id {id}: {responses:?}"))
}

fn call_tool_structured(responses: &[Value], id: u64) -> Value {
    let response = response_for(responses, id);
    assert!(
        response.get("error").is_none(),
        "unexpected error: {}",
        response["error"]
    );
    response["result"]["structuredContent"].clone()
}

fn call_tool_text(responses: &[Value], id: u64) -> String {
    response_for(responses, id)["result"]["content"][0]["text"]
        .as_str()
        .expect("text content")
        .to_string()
}

fn diagnostic_with_safe_fix() -> Value {
    json!({
        "code": "ACME_PARSE_ERROR",
        "severity": "error",
        "message": "Unexpected token.",
        "source": "acme",
        "fix": {
            "applicability": "safe",
            "edits": [{
                "location": {
                    "artifact": "a.txt",
                    "range": {"start": {"offset": 0}, "end": {"offset": 1}}
                },
                "replacement": "X"
            }]
        }
    })
}

#[test]
fn modern_discover_advertises_capabilities_and_cache_hints() {
    let discover = modern_call(1, "server/discover", json!({}));
    let responses = run_lines(&[&discover]);
    let result = &response_for(&responses, 1)["result"];
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["supportedVersions"], json!(["2026-07-28"]));
    assert_eq!(result["capabilities"]["tools"], json!({}));
    assert_eq!(result["capabilities"]["resources"], json!({}));
    assert_eq!(result["capabilities"]["prompts"], json!({}));
    assert_eq!(result["ttlMs"], 3_600_000);
    assert_eq!(result["cacheScope"], "public");
    assert_eq!(
        result["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "precono-mcp"
    );
    assert_eq!(
        result["_meta"]["io.modelcontextprotocol/serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );
    assert!(result["instructions"].as_str().unwrap().contains("Precono"));
}

#[test]
fn modern_tools_list_is_deterministic_and_schema_valid() {
    let request = modern_call(1, "tools/list", json!({}));
    let first_run = run_lines(&[&request]);
    let duplicate = request.clone();
    let second_run = run_lines(&[&duplicate]);
    assert_eq!(first_run, second_run);
    let result = &first_run[0]["result"];
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["ttlMs"], 3_600_000);
    assert_eq!(result["cacheScope"], "public");

    let names: Vec<&str> = result["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec![
            "precono_agent_context",
            "precono_apply_fix",
            "precono_canonicalize",
            "precono_ci_format",
            "precono_collect",
            "precono_context",
            "precono_fix",
            "precono_list_checks",
            "precono_migrate",
            "precono_negotiate_schema",
            "precono_preview_fix",
            "precono_profile_trust",
            "precono_schema",
            "precono_validate",
            "precono_verify"
        ]
    );
    for tool in result["tools"].as_array().unwrap() {
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
        assert_eq!(tool["outputSchema"]["type"], "object", "{tool}");
        assert!(
            tool["outputSchema"].get("properties").is_some()
                || tool["outputSchema"].get("oneOf").is_some()
                || tool["outputSchema"].get("additionalProperties").is_some(),
            "output schema for {} is generic: {}",
            tool["name"],
            tool["outputSchema"]
        );
        if tool["name"] == "precono_apply_fix" {
            assert_eq!(tool["annotations"]["readOnlyHint"], false, "{tool}");
            assert_eq!(tool["annotations"]["destructiveHint"], true, "{tool}");
        } else {
            assert_eq!(tool["annotations"]["readOnlyHint"], true, "{tool}");
        }
        assert!(tool["description"].as_str().is_some(), "{tool}");
    }
}

#[test]
fn modern_validate_tool_reports_valid_and_invalid_documents() {
    let valid = json!({
        "code": "ACME_PARSE_ERROR",
        "severity": "error",
        "message": "bad",
        "source": "acme"
    });
    let invalid = json!({
        "code": "ACME_PARSE_ERROR",
        "severity": "critical",
        "message": "bad",
        "source": "acme"
    });
    let requests = [
        modern_call(
            1,
            "tools/call",
            json!({"name": "precono_validate", "arguments": {"document": valid}}),
        ),
        modern_call(
            2,
            "tools/call",
            json!({"name": "precono_validate", "arguments": {"document": invalid}}),
        ),
        modern_call(
            3,
            "tools/call",
            json!({"name": "precono_validate", "arguments": {"document": {"unknown": 1}}}),
        ),
    ];
    let refs: Vec<&str> = requests.iter().map(String::as_str).collect();
    let responses = run_lines(&refs);
    let first = call_tool_structured(&responses, 1);
    assert_eq!(first["valid"], true);
    assert_eq!(first["target"], "diagnostic");
    assert_eq!(first["errors"], json!([]));

    let second = call_tool_structured(&responses, 2);
    assert_eq!(second["valid"], false);
    assert_eq!(second["target"], "diagnostic");
    let errors = second["errors"].as_array().unwrap();
    assert!(errors.iter().any(|error| {
        error["pointer"] == "/severity"
            && error["keyword"] == "enum"
            && error["message"].is_string()
    }));

    let third = response_for(&responses, 3);
    assert_eq!(third["result"]["isError"], true);
    assert!(call_tool_text(&responses, 3).contains("cannot determine Precono document target"));
}

#[test]
fn modern_tool_surface_covers_helpers() {
    let trust_profile = json!({
        "profile": "acme",
        "source": "acme",
        "schema_version": "0.3.0",
        "code_prefixes": ["ACME_"]
    });
    let digest = profile_digest(&trust_profile);
    let signed_profile = json!({
        "profile": "acme",
        "source": "acme",
        "schema_version": "0.3.0",
        "code_prefixes": ["ACME_"],
        "signature": {"algorithm": "ed25519", "keyid": "key-1", "value": "c2ln"}
    });
    let signed_digest = profile_digest(&signed_profile);
    let requests = [
        modern_call(
            1,
            "tools/call",
            json!({"name": "precono_canonicalize", "arguments": {"document": {"b": 1, "a": 2}}}),
        ),
        modern_call(
            2,
            "tools/call",
            json!({"name": "precono_migrate", "arguments": {"document": {
                "schema_version": "0.2.0",
                "code": "ACME_PARSE_ERROR",
                "severity": "error",
                "message": "bad",
                "source": "acme",
                "location": {"document": "a.adoc", "element_id": "sec1"}
            }}}),
        ),
        modern_call(
            3,
            "tools/call",
            json!({"name": "precono_fix", "arguments": {
                "diagnostics": [diagnostic_with_safe_fix()],
                "sources": {"a.txt": "abc"}
            }}),
        ),
        modern_call(
            4,
            "tools/call",
            json!({"name": "precono_agent_context", "arguments": {
                "diagnostics": [diagnostic_with_safe_fix()]
            }}),
        ),
        modern_call(
            5,
            "tools/call",
            json!({"name": "precono_ci_format", "arguments": {
                "diagnostics": [diagnostic_with_safe_fix()],
                "format": "junit"
            }}),
        ),
        modern_call(
            6,
            "tools/call",
            json!({"name": "precono_negotiate_schema", "arguments": {
                "offered": ["0.9.0", "0.10.0"],
                "supported": ["0.10.0"]
            }}),
        ),
        modern_call(
            7,
            "tools/call",
            json!({"name": "precono_profile_trust", "arguments": {
                "profile": signed_profile,
                "trusted_keys": {"key-1": signed_digest},
                "revoked_keyids": []
            }}),
        ),
        modern_call(
            8,
            "tools/call",
            json!({"name": "precono_profile_trust", "arguments": {
                "profile": signed_profile,
                "trusted_keys": {"key-1": signed_digest},
                "revoked_keyids": ["key-1"]
            }}),
        ),
        modern_call(
            9,
            "tools/call",
            json!({"name": "precono_profile_trust", "arguments": {
                "profile": trust_profile,
                "trusted_keys": {"key-1": digest},
                "revoked_keyids": []
            }}),
        ),
        modern_call(
            10,
            "tools/call",
            json!({"name": "precono_schema", "arguments": {}}),
        ),
        modern_call(
            11,
            "tools/call",
            json!({"name": "precono_schema", "arguments": {"target": "enums"}}),
        ),
    ];
    let refs: Vec<&str> = requests.iter().map(String::as_str).collect();
    let responses = run_lines(&refs);

    assert_eq!(
        call_tool_structured(&responses, 1),
        json!({"canonical": "{\"a\":2,\"b\":1}"})
    );
    let migrated = call_tool_structured(&responses, 2);
    assert_eq!(migrated["schema_version"], "0.3.0");
    assert_eq!(migrated["location"]["artifact"], "a.adoc");
    assert_eq!(migrated["location"]["pointer"], "sec1");
    assert_eq!(migrated["location"]["pointer_scheme"], "element-id");

    assert_eq!(
        call_tool_structured(&responses, 3),
        json!({"sources": {"a.txt": "Xbc"}, "applied": 1, "skipped": 0})
    );

    let context = call_tool_structured(&responses, 4);
    let context_text = context["context"].as_str().unwrap();
    assert!(context_text.starts_with("precono diagnostics: 1 of 1"));
    assert_eq!(call_tool_text(&responses, 4), context_text);

    let junit = call_tool_structured(&responses, 5);
    assert!(junit["output"].as_str().unwrap().contains("<testsuite"));
    assert_eq!(
        call_tool_text(&responses, 5),
        junit["output"].as_str().unwrap()
    );

    assert_eq!(
        call_tool_structured(&responses, 6),
        json!({"version": "0.10"})
    );
    assert_eq!(
        call_tool_structured(&responses, 7),
        json!({"trust": "trusted"})
    );
    assert_eq!(
        call_tool_structured(&responses, 8),
        json!({"trust": "revoked"})
    );
    assert_eq!(
        call_tool_structured(&responses, 9),
        json!({"trust": "unsigned"})
    );

    let targets = call_tool_structured(&responses, 10);
    assert!(targets["targets"]
        .as_array()
        .unwrap()
        .iter()
        .any(|target| target == "diagnostic"));
    let schema = call_tool_structured(&responses, 11);
    assert_eq!(schema["target"], "enums");
    assert_eq!(schema["document"]["schema_version"], "0.3.0");
    assert!(call_tool_text(&responses, 11).contains("schema_version"));
}

#[test]
fn modern_resources_list_and_read_embedded_schemas() {
    let requests = [
        modern_call(1, "resources/list", json!({})),
        modern_call(
            2,
            "resources/read",
            json!({"uri": "precono://schema/0.3/diagnostic"}),
        ),
        modern_call(3, "resources/templates/list", json!({})),
        modern_call(
            4,
            "resources/read",
            json!({"uri": "precono://schema/0.3/missing"}),
        ),
    ];
    let refs: Vec<&str> = requests.iter().map(String::as_str).collect();
    let responses = run_lines(&refs);
    let list = &response_for(&responses, 1)["result"];
    assert_eq!(list["resultType"], "complete");
    assert_eq!(list["ttlMs"], 3_600_000);
    let resources = list["resources"].as_array().unwrap();
    assert_eq!(resources.len(), precono::EMBEDDED_SCHEMA_TARGETS.len());
    assert!(resources
        .iter()
        .all(|resource| resource["mimeType"] == "application/json"));

    let read = &response_for(&responses, 2)["result"];
    assert_eq!(read["resultType"], "complete");
    assert_eq!(read["ttlMs"], 3_600_000);
    assert_eq!(
        read["contents"][0]["uri"],
        "precono://schema/0.3/diagnostic"
    );
    let schema: Value =
        serde_json::from_str(read["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        schema["$id"],
        "https://precono.org/schema/0.3/diagnostic.schema.json"
    );

    let templates = &response_for(&responses, 3)["result"];
    assert_eq!(templates["resourceTemplates"], json!([]));

    assert_eq!(response_for(&responses, 4)["error"]["code"], -32602);
}

#[test]
fn legacy_handshake_and_tools_work_without_modern_fields() {
    let initialize = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "legacy-client", "version": "1.0.0"}
        }
    })
    .to_string();
    let initialized = json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string();
    let list_tools = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}).to_string();
    let ping = json!({"jsonrpc": "2.0", "id": 3, "method": "ping"}).to_string();
    let call = json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": {
            "name": "precono_canonicalize",
            "arguments": {"document": {"b": 1, "a": 2}}
        }
    })
    .to_string();
    let responses = run_lines(&[&initialize, &initialized, &list_tools, &ping, &call]);
    assert_eq!(responses.len(), 4);

    let init_result = &response_for(&responses, 1)["result"];
    assert_eq!(init_result["protocolVersion"], "2025-06-18");
    assert_eq!(init_result["capabilities"]["tools"], json!({}));
    assert_eq!(init_result["serverInfo"]["name"], "precono-mcp");
    assert!(init_result.get("resultType").is_none());

    let tools = &response_for(&responses, 2)["result"];
    assert!(tools["tools"].is_array());
    assert!(tools.get("resultType").is_none());
    assert!(tools.get("ttlMs").is_none());

    assert_eq!(response_for(&responses, 3)["result"], json!({}));

    let canonical = &response_for(&responses, 4)["result"];
    assert!(canonical.get("resultType").is_none());
    assert_eq!(
        canonical["structuredContent"],
        json!({"canonical": "{\"a\":2,\"b\":1}"})
    );
}

#[test]
fn protocol_errors_and_version_negotiation() {
    let requests = [
        modern_call(1, "tools/list", json!({})).replace("2026-07-28", "2025-11-25"),
        modern_call(2, "unknown/method", json!({})),
        modern_call(
            3,
            "tools/call",
            json!({"name": "no_such_tool", "arguments": {}}),
        ),
        modern_call(
            4,
            "tools/call",
            json!({"name": "precono_fix", "arguments": {}}),
        ),
    ];
    let refs: Vec<&str> = requests.iter().map(String::as_str).collect();
    let responses = run_lines(&refs);

    let version_error = &response_for(&responses, 1)["error"];
    assert_eq!(version_error["code"], -32022);
    assert_eq!(version_error["data"]["supported"], json!(["2026-07-28"]));
    assert_eq!(version_error["data"]["requested"], "2025-11-25");

    assert_eq!(response_for(&responses, 2)["error"]["code"], -32601);
    assert_eq!(response_for(&responses, 3)["error"]["code"], -32602);

    let tool_error = response_for(&responses, 4);
    assert_eq!(tool_error["result"]["isError"], true);
    assert_eq!(tool_error["result"]["resultType"], "complete");
    let error_payload = &tool_error["result"]["structuredContent"];
    assert_eq!(error_payload["schema_version"], "0.3.0");
    assert_eq!(error_payload["diagnostics"][0]["source"], "mcp");
    assert_eq!(error_payload["diagnostics"][0]["code"], "MCP_TOOL_ERROR");
    assert_eq!(error_payload["diagnostics"][0]["severity"], "error");
    assert!(error_payload["diagnostics"][0]["message"].is_string());
    assert!(call_tool_text(&responses, 4).contains("missing required argument"));
}

#[test]
fn malformed_json_returns_parse_error_and_server_continues() {
    let ping = modern_call(2, "ping", json!({}));
    let responses = run_lines(&["{not json", &ping]);
    assert_eq!(responses.len(), 2);
    assert_eq!(responses[0]["id"], Value::Null);
    assert_eq!(responses[0]["error"]["code"], -32700);
    assert_eq!(responses[1]["id"], 2);
    assert_eq!(responses[1]["result"]["resultType"], "complete");
}

#[test]
fn notifications_produce_no_output() {
    let notification = json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string();
    let responses = run_lines(&[&notification]);
    assert!(responses.is_empty());
}

fn workspace_fixture(label: &str) -> (TempDir, Value, Value) {
    let dir = TempDir::new(label);
    fs::write(dir.join("a.txt"), "let x = 1;\n").unwrap();
    let diagnostic = json!({
        "code": "ACME_FIX",
        "severity": "warning",
        "message": "rename x to y",
        "source": "acme",
        "location": {"artifact": "a.txt"},
        "fix": {
            "applicability": "safe",
            "edits": [{
                "location": {
                    "artifact": "a.txt",
                    "range": {"start": {"offset": 4}, "end": {"offset": 5}}
                },
                "replacement": "y"
            }]
        }
    });
    let diagnostics_path = dir.write(
        "diagnostics.json",
        &json!({"schema_version": "0.3.0", "diagnostics": [diagnostic]}).to_string(),
    );
    let config = json!({
        "checks": {
            "lint": {
                "preset": "sarif",
                "command": [
                    env!("CARGO_BIN_EXE_precono"),
                    "report",
                    "--format",
                    "sarif",
                    path_str(&diagnostics_path)
                ],
                "description": "fixture lint"
            }
        }
    });
    let config_dir = dir.join(".precono");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(config_dir.join("config.json"), config.to_string()).unwrap();
    (
        dir,
        diagnostic,
        json!({"config_dir": path_str(&config_dir)}),
    )
}

#[test]
fn workspace_list_collect_and_context_tools() {
    let (dir, _diagnostic, _) = workspace_fixture("mcp-workspace-read");
    let workspace = path_str(dir.path());
    let requests = [
        modern_call(
            1,
            "tools/call",
            json!({"name": "precono_list_checks", "arguments": {}}),
        ),
        modern_call(
            2,
            "tools/call",
            json!({"name": "precono_collect", "arguments": {}}),
        ),
        modern_call(
            3,
            "tools/call",
            json!({"name": "precono_context", "arguments": {"budget": 200}}),
        ),
    ];
    let refs: Vec<&str> = requests.iter().map(String::as_str).collect();
    let responses = run_lines_with_args(&["--workspace", &workspace, "--allow-exec"], &refs);
    let checks = call_tool_structured(&responses, 1);
    assert_eq!(checks["checks"][0]["name"], "lint");
    assert_eq!(checks["checks"][0]["preset"], "sarif");

    let collected = call_tool_structured(&responses, 2);
    assert_eq!(collected["count"], 1);
    assert_eq!(collected["diagnostics"][0]["code"], "ACME_FIX");

    let context = call_tool_structured(&responses, 3);
    assert!(context["context"].as_str().unwrap().contains("ACME_FIX"));
    assert_eq!(context["count"], 1);

    // Baseline filtering drops known diagnostics.
    let diagnostic = Diagnostic::from_value(&json!({
        "code": "ACME_FIX",
        "severity": "warning",
        "message": "rename x to y",
        "source": "acme",
        "location": {"artifact": "a.txt"}
    }))
    .unwrap();
    let key = content_key(&diagnostic, None);
    let baseline = json!({"schema_version": "0.3.0", "keys": {key: 1}});
    fs::write(dir.join(".precono/baseline.json"), baseline.to_string()).unwrap();
    let request = modern_call(
        4,
        "tools/call",
        json!({"name": "precono_context", "arguments": {"baseline": true}}),
    );
    let responses = run_lines_with_args(&["--workspace", &workspace, "--allow-exec"], &[&request]);
    let context = call_tool_structured(&responses, 4);
    assert_eq!(context["count"], 0);
    assert!(context["total"].as_u64().unwrap() >= 1);
}

#[test]
fn workspace_preview_apply_fix_is_consent_gated() {
    let (dir, diagnostic, _) = workspace_fixture("mcp-workspace-write");
    let workspace = path_str(dir.path());
    let preview = modern_call(
        1,
        "tools/call",
        json!({"name": "precono_preview_fix", "arguments": {"diagnostics": [diagnostic]}}),
    );
    let responses = run_lines_with_args(&["--workspace", &workspace], &[&preview]);
    let output = call_tool_structured(&responses, 1);
    assert_eq!(output["changed_files"][0], "a.txt");
    assert!(output["diffs"][0]["diff"]
        .as_str()
        .unwrap()
        .contains("+let y = 1;"));
    assert_eq!(
        fs::read_to_string(dir.join("a.txt")).unwrap(),
        "let x = 1;\n"
    );

    let apply = modern_call(
        2,
        "tools/call",
        json!({"name": "precono_apply_fix", "arguments": {"diagnostics": [diagnostic], "apply": true}}),
    );
    let responses = run_lines_with_args(&["--workspace", &workspace], &[&apply]);
    assert_eq!(response_for(&responses, 2)["result"]["isError"], true);
    assert!(call_tool_text(&responses, 2).contains("--allow-write"));
    assert_eq!(
        fs::read_to_string(dir.join("a.txt")).unwrap(),
        "let x = 1;\n"
    );

    let responses = run_lines_with_args(&["--workspace", &workspace, "--allow-write"], &[&apply]);
    let output = call_tool_structured(&responses, 2);
    assert_eq!(output["changed_files"][0], "a.txt");
    assert!(output["applied"].as_u64().unwrap() >= 1);
    assert_eq!(
        fs::read_to_string(dir.join("a.txt")).unwrap(),
        "let y = 1;\n"
    );
}

#[test]
fn workspace_fix_refuses_unsafe_and_path_escape() {
    let (dir, _diagnostic, _) = workspace_fixture("mcp-workspace-safety");
    let workspace = path_str(dir.path());
    let unsafe_diag = json!({
        "code": "ACME_UNSAFE",
        "severity": "warning",
        "message": "unsafe",
        "source": "acme",
        "fix": {
            "applicability": "unsafe",
            "edits": [{
                "location": {
                    "artifact": "a.txt",
                    "range": {"start": {"offset": 0}, "end": {"offset": 1}}
                },
                "replacement": "Z"
            }]
        }
    });
    let request = modern_call(
        1,
        "tools/call",
        json!({"name": "precono_apply_fix", "arguments": {
            "diagnostics": [unsafe_diag], "apply": true
        }}),
    );
    let responses = run_lines_with_args(&["--workspace", &workspace, "--allow-write"], &[&request]);
    let output = call_tool_structured(&responses, 1);
    assert_eq!(output["applied"], 0);
    assert!(output["skipped"].as_u64().unwrap() >= 1);
    assert_eq!(
        fs::read_to_string(dir.join("a.txt")).unwrap(),
        "let x = 1;\n"
    );

    fs::write(dir.join("outside.txt"), "outside\n").unwrap();
    let escape_diag = json!({
        "code": "ACME_ESCAPE",
        "severity": "warning",
        "message": "escape",
        "source": "acme",
        "fix": {
            "applicability": "safe",
            "edits": [{
                "location": {
                    "artifact": "../outside.txt",
                    "range": {"start": {"offset": 0}, "end": {"offset": 1}}
                },
                "replacement": "Z"
            }]
        }
    });
    let request = modern_call(
        2,
        "tools/call",
        json!({"name": "precono_preview_fix", "arguments": {"diagnostics": [escape_diag]}}),
    );
    let responses = run_lines_with_args(&["--workspace", &workspace], &[&request]);
    assert_eq!(response_for(&responses, 2)["result"]["isError"], true);
    assert_eq!(
        fs::read_to_string(dir.join("outside.txt")).unwrap(),
        "outside\n"
    );
}

#[test]
fn workspace_verify_reports_resolved_and_remaining() {
    let (dir, diagnostic, _) = workspace_fixture("mcp-workspace-verify");
    let workspace = path_str(dir.path());
    let other = json!({
        "code": "ACME_OTHER",
        "severity": "warning",
        "message": "other",
        "source": "acme"
    });
    let resolved_request = modern_call(
        1,
        "tools/call",
        json!({"name": "precono_verify", "arguments": {"before": [other]}}),
    );
    let remaining_request = modern_call(
        2,
        "tools/call",
        json!({"name": "precono_verify", "arguments": {"before": [diagnostic]}}),
    );
    let refs = [resolved_request.as_str(), remaining_request.as_str()];
    let responses = run_lines_with_args(&["--workspace", &workspace, "--allow-exec"], &refs);
    let resolved = call_tool_structured(&responses, 1);
    assert_eq!(resolved["resolved"], 1);
    assert_eq!(resolved["remaining"], 0);
    assert_eq!(resolved["new"], 1);

    let remaining = call_tool_structured(&responses, 2);
    assert_eq!(remaining["remaining"], 1);
    assert_eq!(remaining["resolved"], 0);
}

#[test]
fn workspace_exec_gate_and_config_hash_pinning() {
    let (dir, _diagnostic, _) = workspace_fixture("mcp-workspace-exec-trust");
    let workspace = path_str(dir.path());
    let collect = modern_call(
        1,
        "tools/call",
        json!({"name": "precono_collect", "arguments": {}}),
    );
    let responses = run_lines_with_args(&["--workspace", &workspace], &[&collect]);
    assert_eq!(response_for(&responses, 1)["result"]["isError"], true);
    let error = call_tool_structured(&responses, 1);
    assert_eq!(error["diagnostics"][0]["code"], "MCP_TOOL_ERROR");
    assert!(call_tool_text(&responses, 1).contains("--allow-exec"));

    let config_bytes = fs::read(dir.join(".precono/config.json")).unwrap();
    let digest = precono::sha256::sha256_hex(&config_bytes);
    let responses = run_lines_with_args(
        &[
            "--workspace",
            &workspace,
            "--allow-exec",
            "--trusted-config-sha256",
            &digest,
        ],
        &[&collect],
    );
    let collected = call_tool_structured(&responses, 1);
    assert_eq!(collected["count"], 1);

    let wrong = "0".repeat(64);
    let responses = run_lines_with_args(
        &[
            "--workspace",
            &workspace,
            "--allow-exec",
            "--trusted-config-sha256",
            &wrong,
        ],
        &[&collect],
    );
    assert_eq!(response_for(&responses, 1)["result"]["isError"], true);
    assert!(call_tool_text(&responses, 1).contains("pinned"));
}

#[test]
fn prompts_list_and_get_are_available() {
    let list = modern_call(1, "prompts/list", json!({}));
    let get_triage = modern_call(
        2,
        "prompts/get",
        json!({"name": "precono_triage", "arguments": {"checks": "lint,types"}}),
    );
    let get_repair = modern_call(
        3,
        "prompts/get",
        json!({"name": "precono_repair", "arguments": {"check": "lint"}}),
    );
    let unknown = modern_call(4, "prompts/get", json!({"name": "missing"}));
    let refs = [
        list.as_str(),
        get_triage.as_str(),
        get_repair.as_str(),
        unknown.as_str(),
    ];
    let responses = run_lines(&refs);
    let prompts = response_for(&responses, 1)["result"]["prompts"]
        .as_array()
        .unwrap();
    assert_eq!(prompts.len(), 2);
    assert_eq!(prompts[0]["name"], "precono_triage");
    let triage = &response_for(&responses, 2)["result"];
    let text = triage["messages"][0]["content"]["text"].as_str().unwrap();
    assert!(text.contains("--allow-exec"));
    assert!(text.contains("lint,types"));
    let repair = &response_for(&responses, 3)["result"];
    assert!(repair["messages"][0]["content"]["text"]
        .as_str()
        .unwrap()
        .contains("--allow-write"));
    assert_eq!(response_for(&responses, 4)["error"]["code"], -32602);
}

#[test]
fn http_transport_requires_bearer_auth_and_serves_discover_and_tools() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let addr = format!("127.0.0.1:{port}");
    let mut child = Command::new(env!("CARGO_BIN_EXE_precono-mcp"))
        .args(["--http", &addr])
        .env("PRECONO_MCP_TOKEN", "test-secret-token")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn precono-mcp http");

    let mut ready = false;
    for _ in 0..100 {
        if TcpStream::connect(&addr).is_ok() {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(ready, "HTTP server did not start");

    fn request(addr: &str, raw: &str) -> String {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream.write_all(raw.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }

    let unauthorized = request(
        &addr,
        "POST /mcp HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}",
    );
    assert!(unauthorized.starts_with("HTTP/1.1 401"), "{unauthorized}");
    assert!(
        unauthorized
            .to_ascii_lowercase()
            .contains("www-authenticate: bearer"),
        "{unauthorized}"
    );

    let discover = modern_call(7, "server/discover", json!({}));
    let authorized = request(
        &addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer test-secret-token\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            discover.len(),
            discover
        ),
    );
    assert!(authorized.starts_with("HTTP/1.1 200"), "{authorized}");
    let body = authorized.split("\r\n\r\n").nth(1).unwrap();
    let payload: Value = serde_json::from_str(body).unwrap();
    assert_eq!(
        payload["result"]["supportedVersions"],
        json!(["2026-07-28"])
    );

    let health = request(&addr, "GET /healthz HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert!(health.starts_with("HTTP/1.1 200"), "{health}");
    assert!(health.contains("\"status\":\"ok\""));

    let metadata = request(
        &addr,
        "GET /.well-known/oauth-protected-resource HTTP/1.1\r\nHost: localhost:9999\r\n\r\n",
    );
    assert!(metadata.starts_with("HTTP/1.1 200"), "{metadata}");
    let body = metadata.split("\r\n\r\n").nth(1).unwrap();
    let payload: Value = serde_json::from_str(body).unwrap();
    assert_eq!(payload["resource"], "http://localhost:9999/mcp");
    assert_eq!(payload["bearer_methods_supported"], json!(["header"]));

    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn http_transport_refuses_to_start_without_token() {
    let status = Command::new(env!("CARGO_BIN_EXE_precono-mcp"))
        .args(["--http", "127.0.0.1:0"])
        .env_remove("PRECONO_MCP_TOKEN")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .status()
        .expect("run precono-mcp");
    assert!(!status.success());
}
