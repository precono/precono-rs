//! Schema migration: rewrite 0.1/0.2 documents to schema 0.3.0.

use serde_json::{Map, Value};

const LEGACY_LOCATION_KEYS: [&str; 5] = ["document", "element_id", "line", "column", "span"];
const ROOT_LOCATION_KEYS: [&str; 15] = [
    "document",
    "element_id",
    "line",
    "column",
    "span",
    "artifact",
    "range",
    "pointer",
    "pointer_scheme",
    "symbol",
    "context",
    "@context",
    "@type",
    "@id",
    "unmapped",
];

fn is_legacy_schema_version(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    if parts.len() != 3 || parts[0] != "0" || !(parts[1] == "1" || parts[1] == "2") {
        return false;
    }
    !parts[2].is_empty() && parts[2].chars().all(|c| c.is_ascii_digit())
}

fn looks_like_location(value: &Value) -> bool {
    value.as_object().is_some_and(|object| {
        LEGACY_LOCATION_KEYS
            .iter()
            .any(|key| object.contains_key(*key))
    })
}

fn is_root_location(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    if !looks_like_location(value) {
        return false;
    }
    object
        .keys()
        .all(|key| ROOT_LOCATION_KEYS.contains(&key.as_str()) || key.contains('.'))
}

fn migrate_location(location: &Map<String, Value>) -> Value {
    let mut out = location.clone();
    let document = out.remove("document");
    let element_id = out.remove("element_id");
    let line = out.remove("line");
    let column = out.remove("column");
    let span = out.remove("span");

    if !out.contains_key("artifact") {
        if let Some(Value::String(document)) = document {
            out.insert("artifact".to_string(), Value::String(document));
        }
    }
    if !out.contains_key("pointer") {
        if let Some(Value::String(element_id)) = element_id {
            out.insert("pointer".to_string(), Value::String(element_id));
            out.entry("pointer_scheme".to_string())
                .or_insert_with(|| Value::String("element-id".to_string()));
        }
    }
    if !out.contains_key("range") {
        let span_range = span.as_ref().and_then(|span| {
            let span = span.as_object()?;
            let start = span.get("start").and_then(Value::as_i64)?;
            let end = span.get("end").and_then(Value::as_i64)?;
            Some(serde_json::json!({
                "start": {"offset": start},
                "end": {"offset": end}
            }))
        });
        if let Some(range) = span_range {
            out.insert("range".to_string(), range);
        } else if line.as_ref().and_then(Value::as_i64).is_some()
            || column.as_ref().and_then(Value::as_i64).is_some()
        {
            let mut position = Map::new();
            if let Some(line) = line.and_then(|value| value.as_i64()) {
                position.insert("line".to_string(), Value::from(line));
            }
            if let Some(column) = column.and_then(|value| value.as_i64()) {
                position.insert("column".to_string(), Value::from(column));
            }
            let point = Value::Object(position);
            out.insert(
                "range".to_string(),
                serde_json::json!({"start": point, "end": point}),
            );
        }
    }
    Value::Object(out)
}

fn migrate_value(value: &Value, is_root: bool) -> Value {
    match value {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| migrate_value(item, false))
                .collect(),
        ),
        Value::Object(object) => {
            if is_root && is_root_location(value) {
                return migrate_location(object);
            }
            let mut out = Map::new();
            for (key, item) in object {
                let migrated = if key == "location" && looks_like_location(item) {
                    migrate_location(item.as_object().expect("location object"))
                } else {
                    migrate_value(item, false)
                };
                out.insert(key.clone(), migrated);
            }
            if let Some(Value::String(version)) = out.get("schema_version") {
                if is_legacy_schema_version(version) {
                    out.insert(
                        "schema_version".to_string(),
                        Value::String(crate::SCHEMA_VERSION.to_string()),
                    );
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Migrate a schema 0.1/0.2 document to schema 0.3.0 without mutating the
/// input.
pub fn migrate(document: &Value) -> Value {
    migrate_value(document, true)
}
