//! A record of a Precono JSONL stream: stream position, process and
//! correlation metadata around a wrapped message.

use crate::channel::Channel;
use crate::diagnostic::Diagnostic;
use crate::diagnostics::Diagnostics;
use crate::error::{parse_json, ValidationError, ValidationErrors};
use crate::log_event::LogEvent;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::BTreeMap;

const KNOWN_KEYS: [&str; 10] = [
    "schema_version",
    "seq",
    "timestamp",
    "correlation_id",
    "process",
    "message",
    "@context",
    "@type",
    "@id",
    "unmapped",
];

/// The message wrapped by a stream envelope: a `Diagnostic`, `Channel`,
/// `LogEvent` or `Diagnostics` payload.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum Message {
    Diagnostic(Diagnostic),
    Channel(Channel),
    LogEvent(LogEvent),
    Diagnostics(Diagnostics),
}

/// Detect the Precono message target of an object by the fields it carries.
///
/// Dispatch order: `diagnostics` (`diagnostics`), `diagnostic` (`severity` or
/// `code`), `log_event` (`channel` or `timestamp`), `channel` (`name` or
/// `level` + `source`). Returns `None` when the value matches no target.
pub fn detect_message_target(value: &Value) -> Option<&'static str> {
    let object = value.as_object()?;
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
    None
}

impl Message {
    /// Parse a message value into its model type by dispatch.
    pub fn from_value(value: &Value) -> Result<Self, ValidationErrors> {
        match detect_message_target(value) {
            Some("diagnostic") => Diagnostic::from_value(value).map(Message::Diagnostic),
            Some("log_event") => LogEvent::from_value(value).map(Message::LogEvent),
            Some("channel") => Channel::from_value(value).map(Message::Channel),
            Some("diagnostics") => Diagnostics::from_value(value).map(Message::Diagnostics),
            _ => Err(ValidationErrors(vec![ValidationError::new("", "type")])),
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            Message::Diagnostic(diagnostic) => diagnostic.to_value(),
            Message::Channel(channel) => channel.to_value(),
            Message::LogEvent(event) => event.to_value(),
            Message::Diagnostics(diagnostics) => diagnostics.to_value(),
        }
    }
}

impl Serialize for Message {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Message::Diagnostic(diagnostic) => diagnostic.serialize(serializer),
            Message::Channel(channel) => channel.serialize(serializer),
            Message::LogEvent(event) => event.serialize(serializer),
            Message::Diagnostics(diagnostics) => diagnostics.serialize(serializer),
        }
    }
}

/// One record of a Precono JSONL stream.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StreamEnvelope {
    pub schema_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process: Option<Value>,
    pub message: Message,
    #[serde(rename = "@context", skip_serializing_if = "Option::is_none")]
    pub jsonld_context: Option<Value>,
    #[serde(rename = "@type", skip_serializing_if = "Option::is_none")]
    pub jsonld_type: Option<Value>,
    #[serde(rename = "@id", skip_serializing_if = "Option::is_none")]
    pub jsonld_id: Option<String>,
    #[serde(flatten)]
    pub unmapped: BTreeMap<String, Value>,
}

impl StreamEnvelope {
    pub fn from_value(value: &Value) -> Result<Self, ValidationErrors> {
        let violations = crate::validate("stream_envelope", value);
        if !violations.is_empty() {
            return Err(ValidationErrors(violations));
        }
        let object = value
            .as_object()
            .expect("validated stream envelope is an object");
        let message = Message::from_value(&object["message"])?;

        let mut unmapped = BTreeMap::new();
        for (key, item) in object {
            if !KNOWN_KEYS.contains(&key.as_str()) {
                unmapped.insert(key.clone(), item.clone());
            }
        }
        if let Some(Value::Object(explicit)) = object.get("unmapped") {
            for (key, item) in explicit {
                if !KNOWN_KEYS.contains(&key.as_str()) {
                    unmapped.insert(key.clone(), item.clone());
                }
            }
        }

        Ok(Self {
            schema_version: object
                .get("schema_version")
                .and_then(Value::as_str)
                .unwrap_or(crate::SCHEMA_VERSION)
                .to_owned(),
            seq: object.get("seq").and_then(Value::as_u64),
            timestamp: object
                .get("timestamp")
                .and_then(Value::as_str)
                .map(str::to_owned),
            correlation_id: object
                .get("correlation_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            process: object.get("process").cloned(),
            message,
            jsonld_context: object.get("@context").cloned(),
            jsonld_type: object.get("@type").cloned(),
            jsonld_id: object.get("@id").and_then(Value::as_str).map(str::to_owned),
            unmapped,
        })
    }

    pub fn from_json(json: &str) -> Result<Self, ValidationErrors> {
        let value = parse_json(json)?;
        Self::from_value(&value)
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("precono stream envelope serializes")
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("precono stream envelope serializes")
    }
}

impl<'de> Deserialize<'de> for StreamEnvelope {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        StreamEnvelope::from_value(&value).map_err(serde::de::Error::custom)
    }
}
