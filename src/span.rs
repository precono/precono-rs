//! Half-open character offset range within a document's text.

use crate::error::{ValidationError, ValidationErrors};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Span {
    pub start: u64,
    pub end: u64,
}

impl Span {
    pub fn new(start: u64, end: u64) -> Self {
        Self { start, end }
    }

    pub fn from_value(value: &Value) -> Result<Self, ValidationErrors> {
        let probe = serde_json::json!({ "span": value });
        let violations: Vec<ValidationError> = crate::validate("location", &probe)
            .into_iter()
            .map(|mut error| {
                if let Some(rest) = error.pointer.strip_prefix("/span") {
                    error.pointer = rest.to_string();
                }
                error
            })
            .collect();
        if !violations.is_empty() {
            return Err(ValidationErrors(violations));
        }
        let object = value.as_object().expect("validated span is an object");
        Ok(Self {
            start: object["start"].as_u64().expect("validated span start"),
            end: object["end"].as_u64().expect("validated span end"),
        })
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("precono span serializes")
    }
}

impl<'de> Deserialize<'de> for Span {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Span::from_value(&value).map_err(serde::de::Error::custom)
    }
}
