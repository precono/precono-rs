//! OTLP/HTTP protobuf encoding of the OTLP logs projection.
//!
//! Encodes the normative [`to_otlp`](crate::to_otlp) JSON projection as a
//! proto3 `ExportLogsServiceRequest` using hand-written wire encoding so the
//! crate stays dependency-free. The `ResourceLogs.schema_url` carries the
//! Precono schema URL (`https://precono.org/schema/0.3/`).

use crate::diagnostics::Diagnostics;
use crate::projections::to_otlp;
use serde_json::Value;

/// Schema URL recorded on exported resource logs.
pub const OTLP_SCHEMA_URL: &str = "https://precono.org/schema/0.3/";

fn varint(mut value: u64, out: &mut Vec<u8>) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

fn key(field: u32, wire: u8, out: &mut Vec<u8>) {
    varint((u64::from(field) << 3) | u64::from(wire), out);
}

fn bytes_field(field: u32, bytes: &[u8], out: &mut Vec<u8>) {
    key(field, 2, out);
    varint(bytes.len() as u64, out);
    out.extend_from_slice(bytes);
}

fn string_field(field: u32, text: &str, out: &mut Vec<u8>) {
    bytes_field(field, text.as_bytes(), out);
}

fn varint_field(field: u32, value: u64, out: &mut Vec<u8>) {
    key(field, 0, out);
    varint(value, out);
}

fn fixed64_field(field: u32, value: u64, out: &mut Vec<u8>) {
    key(field, 1, out);
    out.extend_from_slice(&value.to_le_bytes());
}

fn encode_any_value(value: &Value, out: &mut Vec<u8>) {
    if let Some(text) = value.get("stringValue").and_then(Value::as_str) {
        string_field(1, text, out);
    } else if let Some(flag) = value.get("boolValue").and_then(Value::as_bool) {
        varint_field(2, u64::from(flag), out);
    } else if let Some(number) = value
        .get("intValue")
        .and_then(Value::as_str)
        .and_then(|text| text.parse::<i64>().ok())
    {
        varint_field(3, number as u64, out);
    } else if let Some(number) = value.get("doubleValue").and_then(Value::as_f64) {
        fixed64_field(4, number.to_bits(), out);
    }
}

fn encode_attribute(attribute: &Value, out: &mut Vec<u8>) {
    let mut body = Vec::new();
    if let Some(key_text) = attribute.get("key").and_then(Value::as_str) {
        string_field(1, key_text, &mut body);
    }
    if let Some(value) = attribute.get("value") {
        let mut value_body = Vec::new();
        encode_any_value(value, &mut value_body);
        bytes_field(2, &value_body, &mut body);
    }
    out.extend_from_slice(&body);
}

fn encode_attributes(field: u32, attributes: Option<&Value>, out: &mut Vec<u8>) {
    let Some(attributes) = attributes.and_then(Value::as_array) else {
        return;
    };
    for attribute in attributes {
        let mut kv = Vec::new();
        encode_attribute(attribute, &mut kv);
        bytes_field(field, &kv, out);
    }
}

fn encode_log_record(record: &Value, out: &mut Vec<u8>) {
    if let Some(severity) = record.get("severityNumber").and_then(Value::as_i64) {
        varint_field(2, severity as u64, out);
    }
    if let Some(text) = record.get("severityText").and_then(Value::as_str) {
        string_field(3, text, out);
    }
    if let Some(body_value) = record.get("body") {
        let mut body = Vec::new();
        encode_any_value(body_value, &mut body);
        bytes_field(5, &body, out);
    }
    encode_attributes(6, record.get("attributes"), out);
}

fn encode_scope_logs(scope_logs: &Value, out: &mut Vec<u8>) {
    if let Some(scope) = scope_logs.get("scope") {
        let mut scope_body = Vec::new();
        if let Some(name) = scope.get("name").and_then(Value::as_str) {
            string_field(1, name, &mut scope_body);
        }
        bytes_field(1, &scope_body, out);
    }
    if let Some(records) = scope_logs.get("logRecords").and_then(Value::as_array) {
        for record in records {
            let mut record_body = Vec::new();
            encode_log_record(record, &mut record_body);
            bytes_field(2, &record_body, out);
        }
    }
    string_field(3, OTLP_SCHEMA_URL, out);
}

/// Encode a `Diagnostics` payload as an OTLP `ExportLogsServiceRequest` in
/// protobuf wire format.
pub fn otlp_protobuf(diagnostics: &Diagnostics) -> Vec<u8> {
    let value = to_otlp(diagnostics);
    let mut out = Vec::new();
    let Some(resource_logs) = value.get("resourceLogs").and_then(Value::as_array) else {
        return out;
    };
    for resource_logs_entry in resource_logs {
        let mut entry_body = Vec::new();
        if let Some(resource) = resource_logs_entry.get("resource") {
            let mut resource_body = Vec::new();
            encode_attributes(1, resource.get("attributes"), &mut resource_body);
            bytes_field(4, &resource_body, &mut entry_body);
        }
        if let Some(scope_logs) = resource_logs_entry
            .get("scopeLogs")
            .and_then(Value::as_array)
        {
            for scope_entry in scope_logs {
                let mut scope_body = Vec::new();
                encode_scope_logs(scope_entry, &mut scope_body);
                bytes_field(2, &scope_body, &mut entry_body);
            }
        }
        string_field(3, OTLP_SCHEMA_URL, &mut entry_body);
        bytes_field(1, &entry_body, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostic::Diagnostic;
    use serde_json::json;

    fn fields(bytes: &[u8]) -> Vec<(u32, Vec<u8>)> {
        let mut out = Vec::new();
        let mut index = 0;
        while index < bytes.len() {
            let mut shift = 0u32;
            let mut tag = 0u64;
            loop {
                let byte = bytes[index];
                index += 1;
                tag |= u64::from(byte & 0x7f) << shift;
                if byte & 0x80 == 0 {
                    break;
                }
                shift += 7;
            }
            let field = (tag >> 3) as u32;
            let wire = (tag & 7) as u8;
            assert_eq!(wire, 2, "test decoder only reads length-delimited fields");
            let mut length = 0usize;
            let mut shift = 0u32;
            loop {
                let byte = bytes[index];
                index += 1;
                length |= usize::from(byte & 0x7f) << shift;
                if byte & 0x80 == 0 {
                    break;
                }
                shift += 7;
            }
            out.push((field, bytes[index..index + length].to_vec()));
            index += length;
        }
        out
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack
            .windows(needle.len())
            .any(|window| window == needle)
    }

    #[test]
    fn encodes_export_logs_request_with_schema_url() {
        let diagnostic = Diagnostic::from_value(&json!({
            "code": "ACME_PARSE_ERROR",
            "severity": "error",
            "message": "Unexpected token",
            "source": "acme"
        }))
        .expect("diagnostic");
        let diagnostics = Diagnostics {
            schema_version: crate::SCHEMA_VERSION.to_string(),
            diagnostics: vec![diagnostic],
            provenance: None,
            jsonld_context: None,
            jsonld_type: None,
            jsonld_id: None,
            unmapped: Default::default(),
        };
        let bytes = otlp_protobuf(&diagnostics);
        let top = fields(&bytes);
        assert_eq!(top.len(), 1);
        assert_eq!(top[0].0, 1, "resource_logs");
        let resource_logs = &top[0].1;
        assert!(contains(resource_logs, OTLP_SCHEMA_URL.as_bytes()));
        assert!(contains(resource_logs, b"Unexpected token"));
        assert!(contains(resource_logs, b"precono.code"));
        assert!(contains(resource_logs, b"ACME_PARSE_ERROR"));
        assert!(contains(resource_logs, b"service.name"));
    }
}
