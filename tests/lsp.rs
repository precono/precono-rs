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
        1
    );
    assert_eq!(
        response["result"]["capabilities"]["codeActionProvider"],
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
