//! Export projections: SARIF 2.1.0, LSP Diagnostics, LSP code actions and
//! OTLP logs built from a `Diagnostics` payload.

use crate::derived::content_key;
use crate::diagnostic::Diagnostic;
use crate::diagnostics::Diagnostics;
use crate::range::Range;
use crate::severity::Severity;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// A map of artifact URI to document text, used to convert byte/scalar
/// offsets into LSP positions.
pub type Documents = BTreeMap<String, String>;

/// A source of diagnostics for the projections: either a `Diagnostics` model
/// or a `{"diagnostics": [...]}` payload value.
pub trait DiagnosticsSource {
    fn projection_diagnostics(&self) -> Vec<Diagnostic>;
}

impl DiagnosticsSource for Diagnostics {
    fn projection_diagnostics(&self) -> Vec<Diagnostic> {
        self.diagnostics.clone()
    }
}

impl DiagnosticsSource for Value {
    fn projection_diagnostics(&self) -> Vec<Diagnostic> {
        if let Ok(parsed) = Diagnostics::from_value(self) {
            return parsed.diagnostics;
        }
        self.get("diagnostics")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| Diagnostic::from_value(item).ok())
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// Project diagnostics to SARIF 2.1.0.
pub fn to_sarif<D: DiagnosticsSource + ?Sized>(diagnostics: &D) -> Value {
    let list = diagnostics.projection_diagnostics();
    let mut rules = Vec::new();
    let mut seen = BTreeSet::new();
    for diagnostic in &list {
        if seen.insert(diagnostic.code.clone()) {
            rules.push(json!({
                "id": diagnostic.code,
                "shortDescription": {"text": diagnostic.message}
            }));
        }
    }
    let results: Vec<Value> = list.iter().map(sarif_result).collect();
    json!({
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": [{
            "tool": {
                "driver": {
                    "name": "precono",
                    "informationUri": "https://www.precono.org",
                    "rules": rules
                }
            },
            "results": results
        }]
    })
}

fn sarif_region(range: &Range) -> Option<Value> {
    let mut region = Map::new();
    if let Some(line) = range.start.line {
        region.insert("startLine".to_string(), json!(line));
    }
    if let Some(column) = range.start.column {
        region.insert("startColumn".to_string(), json!(column));
    }
    if let Some(line) = range.end.line {
        region.insert("endLine".to_string(), json!(line));
    }
    if let Some(column) = range.end.column {
        region.insert("endColumn".to_string(), json!(column));
    }
    if region.is_empty() {
        None
    } else {
        Some(Value::Object(region))
    }
}

fn sarif_level(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info | Severity::Hint => "note",
    }
}

fn sarif_result(diagnostic: &Diagnostic) -> Value {
    let mut result = Map::new();
    result.insert("ruleId".to_string(), json!(diagnostic.code));
    result.insert("level".to_string(), json!(sarif_level(diagnostic.severity)));
    result.insert("message".to_string(), json!({"text": diagnostic.message}));
    result.insert(
        "partialFingerprints".to_string(),
        json!({"precono/v1": content_key(diagnostic, None)}),
    );

    if let Some(location) = &diagnostic.location {
        let mut physical = Map::new();
        if let Some(artifact) = &location.artifact {
            physical.insert("artifactLocation".to_string(), json!({"uri": artifact}));
        }
        if let Some(range) = &location.range {
            if let Some(region) = sarif_region(range) {
                physical.insert("region".to_string(), region);
            }
        }
        result.insert(
            "locations".to_string(),
            json!([{"physicalLocation": Value::Object(physical)}]),
        );
    }

    if let Some(fix) = &diagnostic.fix {
        let diagnostic_artifact = diagnostic
            .location
            .as_ref()
            .and_then(|location| location.artifact.clone());
        let mut artifact_changes = Vec::new();
        for edit in &fix.edits {
            let artifact = edit
                .location
                .artifact
                .clone()
                .or_else(|| diagnostic_artifact.clone());
            let Some(artifact) = artifact else {
                continue;
            };
            let mut replacement = Map::new();
            if let Some(range) = &edit.location.range {
                if let Some(region) = sarif_region(range) {
                    replacement.insert("deletedRegion".to_string(), region);
                }
            }
            replacement.insert(
                "insertedContent".to_string(),
                json!({"text": edit.replacement.clone().unwrap_or_default()}),
            );
            artifact_changes.push(json!({
                "artifactLocation": {"uri": artifact},
                "replacements": [Value::Object(replacement)]
            }));
        }
        if !artifact_changes.is_empty() {
            result.insert(
                "fixes".to_string(),
                json!([{"artifactChanges": artifact_changes}]),
            );
        }
    }

    Value::Object(result)
}

fn lsp_severity(severity: Severity) -> u32 {
    match severity {
        Severity::Error => 1,
        Severity::Warning => 2,
        Severity::Info => 3,
        Severity::Hint => 4,
    }
}

fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn offset_to_lsp(text: &str, offset: u64) -> (u64, u64) {
    let mut line = 0u64;
    let mut character = 0u64;
    for (index, ch) in text.chars().enumerate() {
        if index as u64 >= offset {
            break;
        }
        if ch == '\n' {
            line += 1;
            character = 0;
        } else {
            character += ch.len_utf16() as u64;
        }
    }
    (line, character)
}

fn lsp_position(
    position: &crate::position::Position,
    artifact: Option<&str>,
    documents: &Documents,
) -> Value {
    if let (Some(artifact), Some(offset)) = (artifact, position.offset) {
        if let Some(text) = documents.get(artifact) {
            let normalized = normalize_newlines(text);
            let (line, character) = offset_to_lsp(&normalized, offset);
            return json!({"line": line, "character": character});
        }
    }
    if let Some(line) = position.line {
        let character = position
            .column
            .map(|column| column.saturating_sub(1))
            .unwrap_or(0);
        return json!({"line": line.saturating_sub(1), "character": character});
    }
    json!({"line": 0, "character": 0})
}

/// Project diagnostics with a location range to LSP 3.17 Diagnostics. The
/// optional `documents` map enables offset-to-UTF-16-position conversion.
pub fn to_lsp<D: DiagnosticsSource + ?Sized>(diagnostics: &D, documents: &Documents) -> Value {
    let items: Vec<Value> = diagnostics
        .projection_diagnostics()
        .iter()
        .filter_map(|diagnostic| {
            let location = diagnostic.location.as_ref()?;
            let range = location.range.as_ref()?;
            let artifact = location.artifact.as_deref();
            let start = lsp_position(&range.start, artifact, documents);
            let end = lsp_position(&range.end, artifact, documents);
            Some(json!({
                "range": {"start": start, "end": end},
                "severity": lsp_severity(diagnostic.severity),
                "code": diagnostic.code,
                "source": diagnostic.source,
                "message": diagnostic.message
            }))
        })
        .collect();
    Value::Array(items)
}

/// Project machine-applicable fixes to LSP quick-fix code actions.
pub fn to_lsp_code_actions<D: DiagnosticsSource + ?Sized>(
    diagnostics: &D,
    documents: &Documents,
) -> Value {
    let mut actions = Vec::new();
    for diagnostic in diagnostics.projection_diagnostics() {
        let Some(fix) = &diagnostic.fix else {
            continue;
        };
        let mut changes: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for edit in &fix.edits {
            let Some(artifact) = edit.location.artifact.clone() else {
                continue;
            };
            let Some(range) = edit.location.range.as_ref() else {
                continue;
            };
            let start = lsp_position(&range.start, Some(&artifact), documents);
            let end = lsp_position(&range.end, Some(&artifact), documents);
            let change = json!({
                "range": {"start": start, "end": end},
                "newText": edit.replacement.clone().unwrap_or_default()
            });
            changes.entry(artifact).or_default().push(change);
        }
        if changes.is_empty() {
            continue;
        }
        let changes_value: Map<String, Value> = changes
            .into_iter()
            .map(|(artifact, edits)| (artifact, Value::Array(edits)))
            .collect();
        actions.push(json!({
            "title": format!("Apply fix for {}", diagnostic.code),
            "kind": "quickfix",
            "edit": {"changes": Value::Object(changes_value)}
        }));
    }
    Value::Array(actions)
}

fn string_attr(key: &str, value: &str) -> Value {
    json!({"key": key, "value": {"stringValue": value}})
}

fn int_attr(key: &str, value: u64) -> Value {
    json!({"key": key, "value": {"intValue": value.to_string()}})
}

fn push_position_attributes(
    prefix: &str,
    position: &crate::position::Position,
    out: &mut Vec<Value>,
) {
    if let Some(offset) = position.offset {
        out.push(int_attr(&format!("{prefix}.offset"), offset));
    }
    if let Some(line) = position.line {
        out.push(int_attr(&format!("{prefix}.line"), line));
    }
    if let Some(column) = position.column {
        out.push(int_attr(&format!("{prefix}.column"), column));
    }
}

fn otlp_severity(severity: Severity) -> (u32, &'static str) {
    match severity {
        Severity::Error => (17, "ERROR"),
        Severity::Warning => (13, "WARN"),
        Severity::Info => (9, "INFO"),
        Severity::Hint => (5, "DEBUG"),
    }
}

fn otlp_record(diagnostic: &Diagnostic) -> Value {
    let mut attributes = vec![
        string_attr("precono.code", &diagnostic.code),
        string_attr("precono.severity", diagnostic.severity.as_str()),
        string_attr("precono.source", &diagnostic.source),
    ];
    if let Some(correlation_id) = &diagnostic.correlation_id {
        attributes.push(string_attr("precono.correlation_id", correlation_id));
    }
    if let Some(location) = &diagnostic.location {
        if let Some(artifact) = &location.artifact {
            attributes.push(string_attr("precono.location.artifact", artifact));
        }
        if let Some(pointer) = &location.pointer {
            attributes.push(string_attr("precono.location.pointer", pointer));
        }
        if let Some(pointer_scheme) = &location.pointer_scheme {
            attributes.push(string_attr(
                "precono.location.pointer_scheme",
                pointer_scheme,
            ));
        }
        if let Some(symbol) = &location.symbol {
            attributes.push(string_attr("precono.location.symbol", symbol));
        }
        if let Some(range) = &location.range {
            push_position_attributes(
                "precono.location.range.start",
                &range.start,
                &mut attributes,
            );
            push_position_attributes("precono.location.range.end", &range.end, &mut attributes);
        }
    }
    let (severity_number, severity_text) = otlp_severity(diagnostic.severity);
    json!({
        "severityNumber": severity_number,
        "severityText": severity_text,
        "body": {"stringValue": diagnostic.message},
        "attributes": attributes
    })
}

/// Project diagnostics to OTLP JSON logs.
pub fn to_otlp<D: DiagnosticsSource + ?Sized>(diagnostics: &D) -> Value {
    let records: Vec<Value> = diagnostics
        .projection_diagnostics()
        .iter()
        .map(otlp_record)
        .collect();
    json!({
        "resourceLogs": [{
            "resource": {
                "attributes": [
                    {"key": "service.name", "value": {"stringValue": "precono"}}
                ]
            },
            "scopeLogs": [{
                "scope": {"name": "precono"},
                "logRecords": records
            }]
        }]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn diagnostics() -> Diagnostics {
        Diagnostics::from_value(&json!({
            "schema_version": "0.3.0",
            "diagnostics": [{
                "code": "ACME_PARSE_ERROR",
                "severity": "error",
                "message": "Unexpected token",
                "source": "acme",
                "location": {
                    "artifact": "file:///work/doc.adoc",
                    "range": {"start": {"offset": 0}, "end": {"offset": 3}}
                }
            }]
        }))
        .unwrap()
    }

    #[test]
    fn lsp_converts_offsets_with_utf16_and_lf_normalisation() {
        let diagnostics = Diagnostics::from_value(&json!({
            "diagnostics": [{
                "code": "ACME_UNI",
                "severity": "warning",
                "message": "Astral column",
                "source": "acme",
                "location": {
                    "artifact": "file:///work/uni.adoc",
                    "range": {"start": {"offset": 2}, "end": {"offset": 5}}
                }
            }]
        }))
        .unwrap();
        let mut documents = Documents::new();
        documents.insert(
            "file:///work/uni.adoc".to_string(),
            "a😀b\r\ncd".to_string(),
        );
        let projected = to_lsp(&diagnostics, &documents);
        assert_eq!(
            projected,
            json!([{
                "range": {
                    "start": {"line": 0, "character": 3},
                    "end": {"line": 1, "character": 1}
                },
                "severity": 2,
                "code": "ACME_UNI",
                "source": "acme",
                "message": "Astral column"
            }])
        );
    }

    #[test]
    fn projections_accept_value_payload() {
        let payload = diagnostics().to_value();
        assert_eq!(to_sarif(&payload), to_sarif(&diagnostics()));
        assert_eq!(to_otlp(&payload), to_otlp(&diagnostics()));
        let empty = Documents::new();
        assert_eq!(to_lsp(&payload, &empty), to_lsp(&diagnostics(), &empty));
    }
}
