//! A collection of Diagnostic messages exchanged as one payload.

use crate::diagnostic::Diagnostic;
use crate::error::{parse_json, ValidationErrors};
use crate::provenance::Provenance;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

const KNOWN_KEYS: [&str; 7] = [
    "schema_version",
    "diagnostics",
    "provenance",
    "@context",
    "@type",
    "@id",
    "unmapped",
];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Diagnostics {
    pub schema_version: String,
    pub diagnostics: Vec<Diagnostic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Provenance>,
    #[serde(rename = "@context", skip_serializing_if = "Option::is_none")]
    pub jsonld_context: Option<Value>,
    #[serde(rename = "@type", skip_serializing_if = "Option::is_none")]
    pub jsonld_type: Option<Value>,
    #[serde(rename = "@id", skip_serializing_if = "Option::is_none")]
    pub jsonld_id: Option<String>,
    #[serde(flatten)]
    pub unmapped: BTreeMap<String, Value>,
}

impl Diagnostics {
    pub fn from_value(value: &Value) -> Result<Self, ValidationErrors> {
        let violations = crate::validate("diagnostics", value);
        if !violations.is_empty() {
            return Err(ValidationErrors(violations));
        }
        let object = value
            .as_object()
            .expect("validated diagnostics payload is an object");
        let diagnostics = object["diagnostics"]
            .as_array()
            .expect("validated diagnostics array")
            .iter()
            .map(Diagnostic::from_value)
            .collect::<Result<Vec<_>, _>>()?;
        let provenance = object
            .get("provenance")
            .map(Provenance::from_value)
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
            diagnostics,
            provenance,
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
        serde_json::to_value(self).expect("precono diagnostics serializes")
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("precono diagnostics serializes")
    }

    /// Serialize diagnostics as a newline-delimited JSON stream: one canonical
    /// (RFC 8785) JSON diagnostic per line, each line terminated by LF.
    ///
    /// Accepts a `Diagnostics` collection (by reference), a slice or iterator
    /// of `Diagnostic`, a single diagnostic (`[&diagnostic]` or
    /// `std::iter::once(&diagnostic)`), or JSON objects.
    pub fn to_jsonl<I, T>(items: I) -> String
    where
        I: IntoIterator<Item = T>,
        T: Serialize,
    {
        crate::jsonl::encode(items)
    }

    /// Parse a newline-delimited JSON stream of diagnostics. Blank lines are
    /// ignored; each line is parsed with [`Diagnostic::from_json`] semantics
    /// (`schema_version` default, unknown fields captured in `unmapped`).
    pub fn from_jsonl(stream: &str) -> Result<Vec<Diagnostic>, ValidationErrors> {
        crate::jsonl::decode(stream, Diagnostic::from_json)
    }
}

impl<'a> IntoIterator for &'a Diagnostics {
    type Item = &'a Diagnostic;
    type IntoIter = std::slice::Iter<'a, Diagnostic>;

    fn into_iter(self) -> Self::IntoIter {
        self.diagnostics.iter()
    }
}

impl<'de> Deserialize<'de> for Diagnostics {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Diagnostics::from_value(&value).map_err(serde::de::Error::custom)
    }
}
