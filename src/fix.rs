//! Machine-applicable remediation attached to a diagnostic.

use crate::classification::Applicability;
use crate::error::{ValidationError, ValidationErrors};
use crate::location::Location;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

const FIX_KEYS: [&str; 5] = ["applicability", "confidence", "rationale", "edits", "links"];
const EDIT_KEYS: [&str; 2] = ["location", "replacement"];

/// A remediation proposal: its applicability, optional confidence, rationale
/// and links, and one or more edits anchored at Locations.
///
/// Unknown fields inside `fix` are preserved verbatim and written back inside
/// the `fix` object; they never reach the parent diagnostic's `unmapped` map.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Fix {
    pub applicability: Applicability,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<serde_json::Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
    pub edits: Vec<FixEdit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<String>>,
    #[serde(flatten)]
    pub unmapped: BTreeMap<String, Value>,
}

/// A single edit anchored at a Location; an absent `replacement` means
/// deletion of the location.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FixEdit {
    pub location: Location,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replacement: Option<String>,
    #[serde(flatten)]
    pub unmapped: BTreeMap<String, Value>,
}

impl Fix {
    pub fn from_value(value: &Value) -> Result<Self, ValidationErrors> {
        let probe = serde_json::json!({
            "code": "PRECONO_FIX_CHECK",
            "severity": "error",
            "message": "fix validation probe",
            "source": "precono",
            "fix": value
        });
        let violations: Vec<ValidationError> = crate::validate("diagnostic", &probe)
            .into_iter()
            .map(|mut error| {
                if let Some(rest) = error.pointer.strip_prefix("/fix") {
                    error.pointer = rest.to_string();
                }
                error
            })
            .collect();
        if !violations.is_empty() {
            return Err(ValidationErrors(violations));
        }
        let object = value.as_object().expect("validated fix is an object");
        let applicability = object["applicability"]
            .as_str()
            .expect("validated applicability")
            .parse::<Applicability>()
            .map_err(|message| {
                ValidationErrors(vec![
                    ValidationError::new("/applicability", "enum").with_message(message)
                ])
            })?;
        let edits = object["edits"]
            .as_array()
            .expect("validated edits array")
            .iter()
            .map(FixEdit::from_value)
            .collect::<Result<Vec<_>, _>>()?;
        let mut unmapped = BTreeMap::new();
        for (key, item) in object {
            if !FIX_KEYS.contains(&key.as_str()) {
                unmapped.insert(key.clone(), item.clone());
            }
        }
        Ok(Self {
            applicability,
            confidence: object.get("confidence").and_then(Value::as_number).cloned(),
            rationale: object
                .get("rationale")
                .and_then(Value::as_str)
                .map(str::to_owned),
            edits,
            links: object.get("links").map(|raw| {
                raw.as_array()
                    .expect("validated links array")
                    .iter()
                    .map(|item| item.as_str().expect("validated link string").to_owned())
                    .collect()
            }),
            unmapped,
        })
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("precono fix serializes")
    }
}

impl FixEdit {
    pub fn from_value(value: &Value) -> Result<Self, ValidationErrors> {
        let probe = serde_json::json!({
            "code": "PRECONO_FIX_CHECK",
            "severity": "error",
            "message": "fix edit validation probe",
            "source": "precono",
            "fix": { "applicability": "safe", "edits": [value] }
        });
        let violations: Vec<ValidationError> = crate::validate("diagnostic", &probe)
            .into_iter()
            .map(|mut error| {
                if let Some(rest) = error.pointer.strip_prefix("/fix/edits/0") {
                    error.pointer = rest.to_string();
                }
                error
            })
            .collect();
        if !violations.is_empty() {
            return Err(ValidationErrors(violations));
        }
        let object = value.as_object().expect("validated edit is an object");
        let location = Location::from_value(&object["location"])?;
        let mut unmapped = BTreeMap::new();
        for (key, item) in object {
            if !EDIT_KEYS.contains(&key.as_str()) {
                unmapped.insert(key.clone(), item.clone());
            }
        }
        Ok(Self {
            location,
            replacement: object
                .get("replacement")
                .and_then(Value::as_str)
                .map(str::to_owned),
            unmapped,
        })
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("precono fix edit serializes")
    }
}

impl<'de> Deserialize<'de> for Fix {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Fix::from_value(&value).map_err(serde::de::Error::custom)
    }
}

impl<'de> Deserialize<'de> for FixEdit {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        FixEdit::from_value(&value).map_err(serde::de::Error::custom)
    }
}
