//! Stream helpers: envelope encoding/decoding and environment discovery of
//! the sink and correlation id.

use crate::error::ValidationErrors;
use crate::stream_envelope::{Message, StreamEnvelope};
use serde_json::Value;
use std::collections::BTreeMap;

/// Encode messages as LF-terminated JSONL stream envelopes with canonical
/// (RFC 8785) JSON bodies.
///
/// `seq` starts at `start_seq` and increments per message; `timestamp` is used
/// for every envelope when given (else the current UTC time);
/// `process`/`correlation_id` are included when given.
pub fn encode_stream(
    messages: &[Value],
    process: Option<&Value>,
    correlation_id: Option<&str>,
    timestamp: Option<&str>,
    start_seq: u64,
) -> Result<String, ValidationErrors> {
    let now = if timestamp.is_none() {
        Some(crate::datetime::now_utc_rfc3339())
    } else {
        None
    };
    let timestamp = timestamp.or(now.as_deref());
    let mut output = String::new();
    for (index, message_value) in messages.iter().enumerate() {
        let message = Message::from_value(message_value)?;
        let envelope = StreamEnvelope {
            schema_version: crate::SCHEMA_VERSION.to_string(),
            seq: Some(start_seq + index as u64),
            timestamp: timestamp.map(str::to_owned),
            correlation_id: correlation_id.map(str::to_owned),
            process: process.cloned(),
            message,
            jsonld_context: None,
            jsonld_type: None,
            jsonld_id: None,
            unmapped: BTreeMap::new(),
        };
        output.push_str(&crate::canonical_json(&envelope.to_value()));
        output.push('\n');
    }
    Ok(output)
}

/// Decode a JSONL stream of envelopes. Blank lines are ignored; each
/// non-blank line is validated and parsed as a [`StreamEnvelope`].
pub fn decode_stream(jsonl: &str) -> Result<Vec<StreamEnvelope>, ValidationErrors> {
    crate::jsonl::decode(jsonl, StreamEnvelope::from_json)
}

/// Discover the configured sink URI from the environment:
/// `PRECONO_ENDPOINT` if set and non-empty, else `PRECONO_SINK` if set and
/// non-empty, else `"jsonl://stdout"`.
pub fn sink_from_env(env: &BTreeMap<String, String>) -> String {
    for key in ["PRECONO_ENDPOINT", "PRECONO_SINK"] {
        if let Some(value) = env.get(key) {
            if !value.is_empty() {
                return value.clone();
            }
        }
    }
    "jsonl://stdout".to_string()
}

/// Discover the correlation id from the environment:
/// `PRECONO_CORRELATION_ID` if set and non-empty, else the trace-id of
/// `TRACEPARENT` when it has the 4-field
/// `00-<32 hex trace-id>-<16 hex span-id>-<flags>` form, else `None`.
pub fn correlation_id_from_env(env: &BTreeMap<String, String>) -> Option<String> {
    if let Some(value) = env.get("PRECONO_CORRELATION_ID") {
        if !value.is_empty() {
            return Some(value.clone());
        }
    }
    let traceparent = env.get("TRACEPARENT")?;
    let fields: Vec<&str> = traceparent.split('-').collect();
    if fields.len() != 4 {
        return None;
    }
    let is_hex = |text: &str, length: usize| {
        text.len() == length && text.chars().all(|ch| ch.is_ascii_hexdigit())
    };
    if fields[0] != "00"
        || !is_hex(fields[1], 32)
        || !is_hex(fields[2], 16)
        || !is_hex(fields[3], 2)
    {
        return None;
    }
    Some(fields[1].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn env_discovery_priority_and_fallbacks() {
        let mut env = BTreeMap::new();
        assert_eq!(sink_from_env(&env), "jsonl://stdout");
        assert_eq!(correlation_id_from_env(&env), None);

        env.insert("PRECONO_SINK".to_string(), "text://stderr".to_string());
        assert_eq!(sink_from_env(&env), "text://stderr");
        env.insert("PRECONO_ENDPOINT".to_string(), String::new());
        assert_eq!(sink_from_env(&env), "text://stderr");
        env.insert(
            "PRECONO_ENDPOINT".to_string(),
            "unix:///tmp/precono.sock".to_string(),
        );
        assert_eq!(sink_from_env(&env), "unix:///tmp/precono.sock");

        env.insert(
            "TRACEPARENT".to_string(),
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01".to_string(),
        );
        assert_eq!(
            correlation_id_from_env(&env).as_deref(),
            Some("4bf92f3577b34da6a3ce929d0e0e4736")
        );
        env.insert("PRECONO_CORRELATION_ID".to_string(), "cid-1".to_string());
        assert_eq!(correlation_id_from_env(&env).as_deref(), Some("cid-1"));
        env.remove("PRECONO_CORRELATION_ID");
        env.insert("TRACEPARENT".to_string(), "bad".to_string());
        assert_eq!(correlation_id_from_env(&env), None);
    }

    #[test]
    fn encode_and_decode_roundtrip() {
        let messages = vec![json!({
            "code": "ACME_PARSE_ERROR",
            "severity": "error",
            "message": "Unexpected token",
            "source": "acme"
        })];
        let encoded = encode_stream(
            &messages,
            None,
            Some("corr-1"),
            Some("2026-12-29T02:00:00Z"),
            0,
        )
        .unwrap();
        assert_eq!(encoded.lines().count(), 1);
        assert!(encoded.ends_with('\n'));
        let decoded = decode_stream(&format!("\n{encoded}\n")).unwrap();
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].schema_version, "0.3.0");
        assert_eq!(decoded[0].seq, Some(0));
        assert_eq!(decoded[0].correlation_id.as_deref(), Some("corr-1"));
        assert_eq!(decoded[0].message.to_value()["schema_version"], "0.3.0");
    }

    #[test]
    fn encode_without_timestamp_uses_utc_now() {
        let messages = vec![json!({
            "code": "ACME_PARSE_ERROR",
            "severity": "error",
            "message": "m",
            "source": "acme"
        })];
        let encoded = encode_stream(&messages, None, None, None, 0).unwrap();
        let envelope = StreamEnvelope::from_json(encoded.trim_end()).unwrap();
        let timestamp = envelope.timestamp.expect("timestamp present");
        assert!(crate::datetime::parse_rfc3339(&timestamp).is_some());
    }
}
