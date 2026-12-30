//! Deterministic token-budgeted agent context projection.

use serde_json::{Map, Value};

fn sanitize_message(text: &str) -> String {
    text.chars()
        .map(|character| match character {
            '\r' | '\n' => ' ',
            other => other,
        })
        .collect()
}

fn start_position(location: &Map<String, Value>) -> Option<&Map<String, Value>> {
    location
        .get("range")
        .and_then(Value::as_object)
        .and_then(|range| range.get("start"))
        .and_then(Value::as_object)
}

fn position_suffix(location: &Map<String, Value>) -> String {
    let Some(start) = start_position(location) else {
        return String::new();
    };
    if let Some(line) = start.get("line").and_then(Value::as_i64) {
        return match start.get("column").and_then(Value::as_i64) {
            Some(column) => format!(":{line}:{column}"),
            None => format!(":{line}"),
        };
    }
    match start.get("offset").and_then(Value::as_i64) {
        Some(offset) => format!("+{offset}"),
        None => String::new(),
    }
}

fn render_block(diagnostic: &Value) -> String {
    let severity = diagnostic
        .get("severity")
        .and_then(Value::as_str)
        .unwrap_or("");
    let code = diagnostic.get("code").and_then(Value::as_str).unwrap_or("");
    let message = diagnostic
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut block = format!("- [{severity}] {code}: {}\n", sanitize_message(message));

    if let Some(location) = diagnostic.get("location").and_then(Value::as_object) {
        if !location.is_empty() {
            let artifact = location
                .get("artifact")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .unwrap_or("<unknown>");
            block.push_str(&format!("  at {artifact}{}\n", position_suffix(location)));
        }
    }

    if let Some(fix) = diagnostic.get("fix").and_then(Value::as_object) {
        if let Some(applicability) = fix.get("applicability").and_then(Value::as_str) {
            let rationale = fix
                .get("rationale")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty());
            match rationale {
                Some(rationale) => {
                    block.push_str(&format!("  fix({applicability}): {rationale}\n"))
                }
                None => block.push_str(&format!("  fix({applicability})\n")),
            }
        }
    }
    block
}

fn render(diagnostics: &[Value], shown: usize) -> String {
    let mut text = format!("precono diagnostics: {shown} of {}\n", diagnostics.len());
    for diagnostic in &diagnostics[..shown] {
        text.push_str(&render_block(diagnostic));
    }
    text
}

fn tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

/// Render diagnostics as deterministic agent context, optionally bounded by a
/// token budget (`ceil(Unicode scalar length / 4)` per rendered block).
pub fn to_agent_context(diagnostics: &[Value], budget: Option<u64>) -> String {
    let Some(budget) = budget else {
        return render(diagnostics, diagnostics.len());
    };
    let budget = usize::try_from(budget).unwrap_or(usize::MAX);
    let mut best = 0usize;
    for shown in 0..=diagnostics.len() {
        if tokens(&render(diagnostics, shown)) <= budget {
            best = shown;
        }
    }
    render(diagnostics, best)
}
