//! A diagnostic related to another diagnostic.

use crate::error::{ValidationError, ValidationErrors};
use crate::location::Location;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

const KNOWN_KEYS: [&str; 3] = ["code", "message", "location"];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RelatedDiagnostic {
    pub code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
    #[serde(flatten)]
    pub unmapped: BTreeMap<String, Value>,
}

impl RelatedDiagnostic {
    pub fn from_value(value: &Value) -> Result<Self, ValidationErrors> {
        let probe = serde_json::json!({
            "code": "PRECONO_RELATED_CHECK",
            "severity": "error",
            "message": "related diagnostic validation probe",
            "source": "precono",
            "related": [value]
        });
        let violations: Vec<ValidationError> = crate::validate("diagnostic", &probe)
            .into_iter()
            .map(|mut error| {
                if let Some(rest) = error.pointer.strip_prefix("/related/0") {
                    error.pointer = rest.to_string();
                }
                error
            })
            .collect();
        if !violations.is_empty() {
            return Err(ValidationErrors(violations));
        }
        let object = value
            .as_object()
            .expect("validated related diagnostic is an object");
        let location = object
            .get("location")
            .map(Location::from_value)
            .transpose()?;
        let mut unmapped = BTreeMap::new();
        for (key, item) in object {
            if !KNOWN_KEYS.contains(&key.as_str()) {
                unmapped.insert(key.clone(), item.clone());
            }
        }
        Ok(Self {
            code: object["code"]
                .as_str()
                .expect("validated related code")
                .to_owned(),
            message: object
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_owned),
            location,
            unmapped,
        })
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("precono related diagnostic serializes")
    }
}

impl<'de> Deserialize<'de> for RelatedDiagnostic {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        RelatedDiagnostic::from_value(&value).map_err(serde::de::Error::custom)
    }
}
