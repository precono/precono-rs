//! A half-open range between two positions in the artifact's text.

use crate::error::ValidationErrors;
use crate::position::Position;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

const KNOWN_KEYS: [&str; 2] = ["start", "end"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Range {
    pub start: Position,
    pub end: Position,
    #[serde(flatten)]
    pub unmapped: BTreeMap<String, Value>,
}

impl Range {
    pub fn from_value(value: &Value) -> Result<Self, ValidationErrors> {
        let probe = serde_json::json!({ "range": value });
        let violations = crate::validate("location", &probe)
            .into_iter()
            .map(|mut error| {
                if let Some(rest) = error.pointer.strip_prefix("/range") {
                    error.pointer = rest.to_string();
                }
                error
            })
            .collect::<Vec<_>>();
        if !violations.is_empty() {
            return Err(ValidationErrors(violations));
        }
        let object = value.as_object().expect("validated range is an object");
        let mut unmapped = BTreeMap::new();
        for (key, item) in object {
            if !KNOWN_KEYS.contains(&key.as_str()) {
                unmapped.insert(key.clone(), item.clone());
            }
        }
        Ok(Self {
            start: Position::from_value(&object["start"])?,
            end: Position::from_value(&object["end"])?,
            unmapped,
        })
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("precono range serializes")
    }
}

impl<'de> Deserialize<'de> for Range {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Range::from_value(&value).map_err(serde::de::Error::custom)
    }
}
