//! Provenance of a diagnostic set: producing tool, schema version and input
//! digest.

use crate::error::{parse_json, ValidationErrors};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

const PROVENANCE_KEYS: [&str; 5] = [
    "tool",
    "schema_version",
    "input_digest",
    "correlation_id",
    "produced_at",
];
const TOOL_KEYS: [&str; 2] = ["name", "version"];

/// The tool that produced a diagnostic set.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProvenanceTool {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(flatten)]
    pub unmapped: BTreeMap<String, Value>,
}

/// Digest of the input the diagnostics were produced from.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InputDigest {
    pub algorithm: String,
    pub value: String,
}

/// Provenance of a diagnostic set.
///
/// Unknown fields inside `provenance` stay inside the provenance object.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Provenance {
    pub tool: ProvenanceTool,
    pub schema_version: String,
    pub input_digest: InputDigest,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub produced_at: Option<String>,
    #[serde(flatten)]
    pub unmapped: BTreeMap<String, Value>,
}

impl Provenance {
    pub fn from_value(value: &Value) -> Result<Self, ValidationErrors> {
        let violations = crate::validate("provenance", value);
        if !violations.is_empty() {
            return Err(ValidationErrors(violations));
        }
        let object = value
            .as_object()
            .expect("validated provenance is an object");
        let tool_obj = object["tool"]
            .as_object()
            .expect("validated provenance tool is an object");
        let mut tool_unmapped = BTreeMap::new();
        for (key, item) in tool_obj {
            if !TOOL_KEYS.contains(&key.as_str()) {
                tool_unmapped.insert(key.clone(), item.clone());
            }
        }
        let tool = ProvenanceTool {
            name: tool_obj["name"]
                .as_str()
                .expect("validated tool name")
                .to_owned(),
            version: tool_obj
                .get("version")
                .and_then(Value::as_str)
                .map(str::to_owned),
            unmapped: tool_unmapped,
        };
        let digest = object["input_digest"]
            .as_object()
            .expect("validated input digest is an object");
        let input_digest = InputDigest {
            algorithm: digest["algorithm"]
                .as_str()
                .expect("validated digest algorithm")
                .to_owned(),
            value: digest["value"]
                .as_str()
                .expect("validated digest value")
                .to_owned(),
        };
        let mut unmapped = BTreeMap::new();
        for (key, item) in object {
            if !PROVENANCE_KEYS.contains(&key.as_str()) {
                unmapped.insert(key.clone(), item.clone());
            }
        }
        Ok(Self {
            tool,
            schema_version: object["schema_version"]
                .as_str()
                .expect("validated schema_version")
                .to_owned(),
            input_digest,
            correlation_id: object
                .get("correlation_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            produced_at: object
                .get("produced_at")
                .and_then(Value::as_str)
                .map(str::to_owned),
            unmapped,
        })
    }

    pub fn from_json(json: &str) -> Result<Self, ValidationErrors> {
        let value = parse_json(json)?;
        Self::from_value(&value)
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("precono provenance serializes")
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("precono provenance serializes")
    }
}

impl<'de> Deserialize<'de> for Provenance {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Provenance::from_value(&value).map_err(serde::de::Error::custom)
    }
}
