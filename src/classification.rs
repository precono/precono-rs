//! Data classification and fix applicability vocabularies, plus redaction and
//! sink-restriction helpers.
//!
//! Classification is ordered least to most restrictive:
//! `public < internal < private < secret`. The most restrictive label in scope
//! wins.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

/// The placeholder written in place of redacted values.
pub const REDACTED: &str = "[redacted]";

/// Data classification label of a message, channel, attribute or extension
/// declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Classification {
    Public,
    Internal,
    Private,
    Secret,
}

impl Classification {
    /// The complete vocabulary, ordered least to most restrictive.
    pub const ALL: [Classification; 4] = [
        Classification::Public,
        Classification::Internal,
        Classification::Private,
        Classification::Secret,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Classification::Public => "public",
            Classification::Internal => "internal",
            Classification::Private => "private",
            Classification::Secret => "secret",
        }
    }

    /// Position in the `public < internal < private < secret` ordering.
    pub fn rank(self) -> u8 {
        match self {
            Classification::Public => 0,
            Classification::Internal => 1,
            Classification::Private => 2,
            Classification::Secret => 3,
        }
    }

    /// The more restrictive of two labels.
    pub fn max(self, other: Classification) -> Classification {
        if self.rank() >= other.rank() {
            self
        } else {
            other
        }
    }

    /// The less restrictive of two labels.
    pub fn min(self, other: Classification) -> Classification {
        if self.rank() <= other.rank() {
            self
        } else {
            other
        }
    }

    /// Whether a sink whose maximum accepted label is `self` may receive data
    /// labelled `required` (`required <= self`).
    pub fn allows(self, required: Classification) -> bool {
        required.rank() <= self.rank()
    }
}

impl fmt::Display for Classification {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Classification {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "public" => Ok(Classification::Public),
            "internal" => Ok(Classification::Internal),
            "private" => Ok(Classification::Private),
            "secret" => Ok(Classification::Secret),
            other => Err(format!("unknown classification: {other}")),
        }
    }
}

/// Applicability of a machine-applicable fix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Applicability {
    Safe,
    Unsafe,
    Manual,
}

impl Applicability {
    /// The complete vocabulary, in schema order.
    pub const ALL: [Applicability; 3] = [
        Applicability::Safe,
        Applicability::Unsafe,
        Applicability::Manual,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Applicability::Safe => "safe",
            Applicability::Unsafe => "unsafe",
            Applicability::Manual => "manual",
        }
    }
}

impl fmt::Display for Applicability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Applicability {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "safe" => Ok(Applicability::Safe),
            "unsafe" => Ok(Applicability::Unsafe),
            "manual" => Ok(Applicability::Manual),
            other => Err(format!("unknown applicability: {other}")),
        }
    }
}

/// Resolve the most restrictive label among `labels`; `None` when empty.
///
/// Most-restrictive-wins: the result is the maximum under
/// `public < internal < private < secret`.
pub fn resolve_classification(labels: &[Classification]) -> Option<Classification> {
    labels.iter().copied().reduce(|left, right| left.max(right))
}

/// Replace `value` with `"[redacted]"` when its classification exceeds `max`;
/// otherwise return it unchanged.
pub fn redact_value(value: &Value, classification: Classification, max: Classification) -> Value {
    if max.allows(classification) {
        value.clone()
    } else {
        Value::String(REDACTED.to_string())
    }
}

/// Apply per-field classification labels to a JSON object, replacing the value
/// of every field whose label exceeds `max` with `"[redacted]"`. Fields
/// without a label (and the absence of any label for them) are left unchanged.
pub fn redact_fields(
    fields: &Map<String, Value>,
    labels: &BTreeMap<String, Classification>,
    max: Classification,
) -> Map<String, Value> {
    let mut redacted = Map::new();
    for (key, value) in fields {
        match labels.get(key) {
            Some(classification) => {
                redacted.insert(key.clone(), redact_value(value, *classification, max));
            }
            None => {
                redacted.insert(key.clone(), value.clone());
            }
        }
    }
    redacted
}

/// A sink and the maximum classification label it accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SinkRestriction {
    pub uri: String,
    pub max_classification: Classification,
}

impl SinkRestriction {
    pub fn new(uri: impl Into<String>, max_classification: Classification) -> Self {
        Self {
            uri: uri.into(),
            max_classification,
        }
    }
}

/// The sinks allowed to receive a message carrying `classification`: every
/// sink whose maximum accepted label is at least as restrictive as the
/// message's label. `None` means the message is unlabelled (`public`).
pub fn allowed_sinks(
    classification: Option<Classification>,
    sinks: &[SinkRestriction],
) -> Vec<String> {
    let required = classification.unwrap_or(Classification::Public);
    sinks
        .iter()
        .filter(|sink| sink.max_classification.allows(required))
        .map(|sink| sink.uri.clone())
        .collect()
}

/// The content-bearing fields redacted when a message's classification exceeds
/// the sink's maximum label.
const CONTENT_FIELDS: [&str; 5] = ["message", "notes", "description", "metadata", "attributes"];

/// Redact the payload of a message JSON object for a sink whose maximum label
/// is `max`.
///
/// When the message's top-level `classification` exceeds `max`, each
/// content-bearing field (`message`, `notes`, `description`, `metadata`,
/// `attributes`) present on the object is replaced with `"[redacted]"`; the
/// identifying envelope (`code`, `severity`, `source`, `channel`, `level`,
/// `timestamp`, `location`, `classification`, ...) is preserved. Messages
/// with no classification or within `max` are returned unchanged.
pub fn redact_message(message: &Value, max: Classification) -> Value {
    let Some(object) = message.as_object() else {
        return message.clone();
    };
    let Some(classification) = object
        .get("classification")
        .and_then(Value::as_str)
        .and_then(|raw| raw.parse::<Classification>().ok())
    else {
        return message.clone();
    };
    if max.allows(classification) {
        return message.clone();
    }
    let mut redacted = object.clone();
    for field in CONTENT_FIELDS {
        if redacted.contains_key(field) {
            redacted.insert(field.to_string(), Value::String(REDACTED.to_string()));
        }
    }
    Value::Object(redacted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ordering_and_resolution() {
        assert!(Classification::Public < Classification::Internal);
        assert!(Classification::Internal < Classification::Private);
        assert!(Classification::Private < Classification::Secret);

        assert_eq!(
            resolve_classification(&[
                Classification::Public,
                Classification::Private,
                Classification::Internal
            ]),
            Some(Classification::Private)
        );
        assert_eq!(resolve_classification(&[]), None);
        assert_eq!(
            Classification::Internal.max(Classification::Secret),
            Classification::Secret
        );
        assert_eq!(
            Classification::Internal.min(Classification::Secret),
            Classification::Internal
        );
        assert!(Classification::Internal.allows(Classification::Public));
        assert!(Classification::Internal.allows(Classification::Internal));
        assert!(!Classification::Internal.allows(Classification::Private));
    }

    #[test]
    fn vocabularies_match_schema_order() {
        let classifications: Vec<&str> = Classification::ALL
            .iter()
            .map(|value| value.as_str())
            .collect();
        assert_eq!(
            classifications,
            vec!["public", "internal", "private", "secret"]
        );
        let applicabilities: Vec<&str> = Applicability::ALL
            .iter()
            .map(|value| value.as_str())
            .collect();
        assert_eq!(applicabilities, vec!["safe", "unsafe", "manual"]);
    }

    #[test]
    fn redact_value_and_fields() {
        assert_eq!(
            redact_value(
                &json!("x"),
                Classification::Internal,
                Classification::Internal
            ),
            json!("x")
        );
        assert_eq!(
            redact_value(
                &json!("x"),
                Classification::Private,
                Classification::Internal
            ),
            json!("[redacted]")
        );

        let mut labels = BTreeMap::new();
        labels.insert("a".to_string(), Classification::Public);
        labels.insert("b".to_string(), Classification::Secret);
        let fields = json!({"a": "fine", "b": "hidden", "c": "free"});
        let redacted = redact_fields(
            fields.as_object().unwrap(),
            &labels,
            Classification::Internal,
        );
        assert_eq!(
            Value::Object(redacted),
            json!({"a": "fine", "b": "[redacted]", "c": "free"})
        );
    }

    #[test]
    fn sink_restriction() {
        let sinks = vec![
            SinkRestriction::new("sarif://", Classification::Internal),
            SinkRestriction::new("secret-store://", Classification::Secret),
            SinkRestriction::new("public://", Classification::Public),
        ];
        assert_eq!(
            allowed_sinks(None, &sinks),
            vec!["sarif://", "secret-store://", "public://"]
        );
        assert_eq!(
            allowed_sinks(Some(Classification::Internal), &sinks),
            vec!["sarif://", "secret-store://"]
        );
        assert_eq!(
            allowed_sinks(Some(Classification::Secret), &sinks),
            vec!["secret-store://"]
        );
    }

    #[test]
    fn redact_message_replaces_content_above_max() {
        let message = json!({
            "code": "ACME_PARSE_ERROR",
            "severity": "error",
            "message": "Sensitive text",
            "source": "acme",
            "classification": "private",
            "metadata": {"acme.record_id": "R-1"},
            "notes": ["note"]
        });
        let redacted = redact_message(&message, Classification::Internal);
        assert_eq!(
            redacted,
            json!({
                "code": "ACME_PARSE_ERROR",
                "severity": "error",
                "message": "[redacted]",
                "source": "acme",
                "classification": "private",
                "metadata": "[redacted]",
                "notes": "[redacted]"
            })
        );
        assert_eq!(
            redact_message(&message, Classification::Private),
            message,
            "a sink as restrictive as the message keeps it intact"
        );
        let unlabelled = json!({"code": "X", "message": "m"});
        assert_eq!(
            redact_message(&unlabelled, Classification::Public),
            unlabelled
        );
    }
}
