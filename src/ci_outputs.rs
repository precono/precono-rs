//! CI-native projections: GitHub Actions annotations, JUnit XML, Checkstyle
//! XML and Code Climate JSON.

use crate::canonical::canonical_json;
use crate::derived::content_key;
use crate::diagnostic::Diagnostic;
use serde_json::{Map, Value};

fn start_position(diagnostic: &Value) -> Option<&Map<String, Value>> {
    diagnostic
        .get("location")
        .and_then(Value::as_object)
        .and_then(|location| location.get("range"))
        .and_then(Value::as_object)
        .and_then(|range| range.get("start"))
        .and_then(Value::as_object)
}

fn location_artifact(diagnostic: &Value) -> Option<&str> {
    diagnostic
        .get("location")
        .and_then(Value::as_object)
        .and_then(|location| location.get("artifact"))
        .and_then(Value::as_str)
}

fn int_field(object: &Map<String, Value>, key: &str) -> Option<i64> {
    object.get(key).and_then(Value::as_i64)
}

fn gh_property_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '%' => out.push_str("%25"),
            '\r' => out.push_str("%0D"),
            '\n' => out.push_str("%0A"),
            ':' => out.push_str("%3A"),
            ',' => out.push_str("%2C"),
            other => out.push(other),
        }
    }
    out
}

fn gh_message_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '%' => out.push_str("%25"),
            '\r' => out.push_str("%0D"),
            '\n' => out.push_str("%0A"),
            other => out.push(other),
        }
    }
    out
}

fn text_field<'a>(diagnostic: &'a Value, key: &str) -> &'a str {
    diagnostic.get(key).and_then(Value::as_str).unwrap_or("")
}

/// GitHub Actions workflow-command annotations, one line per diagnostic.
pub fn to_github_annotations(diagnostics: &[Value]) -> String {
    let mut out = String::new();
    for diagnostic in diagnostics {
        let severity = text_field(diagnostic, "severity");
        let command = match severity {
            "error" => "error",
            "warning" => "warning",
            _ => "notice",
        };
        let mut props: Vec<String> = Vec::new();
        if let Some(artifact) = location_artifact(diagnostic) {
            props.push(format!("file={}", gh_property_escape(artifact)));
        }
        if let Some(start) = start_position(diagnostic) {
            if let Some(line) = int_field(start, "line") {
                props.push(format!("line={line}"));
            }
            if let Some(column) = int_field(start, "column") {
                props.push(format!("col={column}"));
            }
        }
        props.push(format!(
            "title={}",
            gh_property_escape(text_field(diagnostic, "code"))
        ));
        out.push_str(&format!(
            "::{command} {}::{}\n",
            props.join(","),
            gh_message_escape(text_field(diagnostic, "message"))
        ));
    }
    out
}

fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

fn location_text(diagnostic: &Value) -> String {
    let Some(artifact) = location_artifact(diagnostic) else {
        return String::new();
    };
    let mut text = artifact.to_string();
    if let Some(start) = start_position(diagnostic) {
        if let Some(line) = int_field(start, "line") {
            text.push_str(&format!(":{line}"));
            if let Some(column) = int_field(start, "column") {
                text.push_str(&format!(":{column}"));
            }
        }
    }
    text
}

/// JUnit XML: one test case per diagnostic; errors are failures, others are
/// skipped.
pub fn to_junit(diagnostics: &[Value]) -> String {
    let total = diagnostics.len();
    let failures = diagnostics
        .iter()
        .filter(|diagnostic| text_field(diagnostic, "severity") == "error")
        .count();
    let skipped = total - failures;
    let mut out = format!(
        "<testsuite name=\"precono\" tests=\"{total}\" failures=\"{failures}\" skipped=\"{skipped}\">\n"
    );
    for diagnostic in diagnostics {
        let classname = location_artifact(diagnostic)
            .filter(|value| !value.is_empty())
            .unwrap_or("precono");
        let severity = text_field(diagnostic, "severity");
        let message = text_field(diagnostic, "message");
        out.push_str(&format!(
            "  <testcase classname=\"{}\" name=\"{}\">\n",
            xml_escape(classname),
            xml_escape(text_field(diagnostic, "code"))
        ));
        if severity == "error" {
            out.push_str(&format!(
                "    <failure message=\"{}\" type=\"{}\">{}</failure>\n",
                xml_escape(message),
                xml_escape(severity),
                xml_escape(&location_text(diagnostic))
            ));
        } else {
            out.push_str(&format!(
                "    <skipped message=\"{}\"/>\n",
                xml_escape(message)
            ));
        }
        out.push_str("  </testcase>\n");
    }
    out.push_str("</testsuite>\n");
    out
}

/// Checkstyle XML with one `<file>` element per diagnostic.
pub fn to_checkstyle(diagnostics: &[Value]) -> String {
    let mut out =
        String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<checkstyle version=\"4.3\">\n");
    for diagnostic in diagnostics {
        let artifact = location_artifact(diagnostic).unwrap_or("");
        out.push_str(&format!("  <file name=\"{}\">\n", xml_escape(artifact)));
        let mut attributes: Vec<String> = Vec::new();
        if let Some(start) = start_position(diagnostic) {
            if let Some(line) = int_field(start, "line") {
                attributes.push(format!("line=\"{line}\""));
            }
            if let Some(column) = int_field(start, "column") {
                attributes.push(format!("column=\"{column}\""));
            }
        }
        attributes.push(format!(
            "severity=\"{}\"",
            xml_escape(text_field(diagnostic, "severity"))
        ));
        attributes.push(format!(
            "message=\"{}\"",
            xml_escape(text_field(diagnostic, "message"))
        ));
        attributes.push(format!(
            "source=\"precono.{}\"",
            xml_escape(text_field(diagnostic, "code"))
        ));
        out.push_str(&format!("    <error {} />\n", attributes.join(" ")));
        out.push_str("  </file>\n");
    }
    out.push_str("</checkstyle>\n");
    out
}

fn diagnostic_fingerprint(diagnostic: &Value) -> String {
    Diagnostic::from_value(diagnostic)
        .map(|model| content_key(&model, None))
        .unwrap_or_default()
}

/// Code Climate JSON issues as canonical JSON plus a trailing newline.
pub fn to_codeclimate(diagnostics: &[Value]) -> String {
    let issues: Vec<Value> = diagnostics
        .iter()
        .map(|diagnostic| {
            let severity = text_field(diagnostic, "severity");
            let category = if severity == "error" { "Bug" } else { "Style" };
            let cc_severity = match severity {
                "error" => "major",
                "warning" => "minor",
                _ => "info",
            };
            let line = start_position(diagnostic)
                .and_then(|start| int_field(start, "line"))
                .unwrap_or(1);
            let artifact = location_artifact(diagnostic).unwrap_or("");
            serde_json::json!({
                "type": "issue",
                "check_name": text_field(diagnostic, "code"),
                "description": text_field(diagnostic, "message"),
                "categories": [category],
                "severity": cc_severity,
                "location": {
                    "path": artifact,
                    "lines": {"begin": line, "end": line}
                },
                "fingerprint": diagnostic_fingerprint(diagnostic)
            })
        })
        .collect();
    let mut text = canonical_json(&Value::Array(issues));
    text.push('\n');
    text
}
