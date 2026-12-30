//! `precono-lsp` — a reference Language Server Protocol server over stdio.
//!
//! The server validates Precono JSON documents (using the canonical document
//! target detection) and publishes validation diagnostics, and offers quickfix
//! code actions derived from `Diagnostic.fix` edits.

use precono::{to_lsp_code_actions, validate, ValidationError};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};

type DocumentMap = BTreeMap<String, String>;

fn detect_document_target(document: &Value) -> Option<&'static str> {
    let object = document.as_object()?;
    let envelope_excluded = ["diagnostics", "code", "severity", "name", "level", "source"];
    if object.get("message").is_some_and(Value::is_object)
        && !envelope_excluded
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
    let policy_keys = [
        "filter",
        "routing",
        "escalations",
        "suppressions",
        "sampling",
        "budget",
    ];
    if policy_keys.iter().any(|key| object.contains_key(*key)) {
        return Some("policy");
    }
    None
}

fn zero_range() -> Value {
    json!({
        "start": {"line": 0, "character": 0},
        "end": {"line": 0, "character": 0}
    })
}

fn error_diagnostic(message: impl Into<String>, severity: u32) -> Value {
    json!({
        "range": zero_range(),
        "severity": severity,
        "source": "precono",
        "message": message.into()
    })
}

fn error_text(violation: &ValidationError) -> String {
    let pointer = if violation.pointer.is_empty() {
        "/"
    } else {
        violation.pointer.as_str()
    };
    match &violation.message {
        Some(message) => format!("{pointer} [{}] {message}", violation.keyword),
        None => format!("{pointer} [{}]", violation.keyword),
    }
}

fn diagnostics_for_text(text: &str) -> (Vec<Value>, Option<Value>) {
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(error) => {
            return (
                vec![error_diagnostic(format!("invalid JSON: {error}"), 1)],
                None,
            )
        }
    };
    let Some(target) = detect_document_target(&value) else {
        return (
            vec![error_diagnostic("unknown Precono document target", 1)],
            None,
        );
    };
    let violations = validate(target, &value);
    let diagnostics = violations
        .iter()
        .map(|violation| error_diagnostic(error_text(violation), 1))
        .collect();
    (diagnostics, Some(value))
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[index + 1..index + 3]) {
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    out.push(byte);
                    index += 3;
                    continue;
                }
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn percent_encode_path(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            ' ' => out.push_str("%20"),
            '#' => out.push_str("%23"),
            '?' => out.push_str("%3F"),
            '%' => out.push_str("%25"),
            other => out.push(other),
        }
    }
    out
}

/// Convert a `file://` URI to a filesystem path.
fn uri_to_path(uri: &str) -> Option<String> {
    if let Some(rest) = uri.strip_prefix("file://") {
        let decoded = percent_decode(rest);
        #[cfg(windows)]
        {
            let trimmed = decoded.trim_start_matches('/');
            return Some(trimmed.to_string());
        }
        #[cfg(not(windows))]
        {
            Some(decoded)
        }
    } else {
        None
    }
}

fn path_to_uri(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    if normalized.starts_with('/') {
        format!("file://{}", percent_encode_path(&normalized))
    } else {
        format!("file:///{}", percent_encode_path(&normalized))
    }
}

fn document_directory(uri: &str) -> String {
    match uri_to_path(uri) {
        Some(path) => {
            let replaced = path.replace('\\', "/");
            match replaced.rfind('/') {
                Some(index) => replaced[..index].to_string(),
                None => String::new(),
            }
        }
        None => String::new(),
    }
}

/// Resolve an artifact reference relative to the open document's directory.
fn resolve_artifact(artifact: &str, document_uri: &str) -> String {
    if artifact.contains("://") {
        return artifact.to_string();
    }
    if artifact.starts_with('/') {
        return artifact.to_string();
    }
    let directory = document_directory(document_uri);
    if directory.is_empty() {
        artifact.to_string()
    } else {
        format!("{directory}/{artifact}")
    }
}

fn artifact_to_uri(artifact: &str, document_uri: &str) -> String {
    if artifact.contains("://") {
        artifact.to_string()
    } else {
        path_to_uri(&resolve_artifact(artifact, document_uri))
    }
}

fn collect_artifact_documents(value: &Value, document_uri: &str) -> DocumentMap {
    let mut documents = DocumentMap::new();
    let items: Vec<&Value> = if let Some(items) = value.get("diagnostics").and_then(Value::as_array)
    {
        items.iter().collect()
    } else {
        vec![value]
    };
    for item in items {
        let Some(edits) = item
            .get("fix")
            .and_then(|fix| fix.get("edits"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for edit in edits {
            let Some(artifact) = edit
                .get("location")
                .and_then(|location| location.get("artifact"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            if documents.contains_key(artifact) {
                continue;
            }
            let path = resolve_artifact(artifact, document_uri);
            if let Ok(text) = std::fs::read_to_string(&path) {
                documents.insert(artifact.to_string(), text);
            }
        }
    }
    documents
}

fn diagnostics_payload(target: &str, value: &Value) -> Option<Value> {
    match target {
        "diagnostics" => Some(value.clone()),
        "diagnostic" => Some(json!({"diagnostics": [value]})),
        "stream_envelope" => value.get("message").map(|message| {
            if message.get("diagnostics").is_some() {
                message.clone()
            } else {
                json!({"diagnostics": [message]})
            }
        }),
        _ => None,
    }
}

fn code_actions(document_uri: &str, text: &str) -> Value {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return Value::Array(Vec::new());
    };
    let Some(target) = detect_document_target(&value) else {
        return Value::Array(Vec::new());
    };
    let Some(payload) = diagnostics_payload(target, &value) else {
        return Value::Array(Vec::new());
    };
    let documents = collect_artifact_documents(&payload, document_uri);
    let actions = to_lsp_code_actions(&payload, &documents);
    let Value::Array(actions) = actions else {
        return Value::Array(Vec::new());
    };
    let converted: Vec<Value> = actions
        .into_iter()
        .map(|action| {
            let mut action = action;
            if let Some(changes) = action
                .get_mut("edit")
                .and_then(|edit| edit.get_mut("changes"))
                .and_then(Value::as_object_mut)
            {
                let mut mapped = Map::new();
                for (artifact, edits) in std::mem::take(changes) {
                    mapped.insert(artifact_to_uri(&artifact, document_uri), edits);
                }
                *changes = mapped;
            }
            action
        })
        .collect();
    Value::Array(converted)
}

struct Server {
    documents: BTreeMap<String, String>,
    shutdown: bool,
}

impl Server {
    fn publish(&self, out: &mut impl Write, uri: &str, diagnostics: Vec<Value>) {
        let notification = json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {"uri": uri, "diagnostics": diagnostics}
        });
        let _ = send_message(out, &notification);
    }

    fn handle(&mut self, out: &mut impl Write, message: &Value) -> bool {
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").cloned();
        match method {
            Some("initialize") => {
                let result = json!({
                    "capabilities": {
                        "textDocumentSync": {"openClose": true, "change": 1},
                        "codeActionProvider": true
                    },
                    "serverInfo": {"name": "precono-lsp", "version": env!("CARGO_PKG_VERSION")}
                });
                respond(out, id, result);
            }
            Some("shutdown") => {
                self.shutdown = true;
                respond(out, id, Value::Null);
            }
            Some("exit") => return false,
            Some("initialized") | Some("$/cancelRequest") => {}
            Some("textDocument/didOpen") => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let text = params
                    .pointer("/textDocument/text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                self.documents.insert(uri.clone(), text.clone());
                let (diagnostics, _) = diagnostics_for_text(&text);
                self.publish(out, &uri, diagnostics);
            }
            Some("textDocument/didChange") => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let text = params
                    .pointer("/contentChanges")
                    .and_then(Value::as_array)
                    .and_then(|changes| changes.last())
                    .and_then(|change| change.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                self.documents.insert(uri.clone(), text.clone());
                let (diagnostics, _) = diagnostics_for_text(&text);
                self.publish(out, &uri, diagnostics);
            }
            Some("textDocument/didClose") => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                self.documents.remove(&uri);
                self.publish(out, &uri, Vec::new());
            }
            Some("textDocument/codeAction") => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let text = self.documents.get(&uri).cloned().unwrap_or_default();
                respond(out, id, code_actions(&uri, &text));
            }
            Some(other) => {
                if let Some(id) = id {
                    let response = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {"code": -32601, "message": format!("method not found: {other}")}
                    });
                    let _ = send_message(out, &response);
                }
            }
            None => {}
        }
        true
    }
}

fn respond(out: &mut impl Write, id: Option<Value>, result: Value) {
    let Some(id) = id else {
        return;
    };
    let response = json!({"jsonrpc": "2.0", "id": id, "result": result});
    let _ = send_message(out, &response);
}

fn send_message(out: &mut impl Write, message: &Value) -> std::io::Result<()> {
    let body = serde_json::to_string(message).expect("message serializes");
    write!(out, "Content-Length: {}\r\n\r\n{}", body.len(), body)?;
    out.flush()
}

fn read_message(reader: &mut impl BufRead) -> Option<Result<Value, String>> {
    let mut length: Option<usize> = None;
    let mut saw_header = false;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => {
                if saw_header {
                    return Some(Err("unexpected EOF in headers".to_string()));
                }
                return None;
            }
            Ok(_) => {
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if trimmed.is_empty() {
                    break;
                }
                saw_header = true;
                if let Some(rest) = trimmed.strip_prefix("Content-Length:") {
                    length = rest.trim().parse::<usize>().ok();
                }
            }
            Err(error) => return Some(Err(format!("read error: {error}"))),
        }
    }
    let Some(length) = length else {
        return Some(Err("missing Content-Length".to_string()));
    };
    let mut body = vec![0u8; length];
    if let Err(error) = reader.read_exact(&mut body) {
        return Some(Err(format!("read error: {error}")));
    }
    match serde_json::from_slice::<Value>(&body) {
        Ok(value) => Some(Ok(value)),
        Err(error) => Some(Err(format!("invalid JSON-RPC message: {error}"))),
    }
}

fn main() {
    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut server = Server {
        documents: BTreeMap::new(),
        shutdown: false,
    };
    while let Some(message) = read_message(&mut reader) {
        match message {
            Ok(message) => {
                if !server.handle(&mut out, &message) {
                    break;
                }
            }
            Err(error) => {
                eprintln!("precono-lsp: {error}");
                break;
            }
        }
    }
    std::process::exit(if server.shutdown { 0 } else { 1 });
}
