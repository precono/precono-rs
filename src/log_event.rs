//! A telemetry event emitted on a Precono channel.

use crate::classification::Classification;
use crate::error::{parse_json, ValidationError, ValidationErrors};
use crate::level::Level;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

const KNOWN_KEYS: [&str; 12] = [
    "schema_version",
    "timestamp",
    "channel",
    "level",
    "message",
    "attributes",
    "correlation_id",
    "classification",
    "@context",
    "@type",
    "@id",
    "unmapped",
];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LogEvent {
    pub schema_version: String,
    pub timestamp: String,
    pub channel: String,
    pub level: Level,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attributes: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub classification: Option<Classification>,
    #[serde(rename = "@context", skip_serializing_if = "Option::is_none")]
    pub jsonld_context: Option<Value>,
    #[serde(rename = "@type", skip_serializing_if = "Option::is_none")]
    pub jsonld_type: Option<Value>,
    #[serde(rename = "@id", skip_serializing_if = "Option::is_none")]
    pub jsonld_id: Option<String>,
    #[serde(flatten)]
    pub unmapped: BTreeMap<String, Value>,
}

impl LogEvent {
    pub fn from_value(value: &Value) -> Result<Self, ValidationErrors> {
        let violations = crate::validate("log_event", value);
        if !violations.is_empty() {
            return Err(ValidationErrors(violations));
        }
        let object = value.as_object().expect("validated log event is an object");
        let level = object["level"]
            .as_str()
            .expect("validated level")
            .parse::<Level>()
            .map_err(|message| {
                ValidationErrors(vec![
                    ValidationError::new("/level", "enum").with_message(message)
                ])
            })?;
        let classification = object
            .get("classification")
            .and_then(Value::as_str)
            .map(|raw| {
                raw.parse::<Classification>().map_err(|message| {
                    ValidationErrors(vec![
                        ValidationError::new("/classification", "enum").with_message(message)
                    ])
                })
            })
            .transpose()?;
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
            timestamp: object["timestamp"]
                .as_str()
                .expect("validated timestamp")
                .to_owned(),
            channel: object["channel"]
                .as_str()
                .expect("validated channel")
                .to_owned(),
            level,
            message: object
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_owned),
            attributes: object.get("attributes").and_then(Value::as_object).cloned(),
            correlation_id: object
                .get("correlation_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            classification,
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
        serde_json::to_value(self).expect("precono log event serializes")
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("precono log event serializes")
    }

    /// Serialize log events as a newline-delimited JSON stream: one canonical
    /// (RFC 8785) JSON event per line, each line terminated by LF.
    ///
    /// Accepts a slice or iterator of `LogEvent`, a single event (`[&event]`
    /// or `std::iter::once(&event)`), or JSON objects.
    pub fn to_jsonl<I, T>(events: I) -> String
    where
        I: IntoIterator<Item = T>,
        T: Serialize,
    {
        crate::jsonl::encode(events)
    }

    /// Parse a newline-delimited JSON stream of log events. Blank lines are
    /// ignored; each line is parsed with [`LogEvent::from_json`] semantics
    /// (`schema_version` default, unknown fields captured in `unmapped`).
    pub fn from_jsonl(stream: &str) -> Result<Vec<LogEvent>, ValidationErrors> {
        crate::jsonl::decode(stream, LogEvent::from_json)
    }
}

impl<'de> Deserialize<'de> for LogEvent {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        LogEvent::from_value(&value).map_err(serde::de::Error::custom)
    }
}
