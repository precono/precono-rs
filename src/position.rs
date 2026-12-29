//! A point in the artifact's text: offset, line, or column.

use crate::error::ValidationErrors;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

const KNOWN_KEYS: [&str; 3] = ["offset", "line", "column"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Position {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<u64>,
    #[serde(flatten)]
    pub unmapped: BTreeMap<String, Value>,
}

impl Position {
    pub fn from_value(value: &Value) -> Result<Self, ValidationErrors> {
        let probe = serde_json::json!({ "range": { "start": value, "end": { "offset": 0 } } });
        let violations = crate::validate("location", &probe)
            .into_iter()
            .map(|mut error| {
                if let Some(rest) = error.pointer.strip_prefix("/range/start") {
                    error.pointer = rest.to_string();
                }
                error
            })
            .collect::<Vec<_>>();
        if !violations.is_empty() {
            return Err(ValidationErrors(violations));
        }
        let object = value.as_object().expect("validated position is an object");
        let mut unmapped = BTreeMap::new();
        for (key, item) in object {
            if !KNOWN_KEYS.contains(&key.as_str()) {
                unmapped.insert(key.clone(), item.clone());
            }
        }
        Ok(Self {
            offset: object.get("offset").and_then(Value::as_u64),
            line: object.get("line").and_then(Value::as_u64),
            column: object.get("column").and_then(Value::as_u64),
            unmapped,
        })
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("precono position serializes")
    }
}

impl<'de> Deserialize<'de> for Position {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Position::from_value(&value).map_err(serde::de::Error::custom)
    }
}
