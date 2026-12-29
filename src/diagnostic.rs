//! The `Diagnostic` message: an error, warning, info or hint emitted as API
//! data.

use crate::classification::Classification;
use crate::error::{parse_json, ValidationError, ValidationErrors};
use crate::fix::Fix;
use crate::location::Location;
use crate::related_diagnostic::RelatedDiagnostic;
use crate::severity::Severity;
use crate::status::Status;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

const KNOWN_KEYS: [&str; 17] = [
    "schema_version",
    "code",
    "severity",
    "message",
    "source",
    "status",
    "classification",
    "fix",
    "location",
    "notes",
    "related",
    "correlation_id",
    "metadata",
    "@context",
    "@type",
    "@id",
    "unmapped",
];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Diagnostic {
    pub schema_version: String,
    pub code: String,
    pub severity: Severity,
    pub message: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub classification: Option<Classification>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<Fix>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub related: Option<Vec<RelatedDiagnostic>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Map<String, Value>>,
    #[serde(rename = "@context", skip_serializing_if = "Option::is_none")]
    pub jsonld_context: Option<Value>,
    #[serde(rename = "@type", skip_serializing_if = "Option::is_none")]
    pub jsonld_type: Option<Value>,
    #[serde(rename = "@id", skip_serializing_if = "Option::is_none")]
    pub jsonld_id: Option<String>,
    /// Unknown top-level fields preserved verbatim; serialized back at the top
    /// level.
    #[serde(flatten)]
    pub unmapped: BTreeMap<String, Value>,
}

impl Diagnostic {
    /// Validate and parse a JSON value into a Diagnostic.
    pub fn from_value(value: &Value) -> Result<Self, ValidationErrors> {
        let violations = crate::validate("diagnostic", value);
        if !violations.is_empty() {
            return Err(ValidationErrors(violations));
        }
        let object = value
            .as_object()
            .expect("validated diagnostic is an object");

        let severity = object["severity"]
            .as_str()
            .expect("validated severity")
            .parse::<Severity>()
            .map_err(|message| {
                ValidationErrors(vec![
                    ValidationError::new("/severity", "enum").with_message(message)
                ])
            })?;
        let status = object
            .get("status")
            .and_then(Value::as_str)
            .map(|raw| {
                raw.parse::<Status>().map_err(|message| {
                    ValidationErrors(vec![
                        ValidationError::new("/status", "enum").with_message(message)
                    ])
                })
            })
            .transpose()?;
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
        let fix = object.get("fix").map(Fix::from_value).transpose()?;
        let location = object
            .get("location")
            .map(Location::from_value)
            .transpose()?;
        let notes = object.get("notes").map(|raw| {
            raw.as_array()
                .expect("validated notes array")
                .iter()
                .map(|item| item.as_str().expect("validated note string").to_owned())
                .collect::<Vec<_>>()
        });
        let related = object
            .get("related")
            .map(|raw| {
                raw.as_array()
                    .expect("validated related array")
                    .iter()
                    .map(RelatedDiagnostic::from_value)
                    .collect::<Result<Vec<_>, _>>()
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
            code: object["code"].as_str().expect("validated code").to_owned(),
            severity,
            message: object["message"]
                .as_str()
                .expect("validated message")
                .to_owned(),
            source: object["source"]
                .as_str()
                .expect("validated source")
                .to_owned(),
            status,
            classification,
            fix,
            location,
            notes,
            related,
            correlation_id: object
                .get("correlation_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            metadata: object.get("metadata").and_then(Value::as_object).cloned(),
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
        serde_json::to_value(self).expect("precono diagnostic serializes")
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("precono diagnostic serializes")
    }
}

impl<'de> Deserialize<'de> for Diagnostic {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Diagnostic::from_value(&value).map_err(serde::de::Error::custom)
    }
}
