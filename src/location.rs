//! An abstract, platform-neutral locator for a diagnostic or event.

use crate::error::{parse_json, ValidationErrors};
use crate::range::Range;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

const KNOWN_KEYS: [&str; 10] = [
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

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Location {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<Range>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pointer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pointer_scheme: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(rename = "@context", skip_serializing_if = "Option::is_none")]
    pub jsonld_context: Option<Value>,
    #[serde(rename = "@type", skip_serializing_if = "Option::is_none")]
    pub jsonld_type: Option<Value>,
    #[serde(rename = "@id", skip_serializing_if = "Option::is_none")]
    pub jsonld_id: Option<String>,
    #[serde(flatten)]
    pub unmapped: BTreeMap<String, Value>,
}

impl Location {
    pub fn from_value(value: &Value) -> Result<Self, ValidationErrors> {
        let violations = crate::validate("location", value);
        if !violations.is_empty() {
            return Err(ValidationErrors(violations));
        }
        let object = value.as_object().expect("validated location is an object");
        let range = object.get("range").map(Range::from_value).transpose()?;
        let mut unmapped = BTreeMap::new();
        for (key, item) in object {
            if !KNOWN_KEYS.contains(&key.as_str()) {
                unmapped.insert(key.clone(), item.clone());
            }
        }
        Ok(Self {
            artifact: object
                .get("artifact")
                .and_then(Value::as_str)
                .map(str::to_owned),
            range,
            pointer: object
                .get("pointer")
                .and_then(Value::as_str)
                .map(str::to_owned),
            pointer_scheme: object
                .get("pointer_scheme")
                .and_then(Value::as_str)
                .map(str::to_owned),
            symbol: object
                .get("symbol")
                .and_then(Value::as_str)
                .map(str::to_owned),
            context: object
                .get("context")
                .and_then(Value::as_str)
                .map(str::to_owned),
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
        serde_json::to_value(self).expect("precono location serializes")
    }
}

impl<'de> Deserialize<'de> for Location {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Location::from_value(&value).map_err(serde::de::Error::custom)
    }
}
