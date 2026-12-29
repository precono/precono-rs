//! A declared logging/telemetry channel.

use crate::classification::Classification;
use crate::error::{parse_json, ValidationError, ValidationErrors};
use crate::level::Level;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

const KNOWN_KEYS: [&str; 10] = [
    "schema_version",
    "name",
    "level",
    "source",
    "description",
    "classification",
    "@context",
    "@type",
    "@id",
    "unmapped",
];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Channel {
    pub schema_version: String,
    pub name: String,
    pub level: Level,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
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

impl Channel {
    pub fn from_value(value: &Value) -> Result<Self, ValidationErrors> {
        let violations = crate::validate("channel", value);
        if !violations.is_empty() {
            return Err(ValidationErrors(violations));
        }
        let object = value.as_object().expect("validated channel is an object");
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
            name: object["name"].as_str().expect("validated name").to_owned(),
            level,
            source: object["source"]
                .as_str()
                .expect("validated source")
                .to_owned(),
            description: object
                .get("description")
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
        serde_json::to_value(self).expect("precono channel serializes")
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("precono channel serializes")
    }
}

impl<'de> Deserialize<'de> for Channel {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Channel::from_value(&value).map_err(serde::de::Error::custom)
    }
}
