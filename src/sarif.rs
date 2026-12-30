//! SARIF 2.1.0 ingestion: convert SARIF logs into Precono Diagnostics.

use serde_json::{json, Map, Value};

fn normalize_identifier(raw: &str, lower: bool) -> String {
    let mapped: String = if lower {
        raw.to_ascii_lowercase()
    } else {
        raw.to_ascii_uppercase()
    };
    let mut out = String::with_capacity(mapped.len());
    for character in mapped.chars() {
        if character.is_ascii_alphanumeric() {
            out.push(character);
        } else if !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if lower {
        if trimmed.is_empty() {
            return "sarif".to_string();
        }
        if !trimmed.starts_with(|c: char| c.is_ascii_lowercase()) {
            return format!("sarif_{trimmed}");
        }
        trimmed.to_string()
    } else {
        if trimmed.is_empty() {
            return "SARIF_UNKNOWN".to_string();
        }
        if !trimmed.starts_with(|c: char| c.is_ascii_uppercase()) {
            return format!("SARIF_{trimmed}");
        }
        trimmed.to_string()
    }
}

fn positive_int(value: Option<&Value>) -> Option<u64> {
    match value {
        Some(Value::Number(number)) => number.as_u64().filter(|value| *value >= 1),
        _ => None,
    }
}

fn map_region(region: Option<&Value>) -> Option<Value> {
    let region = region?.as_object()?;
    let start_line = positive_int(region.get("startLine"))?;
    let start_column = positive_int(region.get("startColumn"));
    let end_line = positive_int(region.get("endLine"));
    let end_column = positive_int(region.get("endColumn"));
    let mut start = Map::new();
    start.insert("line".to_string(), json!(start_line));
    if let Some(column) = start_column {
        start.insert("column".to_string(), json!(column));
    }
    let resolved_end_line = end_line.unwrap_or(start_line);
    let mut end = Map::new();
    end.insert("line".to_string(), json!(resolved_end_line));
    if let Some(column) = end_column {
        end.insert("column".to_string(), json!(column));
    } else if (end_line.is_none() || end_line == Some(start_line)) && start_column.is_some() {
        end.insert("column".to_string(), json!(start_column));
    }
    Some(json!({
        "start": Value::Object(start),
        "end": Value::Object(end)
    }))
}

fn map_location(physical: Option<&Value>) -> Option<Value> {
    let physical = physical?.as_object()?;
    let mut location = Map::new();
    if let Some(uri) = physical
        .get("artifactLocation")
        .and_then(Value::as_object)
        .and_then(|artifact| artifact.get("uri"))
        .and_then(Value::as_str)
        .filter(|uri| !uri.is_empty())
    {
        location.insert("artifact".to_string(), Value::String(uri.to_string()));
    }
    if let Some(range) = map_region(physical.get("region")) {
        location.insert("range".to_string(), range);
    }
    if location.is_empty() {
        None
    } else {
        Some(Value::Object(location))
    }
}

fn message_text(message: Option<&Value>) -> Option<String> {
    let object = message?.as_object()?;
    for key in ["text", "markdown"] {
        if let Some(text) = object.get(key).and_then(Value::as_str) {
            if !text.is_empty() {
                return Some(text.to_string());
            }
        }
    }
    None
}

fn level_to_severity(level: &str) -> &'static str {
    match level {
        "error" => "error",
        "warning" => "warning",
        "note" => "info",
        "none" => "hint",
        _ => "warning",
    }
}

fn map_fix(result: &Value) -> Option<Value> {
    let fixes = result.get("fixes")?.as_array()?;
    let fix = fixes.first()?.as_object()?;
    let mut edits = Vec::new();
    if let Some(changes) = fix.get("artifactChanges").and_then(Value::as_array) {
        for change in changes {
            let Some(change) = change.as_object() else {
                continue;
            };
            let Some(uri) = change
                .get("artifactLocation")
                .and_then(Value::as_object)
                .and_then(|artifact| artifact.get("uri"))
                .and_then(Value::as_str)
                .filter(|uri| !uri.is_empty())
            else {
                continue;
            };
            let Some(replacements) = change.get("replacements").and_then(Value::as_array) else {
                continue;
            };
            for replacement in replacements {
                let Some(replacement) = replacement.as_object() else {
                    continue;
                };
                let Some(range) = map_region(replacement.get("deletedRegion")) else {
                    continue;
                };
                let mut edit = Map::new();
                edit.insert(
                    "location".to_string(),
                    json!({"artifact": uri, "range": range}),
                );
                if let Some(text) = replacement
                    .get("insertedContent")
                    .and_then(Value::as_object)
                    .and_then(|inserted| inserted.get("text"))
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                {
                    edit.insert("replacement".to_string(), Value::String(text.to_string()));
                }
                edits.push(Value::Object(edit));
            }
        }
    }
    if edits.is_empty() {
        return None;
    }
    let mut mapped = Map::new();
    mapped.insert(
        "applicability".to_string(),
        Value::String("unsafe".to_string()),
    );
    if let Some(rationale) = message_text(fix.get("description")) {
        mapped.insert("rationale".to_string(), Value::String(rationale));
    }
    mapped.insert("edits".to_string(), Value::Array(edits));
    Some(Value::Object(mapped))
}

fn map_related(result: &Value, code: &str) -> Vec<Value> {
    let mut mapped = Vec::new();
    let Some(related) = result.get("relatedLocations").and_then(Value::as_array) else {
        return mapped;
    };
    for item in related {
        let Some(item) = item.as_object() else {
            continue;
        };
        let message = message_text(item.get("message"));
        let location = map_location(item.get("physicalLocation"));
        if message.is_none() && location.is_none() {
            continue;
        }
        let mut entry = Map::new();
        entry.insert("code".to_string(), Value::String(code.to_string()));
        if let Some(message) = message {
            entry.insert("message".to_string(), Value::String(message));
        }
        if let Some(location) = location {
            entry.insert("location".to_string(), location);
        }
        mapped.push(Value::Object(entry));
    }
    mapped
}

fn map_run(run: &Value) -> Vec<Value> {
    let mut diagnostics = Vec::new();
    let Some(run) = run.as_object() else {
        return diagnostics;
    };
    let driver = run
        .get("tool")
        .and_then(Value::as_object)
        .and_then(|tool| tool.get("driver"))
        .and_then(Value::as_object);
    let name = driver
        .and_then(|driver| driver.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let source = normalize_identifier(if name.is_empty() { "sarif" } else { name }, true);
    let rules: &[Value] = driver
        .and_then(|driver| driver.get("rules"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let Some(results) = run.get("results").and_then(Value::as_array) else {
        return diagnostics;
    };
    for result in results {
        let Some(result) = result.as_object() else {
            continue;
        };
        let kind = result.get("kind").and_then(Value::as_str).unwrap_or("fail");
        if kind == "pass" || kind == "notApplicable" {
            continue;
        }
        let mut raw: Option<String> = None;
        let mut rule: Option<&Value> = None;
        if let Some(rule_id) = result
            .get("ruleId")
            .and_then(Value::as_str)
            .filter(|rule_id| !rule_id.is_empty())
        {
            raw = Some(rule_id.to_string());
            rule = rules.iter().find(|rule| {
                rule.as_object()
                    .and_then(|rule| rule.get("id"))
                    .and_then(Value::as_str)
                    == Some(rule_id)
            });
        }
        if rule.is_none() {
            if let Some(index) = result
                .get("ruleIndex")
                .and_then(Value::as_u64)
                .map(|index| index as usize)
                .filter(|index| *index < rules.len())
            {
                rule = rules.get(index);
                if raw.is_none() {
                    if let Some(rule_id) = rule
                        .and_then(|rule| rule.get("id"))
                        .and_then(Value::as_str)
                        .filter(|rule_id| !rule_id.is_empty())
                    {
                        raw = Some(rule_id.to_string());
                    }
                }
            }
        }
        let raw = raw.unwrap_or_else(|| "SARIF_UNKNOWN".to_string());
        let code = normalize_identifier(&raw, false);
        let level = result
            .get("level")
            .and_then(Value::as_str)
            .or_else(|| {
                rule.and_then(|rule| rule.get("defaultConfiguration"))
                    .and_then(Value::as_object)
                    .and_then(|configuration| configuration.get("level"))
                    .and_then(Value::as_str)
            })
            .unwrap_or("warning");
        let severity = level_to_severity(level);
        let message = message_text(result.get("message"))
            .or_else(|| rule.and_then(|rule| message_text(rule.get("shortDescription"))))
            .unwrap_or_else(|| code.clone());
        let mut diagnostic = Map::new();
        diagnostic.insert("code".to_string(), Value::String(code.clone()));
        diagnostic.insert("severity".to_string(), Value::String(severity.to_string()));
        diagnostic.insert("message".to_string(), Value::String(message));
        diagnostic.insert("source".to_string(), Value::String(source.clone()));
        if result
            .get("suppressions")
            .and_then(Value::as_array)
            .is_some_and(|suppressions| !suppressions.is_empty())
        {
            diagnostic.insert(
                "status".to_string(),
                Value::String("suppressed".to_string()),
            );
        }
        if let Some(location) = result
            .get("locations")
            .and_then(Value::as_array)
            .and_then(|locations| locations.first())
            .and_then(|first| first.get("physicalLocation"))
            .and_then(|physical| map_location(Some(physical)))
        {
            diagnostic.insert("location".to_string(), location);
        }
        let related = map_related(&Value::Object(result.clone()), &code);
        if !related.is_empty() {
            diagnostic.insert("related".to_string(), Value::Array(related));
        }
        if let Some(fix) = map_fix(&Value::Object(result.clone())) {
            diagnostic.insert("fix".to_string(), fix);
        }
        if raw != code {
            diagnostic.insert("metadata".to_string(), json!({"sarif_rule_id": raw}));
        }
        diagnostics.push(Value::Object(diagnostic));
    }
    diagnostics
}

/// Ingest SARIF 2.1.0 logs into a Precono `Diagnostics` payload.
///
/// Accepts a single SARIF log object or an array of log objects. Logs without
/// a `runs` array contribute no diagnostics. Results with `kind` `pass` or
/// `notApplicable` are skipped.
pub fn from_sarif(sarif: &Value) -> Value {
    let logs: Vec<&Value> = match sarif {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    let mut diagnostics = Vec::new();
    for log in logs {
        let Some(log) = log.as_object() else {
            continue;
        };
        let Some(runs) = log.get("runs").and_then(Value::as_array) else {
            continue;
        };
        for run in runs {
            diagnostics.extend(map_run(run));
        }
    }
    json!({
        "schema_version": "0.3.0",
        "diagnostics": diagnostics
    })
}
