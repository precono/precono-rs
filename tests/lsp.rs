//! Integration tests for the `precono-lsp` language server binary.

mod common;

use common::{path_str, TempDir};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_precono-lsp")
}

struct Session {
    child: std::process::Child,
    stdin: ChildStdin,
    reader: BufReader<ChildStdout>,
}

impl Session {
    fn start() -> Self {
        let mut child = Command::new(bin())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn precono-lsp");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        Self {
            child,
            stdin,
            reader: BufReader::new(stdout),
        }
    }

    fn send(&mut self, message: &Value) {
        let body = serde_json::to_string(message).expect("message JSON");
        write!(self.stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).expect("write frame");
        self.stdin.flush().expect("flush");
    }

    fn receive(&mut self) -> Value {
        let mut length: Option<usize> = None;
        loop {
            let mut line = String::new();
            let read = self.reader.read_line(&mut line).expect("read header");
            assert!(read > 0, "server closed the connection");
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                break;
            }
            if let Some(rest) = trimmed.strip_prefix("Content-Length:") {
                length = rest.trim().parse().ok();
            }
        }
        let length = length.expect("Content-Length header");
        let mut body = vec![0u8; length];
        self.reader.read_exact(&mut body).expect("read body");
        serde_json::from_slice(&body).expect("message JSON")
    }

    fn finish(&mut self) {
        self.send(&json!({"jsonrpc": "2.0", "id": 99, "method": "shutdown"}));
        let response = self.receive();
        assert_eq!(response["id"], 99);
        assert_eq!(response["result"], Value::Null);
        self.send(&json!({"jsonrpc": "2.0", "method": "exit"}));
        let _ = self.stdin.flush();
        let status = self.child.wait().expect("wait precono-lsp");
        assert!(status.success(), "precono-lsp exited with {status}");
    }
}

#[test]
fn initialize_publishes_validation_errors_and_shuts_down() {
    let mut session = Session::start();
    session.send(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}));
    let response = session.receive();
    assert_eq!(response["id"], 1);
    assert_eq!(
        response["result"]["capabilities"]["textDocumentSync"]["change"],
        2
    );
    assert_eq!(
        response["result"]["capabilities"]["codeActionProvider"]["codeActionKinds"],
        json!(["quickfix"])
    );
    assert_eq!(
        response["result"]["capabilities"]["diagnosticProvider"]["workspaceDiagnostics"],
        true
    );
    assert_eq!(response["result"]["serverInfo"]["name"], "precono-lsp");

    // Invalid JSON is reported at 0:0.
    session.send(&json!({
        "jsonrpc": "2.0", "method": "textDocument/didOpen",
        "params": {"textDocument": {"uri": "file:///tmp/doc.json", "languageId": "json", "version": 1, "text": "{not json"}}
    }));
    let published = session.receive();
    assert_eq!(published["method"], "textDocument/publishDiagnostics");
    let diagnostics = published["params"]["diagnostics"]
        .as_array()
        .expect("diagnostics");
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0]["source"], "precono");
    assert!(diagnostics[0]["message"]
        .as_str()
        .unwrap()
        .starts_with("invalid JSON"));

    // A schema violation is reported with its pointer and keyword.
    session.send(&json!({
        "jsonrpc": "2.0", "method": "textDocument/didChange",
        "params": {"textDocument": {"uri": "file:///tmp/doc.json", "version": 2},
                   "contentChanges": [{"text": json!({"code": "ACME_X", "severity": "error", "source": "acme"}).to_string()}]}
    }));
    let published = session.receive();
    let diagnostics = published["params"]["diagnostics"]
        .as_array()
        .expect("diagnostics");
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic["message"] == "/message [required]"),
        "{diagnostics:?}"
    );

    session.send(&json!({
        "jsonrpc": "2.0", "method": "textDocument/didClose",
        "params": {"textDocument": {"uri": "file:///tmp/doc.json"}}
    }));
    let published = session.receive();
    assert_eq!(published["params"]["diagnostics"], json!([]));

    session.finish();
}

#[test]
fn code_actions_apply_fix_edits_to_artifact_uris() {
    let dir = TempDir::new("lsp");
    let artifact = dir.write("a.txt", "hello world");
    let document_path = dir.write(
        "diagnostics.json",
        &json!({
            "schema_version": "0.3.0",
            "diagnostics": [{
                "code": "ACME_FIX",
                "severity": "error",
                "message": "m",
                "source": "acme",
                "fix": {"applicability": "safe", "edits": [{
                    "location": {"artifact": "a.txt", "range": {"start": {"offset": 0}, "end": {"offset": 5}}},
                    "replacement": "goodbye"
                }]}
            }]
        })
        .to_string(),
    );
    let document_uri = format!("file://{}", path_str(&document_path));
    let text = std::fs::read_to_string(&document_path).expect("document");

    let mut session = Session::start();
    session.send(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}));
    session.receive();
    session.send(&json!({
        "jsonrpc": "2.0", "method": "textDocument/didOpen",
        "params": {"textDocument": {"uri": document_uri, "languageId": "json", "version": 1, "text": text}}
    }));
    let published = session.receive();
    assert_eq!(published["params"]["diagnostics"], json!([]));

    session.send(&json!({
        "jsonrpc": "2.0", "id": 2, "method": "textDocument/codeAction",
        "params": {"textDocument": {"uri": document_uri}, "range": {
            "start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}
        }, "context": {"diagnostics": []}}
    }));
    let response = session.receive();
    assert_eq!(response["id"], 2);
    let actions = response["result"].as_array().expect("code actions");
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["title"], "Apply fix for ACME_FIX");
    assert_eq!(actions[0]["kind"], "quickfix");
    assert_eq!(actions[0]["isPreferred"], true);
    let changes = actions[0]["edit"]["changes"].as_object().expect("changes");
    assert_eq!(changes.len(), 1);
    let (uri, edits) = changes.iter().next().expect("one change");
    assert!(
        uri.starts_with("file://") && uri.ends_with("/a.txt"),
        "{uri}"
    );
    assert_eq!(edits[0]["newText"], "goodbye");
    assert_eq!(
        edits[0]["range"]["start"],
        json!({"line": 0, "character": 0})
    );
    assert_eq!(edits[0]["range"]["end"], json!({"line": 0, "character": 5}));
    assert!(artifact.exists());
    session.finish();
}

#[test]
fn incremental_sync_uses_utf16_offsets_and_maps_error_ranges() {
    let mut session = Session::start();
    session.send(&json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"capabilities": {"textDocument": {}}}
    }));
    let response = session.receive();
    assert_eq!(response["id"], 1);

    let uri = "file:///tmp/incremental.json";
    let initial = r#"{"message":"😀","code":"ACME_X","severity":"error","source":"acme"}"#;
    session.send(&json!({
        "jsonrpc": "2.0", "method": "textDocument/didOpen",
        "params": {"textDocument": {"uri": uri, "languageId": "json", "version": 1, "text": initial}}
    }));
    assert_eq!(session.receive()["params"]["diagnostics"], json!([]));

    // Replace "error" (line 0, after the emoji which is two UTF-16 units).
    let value_quote = r#"{"message":"😀","code":"ACME_X","severity":"#.encode_utf16().count();
    let error_start = (value_quote + 1) as u64;
    session.send(&json!({
        "jsonrpc": "2.0", "method": "textDocument/didChange",
        "params": {
            "textDocument": {"uri": uri, "version": 2},
            "contentChanges": [{
                "range": {
                    "start": {"line": 0, "character": error_start},
                    "end": {"line": 0, "character": error_start + 5}
                },
                "text": "warning"
            }]
        }
    }));
    assert_eq!(session.receive()["params"]["diagnostics"], json!([]));

    // Replace "warning" with an invalid enum value "critical".
    session.send(&json!({
        "jsonrpc": "2.0", "method": "textDocument/didChange",
        "params": {
            "textDocument": {"uri": uri, "version": 3},
            "contentChanges": [{
                "range": {
                    "start": {"line": 0, "character": error_start},
                    "end": {"line": 0, "character": error_start + 7}
                },
                "text": "critical"
            }]
        }
    }));
    let published = session.receive();
    let diagnostics = published["params"]["diagnostics"]
        .as_array()
        .expect("diagnostics");
    let severity = diagnostics
        .iter()
        .find(|diagnostic| diagnostic["message"] == "/severity [enum]")
        .unwrap_or_else(|| panic!("missing /severity enum diagnostic: {diagnostics:?}"));
    assert_eq!(severity["code"], "enum");
    assert_eq!(severity["data"]["pointer"], "/severity");
    assert_eq!(severity["data"]["keyword"], "enum");
    assert!(severity["codeDescription"]["href"]
        .as_str()
        .unwrap()
        .ends_with("/schema/#diagnostic"));
    let start = value_quote as u64;
    assert_eq!(
        severity["range"]["start"],
        json!({"line": 0, "character": start})
    );
    assert_eq!(
        severity["range"]["end"],
        json!({"line": 0, "character": start + 10})
    );
    session.finish();
}

#[test]
fn pull_diagnostics_and_workspace_diagnostics() {
    let mut session = Session::start();
    session.send(&json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"capabilities": {"textDocument": {"diagnostic": {}}}}
    }));
    let response = session.receive();
    assert_eq!(
        response["result"]["capabilities"]["diagnosticProvider"]["workspaceDiagnostics"],
        true
    );

    let first_uri = "file:///tmp/pull-first.json";
    let first_text = r#"{"message":"m","code":"ACME_X","severity":"error","source":"acme"}"#;
    session.send(&json!({
        "jsonrpc": "2.0", "method": "textDocument/didOpen",
        "params": {"textDocument": {"uri": first_uri, "languageId": "json", "version": 1, "text": first_text}}
    }));
    // Pull clients get no push notification; ask for diagnostics directly.
    session.send(&json!({
        "jsonrpc": "2.0", "id": 2, "method": "textDocument/diagnostic",
        "params": {"textDocument": {"uri": first_uri}}
    }));
    let report = session.receive();
    assert_eq!(report["id"], 2);
    assert_eq!(report["result"]["kind"], "full");
    assert_eq!(report["result"]["items"], json!([]));

    // An invalid document is reported through pull diagnostics.
    let second_uri = "file:///tmp/pull-second.json";
    let second_text = r#"{"message":"m","code":"ACME_X","severity":"critical","source":"acme"}"#;
    session.send(&json!({
        "jsonrpc": "2.0", "method": "textDocument/didOpen",
        "params": {"textDocument": {"uri": second_uri, "languageId": "json", "version": 1, "text": second_text}}
    }));
    session.send(&json!({
        "jsonrpc": "2.0", "id": 3, "method": "textDocument/diagnostic",
        "params": {"textDocument": {"uri": second_uri}}
    }));
    let report = session.receive();
    assert_eq!(report["id"], 3);
    let items = report["result"]["items"].as_array().expect("items");
    assert!(items
        .iter()
        .any(|item| item["message"] == "/severity [enum]"));

    // An incremental edit fixes the value; pull diagnostics become empty.
    let prefix = r#"{"message":"m","code":"ACME_X","severity":""#;
    let start = prefix.encode_utf16().count() as u64;
    session.send(&json!({
        "jsonrpc": "2.0", "method": "textDocument/didChange",
        "params": {
            "textDocument": {"uri": second_uri, "version": 2},
            "contentChanges": [{
                "range": {
                    "start": {"line": 0, "character": start},
                    "end": {"line": 0, "character": start + 8}
                },
                "text": "error"
            }]
        }
    }));
    session.send(&json!({
        "jsonrpc": "2.0", "id": 4, "method": "textDocument/diagnostic",
        "params": {"textDocument": {"uri": second_uri}}
    }));
    let report = session.receive();
    assert_eq!(report["id"], 4);
    assert_eq!(report["result"]["items"], json!([]));

    // Workspace diagnostics include all open documents.
    let third_uri = "file:///tmp/pull-third.json";
    let third_text = r#"{"code":"ACME_X","severity":"error","source":"acme"}"#;
    session.send(&json!({
        "jsonrpc": "2.0", "method": "textDocument/didOpen",
        "params": {"textDocument": {"uri": third_uri, "languageId": "json", "version": 1, "text": third_text}}
    }));
    session.send(&json!({
        "jsonrpc": "2.0", "id": 5, "method": "workspace/diagnostic",
        "params": {"previousResultIds": []}
    }));
    let workspace = session.receive();
    assert_eq!(workspace["id"], 5);
    let workspace_items = workspace["result"]["items"].as_array().expect("items");
    assert_eq!(workspace_items.len(), 3);
    let third = workspace_items
        .iter()
        .find(|item| item["uri"] == third_uri)
        .expect("third document report");
    assert_eq!(third["kind"], "full");
    assert!(third["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["message"] == "/message [required]"));
    session.finish();
}

#[test]
fn code_actions_mark_safe_fixes_preferred() {
    let dir = TempDir::new("lsp-safe");
    let _artifact = dir.write("a.txt", "hello");
    let document_path = dir.write(
        "diagnostics.json",
        &json!({
            "schema_version": "0.3.0",
            "diagnostics": [
                {
                    "code": "ACME_SAFE",
                    "severity": "error",
                    "message": "safe",
                    "source": "acme",
                    "fix": {"applicability": "safe", "edits": [{
                        "location": {"artifact": "a.txt", "range": {"start": {"offset": 0}, "end": {"offset": 1}}},
                        "replacement": "H"
                    }]}
                },
                {
                    "code": "ACME_UNSAFE",
                    "severity": "warning",
                    "message": "unsafe",
                    "source": "acme",
                    "fix": {"applicability": "unsafe", "edits": [{
                        "location": {"artifact": "a.txt", "range": {"start": {"offset": 1}, "end": {"offset": 2}}},
                        "replacement": "E"
                    }]}
                }
            ]
        })
        .to_string(),
    );
    let document_uri = format!("file://{}", path_str(&document_path));
    let text = std::fs::read_to_string(&document_path).expect("document");

    let mut session = Session::start();
    session.send(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}));
    session.receive();
    session.send(&json!({
        "jsonrpc": "2.0", "method": "textDocument/didOpen",
        "params": {"textDocument": {"uri": document_uri, "languageId": "json", "version": 1, "text": text}}
    }));
    let published = session.receive();
    assert_eq!(published["params"]["diagnostics"], json!([]));
    session.send(&json!({
        "jsonrpc": "2.0", "id": 2, "method": "textDocument/codeAction",
        "params": {"textDocument": {"uri": document_uri}, "range": {
            "start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}
        }, "context": {"diagnostics": []}}
    }));
    let response = session.receive();
    let actions = response["result"].as_array().expect("code actions");
    assert_eq!(actions.len(), 2);
    let safe = actions
        .iter()
        .find(|action| action["title"] == "Apply fix for ACME_SAFE")
        .unwrap();
    assert_eq!(safe["isPreferred"], true);
    let unsafe_action = actions
        .iter()
        .find(|action| action["title"] == "Apply fix for ACME_UNSAFE")
        .unwrap();
    assert!(unsafe_action.get("isPreferred").is_none());
    session.finish();
}
