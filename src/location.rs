//! Where a diagnostic applies within a document or input.

use crate::error::{parse_json, ValidationErrors};
use crate::span::Span;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Location {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub element_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub span: Option<Span>,
}

impl Location {
    pub fn from_value(value: &Value) -> Result<Self, ValidationErrors> {
        let violations = crate::validate("location", value);
        if !violations.is_empty() {
            return Err(ValidationErrors(violations));
        }
        let object = value.as_object().expect("validated location is an object");
        let span = object.get("span").map(Span::from_value).transpose()?;
        Ok(Self {
            document: object
                .get("document")
                .and_then(Value::as_str)
                .map(str::to_owned),
            element_id: object
                .get("element_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            line: object.get("line").and_then(Value::as_u64),
            column: object.get("column").and_then(Value::as_u64),
            span,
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
