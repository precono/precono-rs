#![forbid(unsafe_code)]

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

fn error_diagnostic_at(message: impl Into<String>, severity: u32, range: Value) -> Value {
    json!({
        "range": range,
        "severity": severity,
        "source": "precono",
        "message": message.into()
    })
}

fn error_diagnostic(message: impl Into<String>, severity: u32) -> Value {
    error_diagnostic_at(message, severity, zero_range())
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

fn line_bounds(text: &str, target_line: usize) -> Option<(usize, usize)> {
    let mut line = 0usize;
    let mut start = 0usize;
    let mut iter = text.char_indices().peekable();
    while let Some((index, character)) = iter.next() {
        if character == '\n' || character == '\r' {
            if line == target_line {
                return Some((start, index));
            }
            if character == '\r' && matches!(iter.peek(), Some((_, '\n'))) {
                iter.next();
            }
            line += 1;
            start = iter
                .peek()
                .map(|(next_index, _)| *next_index)
                .unwrap_or(text.len());
        }
    }
    if line == target_line {
        Some((start, text.len()))
    } else {
        None
    }
}

fn position_to_offset(text: &str, line: usize, character: usize) -> Option<usize> {
    let (start, end) = line_bounds(text, line)?;
    let slice = &text[start..end];
    let mut units = 0usize;
    for (index, symbol) in slice.char_indices() {
        if units >= character {
            return Some(start + index);
        }
        let width = symbol.len_utf16();
        if units + width > character {
            return Some(start + index);
        }
        units += width;
    }
    Some(end)
}

fn offset_to_position(text: &str, offset: usize) -> Value {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let prefix = &text[..offset];
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count();
    let line_start = prefix.rfind('\n').map(|index| index + 1).unwrap_or(0);
    let character = text[line_start..offset].encode_utf16().count();
    json!({"line": line, "character": character})
}

fn escape_pointer(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

struct SpanParser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
    spans: BTreeMap<String, (usize, usize)>,
}

impl<'a> SpanParser<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            bytes: text.as_bytes(),
            pos: 0,
            spans: BTreeMap::new(),
        }
    }

    fn skip_ws(&mut self) {
        while matches!(self.bytes.get(self.pos), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.pos += 1;
        }
    }

    fn parse_string(&mut self) -> bool {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return false;
        }
        self.pos += 1;
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b'\\' => self.pos += 2,
                b'"' => {
                    self.pos += 1;
                    return true;
                }
                _ => self.pos += 1,
            }
        }
        false
    }

    fn parse_value(&mut self, pointer: &str) -> bool {
        self.skip_ws();
        let start = self.pos;
        let Some(&byte) = self.bytes.get(self.pos) else {
            return false;
        };
        match byte {
            b'{' => {
                self.pos += 1;
                self.skip_ws();
                if self.bytes.get(self.pos) == Some(&b'}') {
                    self.pos += 1;
                } else {
                    loop {
                        self.skip_ws();
                        let key_start = self.pos;
                        if !self.parse_string() {
                            return false;
                        }
                        let raw_key = &self.text[key_start..self.pos];
                        let key: String = match serde_json::from_str(raw_key) {
                            Ok(key) => key,
                            Err(_) => return false,
                        };
                        self.skip_ws();
                        if self.bytes.get(self.pos) != Some(&b':') {
                            return false;
                        }
                        self.pos += 1;
                        let child = format!("{pointer}/{}", escape_pointer(&key));
                        if !self.parse_value(&child) {
                            return false;
                        }
                        self.skip_ws();
                        match self.bytes.get(self.pos) {
                            Some(b',') => self.pos += 1,
                            Some(b'}') => {
                                self.pos += 1;
                                break;
                            }
                            _ => return false,
                        }
                    }
                }
            }
            b'[' => {
                self.pos += 1;
                self.skip_ws();
                if self.bytes.get(self.pos) == Some(&b']') {
                    self.pos += 1;
                } else {
                    let mut index = 0usize;
                    loop {
                        let child = format!("{pointer}/{index}");
                        if !self.parse_value(&child) {
                            return false;
                        }
                        index += 1;
                        self.skip_ws();
                        match self.bytes.get(self.pos) {
                            Some(b',') => self.pos += 1,
                            Some(b']') => {
                                self.pos += 1;
                                break;
                            }
                            _ => return false,
                        }
                    }
                }
            }
            b'"' => {
                if !self.parse_string() {
                    return false;
                }
            }
            _ => {
                while let Some(&next) = self.bytes.get(self.pos) {
                    if matches!(next, b' ' | b'\n' | b'\r' | b'\t' | b',' | b']' | b'}') {
                        break;
                    }
                    self.pos += 1;
                }
                if self.pos == start {
                    return false;
                }
            }
        }
        self.spans.insert(pointer.to_string(), (start, self.pos));
        true
    }
}

fn json_spans(text: &str) -> BTreeMap<String, (usize, usize)> {
    let mut parser = SpanParser::new(text);
    if parser.parse_value("") {
        parser.spans
    } else {
        BTreeMap::new()
    }
}

fn range_for_pointer(text: &str, spans: &BTreeMap<String, (usize, usize)>, pointer: &str) -> Value {
    let mut key = pointer.to_string();
    loop {
        if let Some((start, end)) = spans.get(&key) {
            return json!({
                "start": offset_to_position(text, *start),
                "end": offset_to_position(text, *end)
            });
        }
        if key.is_empty() {
            break;
        }
        match key.rfind('/') {
            Some(index) => key.truncate(index),
            None => key.clear(),
        }
    }
    zero_range()
}

fn parse_error_diagnostic(error: &serde_json::Error) -> Value {
    let line = error.line().saturating_sub(1) as u64;
    let column = error.column().saturating_sub(1) as u64;
    let range = json!({
        "start": {"line": line, "character": column},
        "end": {"line": line, "character": column}
    });
    error_diagnostic_at(format!("invalid JSON: {error}"), 1, range)
}

fn diagnostics_for_text(text: &str) -> (Vec<Value>, Option<Value>) {
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(error) => return (vec![parse_error_diagnostic(&error)], None),
    };
    let Some(target) = detect_document_target(&value) else {
        return (
            vec![error_diagnostic("unknown Precono document target", 1)],
            None,
        );
    };
    let spans = json_spans(text);
    let schema_href = format!(
        "https://www.precono.org/schema/#{}",
        target.replace('_', "-")
    );
    let violations = validate(target, &value);
    let diagnostics = violations
        .iter()
        .map(|violation| {
            let range = range_for_pointer(text, &spans, &violation.pointer);
            json!({
                "range": range,
                "severity": 1,
                "code": violation.keyword,
                "codeDescription": {"href": schema_href},
                "source": "precono",
                "message": error_text(violation),
                "data": {
                    "pointer": violation.pointer,
                    "keyword": violation.keyword
                }
            })
        })
        .collect();
    (diagnostics, Some(value))
}

fn apply_content_changes(text: &str, changes: &[Value]) -> Option<String> {
    let mut current = text.to_string();
    for change in changes {
        let object = change.as_object()?;
        let new_text = object.get("text").and_then(Value::as_str)?;
        match object.get("range") {
            None | Some(Value::Null) => current = new_text.to_string(),
            Some(range) => {
                let start = range.get("start")?;
                let end = range.get("end")?;
                let start_line = start.get("line")?.as_u64()? as usize;
                let start_character = start.get("character")?.as_u64()? as usize;
                let end_line = end.get("line")?.as_u64()? as usize;
                let end_character = end.get("character")?.as_u64()? as usize;
                let start_offset = position_to_offset(&current, start_line, start_character)?;
                let end_offset = position_to_offset(&current, end_line, end_character)?;
                if start_offset > end_offset || end_offset > current.len() {
                    return None;
                }
                current.replace_range(start_offset..end_offset, new_text);
            }
        }
    }
    Some(current)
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
    let rest = uri.strip_prefix("file://")?;
    let decoded = percent_decode(rest);
    #[cfg(windows)]
    {
        Some(decoded.trim_start_matches('/').to_string())
    }
    #[cfg(not(windows))]
    {
        Some(decoded)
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
    let safe_flags: Vec<bool> = payload
        .get("diagnostics")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|diagnostic| {
                    let fix = diagnostic.get("fix")?.as_object()?;
                    let edits = fix.get("edits")?.as_array()?;
                    let has_change = edits.iter().any(|edit| {
                        edit.pointer("/location/artifact")
                            .and_then(Value::as_str)
                            .is_some()
                            && edit.pointer("/location/range").is_some()
                    });
                    has_change
                        .then(|| fix.get("applicability").and_then(Value::as_str) == Some("safe"))
                })
                .collect()
        })
        .unwrap_or_default();
    let actions = to_lsp_code_actions(&payload, &documents);
    let Value::Array(actions) = actions else {
        return Value::Array(Vec::new());
    };
    let converted: Vec<Value> = actions
        .into_iter()
        .enumerate()
        .map(|(index, action)| {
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
            if safe_flags.get(index) == Some(&true) {
                action["isPreferred"] = Value::Bool(true);
            }
            action
        })
        .collect();
    Value::Array(converted)
}

struct Server {
    documents: BTreeMap<String, String>,
    shutdown: bool,
    pull_diagnostics: bool,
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

    fn document_text(&self, uri: &str) -> String {
        if let Some(text) = self.documents.get(uri) {
            return text.clone();
        }
        uri_to_path(uri)
            .and_then(|path| std::fs::read_to_string(path).ok())
            .unwrap_or_default()
    }

    fn handle(&mut self, out: &mut impl Write, message: &Value) -> bool {
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").cloned();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match method {
            Some("initialize") => {
                let pull = params
                    .get("capabilities")
                    .and_then(|capabilities| capabilities.get("textDocument"))
                    .and_then(|text_document| text_document.get("diagnostic"))
                    .is_some();
                self.pull_diagnostics = pull;
                let result = json!({
                    "capabilities": {
                        "positionEncoding": "utf-16",
                        "textDocumentSync": {"openClose": true, "change": 2},
                        "codeActionProvider": {"codeActionKinds": ["quickfix"]},
                        "diagnosticProvider": {
                            "interFileDependencies": false,
                            "workspaceDiagnostics": true
                        }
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
                if !self.pull_diagnostics {
                    let (diagnostics, _) = diagnostics_for_text(&text);
                    self.publish(out, &uri, diagnostics);
                }
            }
            Some("textDocument/didChange") => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let changes = params
                    .get("contentChanges")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let current = self.documents.get(&uri).cloned().unwrap_or_default();
                if let Some(updated) = apply_content_changes(&current, &changes) {
                    self.documents.insert(uri.clone(), updated.clone());
                    if !self.pull_diagnostics {
                        let (diagnostics, _) = diagnostics_for_text(&updated);
                        self.publish(out, &uri, diagnostics);
                    }
                }
            }
            Some("textDocument/didClose") => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                self.documents.remove(&uri);
                if !self.pull_diagnostics {
                    self.publish(out, &uri, Vec::new());
                }
            }
            Some("textDocument/diagnostic") => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let text = self.document_text(&uri);
                let (diagnostics, _) = diagnostics_for_text(&text);
                respond(out, id, json!({"kind": "full", "items": diagnostics}));
            }
            Some("workspace/diagnostic") => {
                let items: Vec<Value> = self
                    .documents
                    .iter()
                    .map(|(uri, text)| {
                        let (diagnostics, _) = diagnostics_for_text(text);
                        json!({"uri": uri, "kind": "full", "items": diagnostics})
                    })
                    .collect();
                respond(out, id, json!({"items": items}));
            }
            Some("textDocument/codeAction") => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let text = self.document_text(&uri);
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
        pull_diagnostics: false,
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
