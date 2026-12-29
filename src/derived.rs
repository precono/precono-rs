//! Derived, content-addressed computations over diagnostics: content keys,
//! artifact filtering, baselines, multiplicity escalation, profile digests
//! and in-toto attestations.

use crate::canonical::canonical_json;
use crate::diagnostic::Diagnostic;
use crate::diagnostics::Diagnostics;
use crate::error::{parse_json, ValidationError, ValidationErrors};
use crate::severity::Severity;
use crate::sha256::sha256_hex;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// Content-addressed key of a diagnostic: lowercase hex SHA-256 of the
/// canonical JSON of `{code, input_digest?, location?}`.
pub fn content_key(diagnostic: &Diagnostic, input_digest: Option<&str>) -> String {
    let mut object = Map::new();
    object.insert("code".to_string(), Value::String(diagnostic.code.clone()));
    if let Some(digest) = input_digest {
        object.insert(
            "input_digest".to_string(),
            Value::String(digest.to_string()),
        );
    }
    if let Some(location) = &diagnostic.location {
        object.insert("location".to_string(), location.to_value());
    }
    sha256_hex(canonical_json(&Value::Object(object)).as_bytes())
}

/// Keep the diagnostics whose `location.artifact` is one of `artifacts`.
pub fn filter_by_artifacts<A: AsRef<str>>(
    diagnostics: &[Diagnostic],
    artifacts: &[A],
) -> Vec<Diagnostic> {
    diagnostics
        .iter()
        .filter(|diagnostic| {
            diagnostic
                .location
                .as_ref()
                .and_then(|location| location.artifact.as_deref())
                .is_some_and(|artifact| {
                    artifacts
                        .iter()
                        .any(|candidate| candidate.as_ref() == artifact)
                })
        })
        .cloned()
        .collect()
}

/// A baseline of known content keys and their occurrence counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Baseline {
    pub schema_version: String,
    pub keys: BTreeMap<String, u64>,
}

/// The comparison of a run against a baseline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineDiff {
    pub new: Vec<String>,
    pub resolved: Vec<String>,
    pub unchanged: Vec<String>,
    pub counts: BTreeMap<String, u64>,
}

impl Baseline {
    pub fn new(keys: BTreeMap<String, u64>) -> Self {
        Self {
            schema_version: crate::SCHEMA_VERSION.to_string(),
            keys,
        }
    }

    pub fn from_value(value: &Value) -> Result<Self, ValidationErrors> {
        let Some(object) = value.as_object() else {
            return Err(ValidationErrors(vec![ValidationError::new("", "type")]));
        };
        let schema_version = object
            .get("schema_version")
            .and_then(Value::as_str)
            .unwrap_or(crate::SCHEMA_VERSION)
            .to_owned();
        let Some(keys_value) = object.get("keys") else {
            return Err(ValidationErrors(vec![ValidationError::new(
                "/keys", "required",
            )]));
        };
        let Some(keys_object) = keys_value.as_object() else {
            return Err(ValidationErrors(vec![ValidationError::new(
                "/keys", "type",
            )]));
        };
        let mut keys = BTreeMap::new();
        for (key, count) in keys_object {
            let Some(count) = count.as_u64() else {
                return Err(ValidationErrors(vec![ValidationError::new(
                    format!("/keys/{key}"),
                    "type",
                )]));
            };
            keys.insert(key.clone(), count);
        }
        Ok(Self {
            schema_version,
            keys,
        })
    }

    pub fn from_json(json: &str) -> Result<Self, ValidationErrors> {
        let value = parse_json(json)?;
        Self::from_value(&value)
    }

    pub fn to_value(&self) -> Value {
        let keys: Map<String, Value> = self
            .keys
            .iter()
            .map(|(key, count)| (key.clone(), Value::from(*count)))
            .collect();
        json!({
            "schema_version": self.schema_version,
            "keys": Value::Object(keys),
        })
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(&self.to_value()).expect("precono baseline serializes")
    }

    /// Compare a run of diagnostics against this baseline.
    pub fn diff(&self, diagnostics: &[Diagnostic], input_digest: Option<&str>) -> BaselineDiff {
        let counts = run_counts(diagnostics, input_digest);
        let mut new = Vec::new();
        let mut unchanged = Vec::new();
        for key in counts.keys() {
            if self.keys.contains_key(key) {
                unchanged.push(key.clone());
            } else {
                new.push(key.clone());
            }
        }
        let mut resolved = Vec::new();
        for key in self.keys.keys() {
            if !counts.contains_key(key) {
                resolved.push(key.clone());
            }
        }
        BaselineDiff {
            new,
            resolved,
            unchanged,
            counts,
        }
    }

    /// Produce a new baseline whose keys are the run's keys with their run
    /// counts; baseline keys absent from the run are dropped.
    pub fn update(&self, diagnostics: &[Diagnostic], input_digest: Option<&str>) -> Baseline {
        Self {
            schema_version: self.schema_version.clone(),
            keys: run_counts(diagnostics, input_digest),
        }
    }
}

impl BaselineDiff {
    pub fn to_value(&self) -> Value {
        json!({
            "new": self.new,
            "resolved": self.resolved,
            "unchanged": self.unchanged,
            "counts": self.counts,
        })
    }
}

fn run_counts(diagnostics: &[Diagnostic], input_digest: Option<&str>) -> BTreeMap<String, u64> {
    let mut counts = BTreeMap::new();
    for diagnostic in diagnostics {
        let key = content_key(diagnostic, input_digest);
        *counts.entry(key).or_insert(0) += 1;
    }
    counts
}

/// Escalate severities by multiplicity of the same content key.
///
/// Every occurrence of a content key is escalated one step per additional
/// occurrence of that key in the run (count 1 unchanged, count 2 +1 step,
/// count 3 +2 steps, count >= 4 to `error`), capped at `error`.
pub fn escalate_multiplicity(
    diagnostics: &[Diagnostic],
    input_digest: Option<&str>,
) -> Vec<Diagnostic> {
    let keys: Vec<String> = diagnostics
        .iter()
        .map(|diagnostic| content_key(diagnostic, input_digest))
        .collect();
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    for key in &keys {
        *counts.entry(key.clone()).or_insert(0) += 1;
    }
    diagnostics
        .iter()
        .zip(keys.iter())
        .map(|(diagnostic, key)| {
            let steps = counts[key].saturating_sub(1);
            let mut escalated = diagnostic.clone();
            escalated.severity = escalate_severity(diagnostic.severity, steps);
            escalated
        })
        .collect()
}

fn escalate_severity(severity: Severity, steps: u64) -> Severity {
    let rank = match severity {
        Severity::Hint => 0,
        Severity::Info => 1,
        Severity::Warning => 2,
        Severity::Error => 3,
    };
    let escalated = (rank as u64).saturating_add(steps).min(3);
    match escalated {
        0 => Severity::Hint,
        1 => Severity::Info,
        2 => Severity::Warning,
        _ => Severity::Error,
    }
}

/// Build an in-toto Statement attesting a `Diagnostics` payload.
///
/// The subject digest is the SHA-256 of the canonical JSON of the serialized
/// diagnostics payload; the predicate lists the sorted content keys.
pub fn attestation(diagnostics: &Diagnostics, tool: &Value, input_digest: &str) -> Value {
    let payload = diagnostics.to_value();
    let subject_digest = sha256_hex(canonical_json(&payload).as_bytes());
    let mut content_keys: Vec<String> = diagnostics
        .diagnostics
        .iter()
        .map(|diagnostic| content_key(diagnostic, None))
        .collect();
    content_keys.sort();
    json!({
        "_type": "https://in-toto.io/Statement/v1",
        "subject": [{
            "name": "precono-diagnostics",
            "digest": {"sha256": subject_digest}
        }],
        "predicateType": "https://precono.org/attestation/v1",
        "predicate": {
            "tool": tool.clone(),
            "schema_version": crate::SCHEMA_VERSION,
            "input_digest": {"algorithm": "sha256", "value": input_digest},
            "diagnostic_count": diagnostics.diagnostics.len(),
            "content_keys": content_keys
        }
    })
}

/// Digest of a profile: lowercase hex SHA-256 of the RFC 8785 canonical JSON
/// of the profile object with the top-level `signature` member removed.
pub fn profile_digest(profile: &Value) -> String {
    let mut stripped = profile.clone();
    if let Value::Object(object) = &mut stripped {
        object.remove("signature");
    }
    sha256_hex(canonical_json(&stripped).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostic::Diagnostic;
    use crate::diagnostics::Diagnostics;
    use serde_json::json;

    fn diagnostic(code: &str, severity: &str) -> Diagnostic {
        Diagnostic::from_value(&json!({
            "code": code,
            "severity": severity,
            "message": "m",
            "source": "acme"
        }))
        .expect("diagnostic")
    }

    #[test]
    fn baseline_json_roundtrip_and_update() {
        let baseline = Baseline::new(BTreeMap::from([(
            "0000000000000000000000000000000000000000000000000000000000000000".to_string(),
            1,
        )]));
        let json = baseline.to_json();
        let parsed = Baseline::from_json(&json).expect("baseline parses");
        assert_eq!(parsed, baseline);

        let diagnostics = vec![diagnostic("ACME_PARSE_ERROR", "error")];
        let updated = baseline.update(&diagnostics, None);
        assert_eq!(updated.keys.len(), 1);
        let diff = baseline.diff(&diagnostics, None);
        assert_eq!(diff.new.len(), 1);
        assert_eq!(diff.resolved.len(), 1);
        assert!(diff.unchanged.is_empty());
        assert_eq!(diff.counts.values().sum::<u64>(), 1);
    }

    #[test]
    fn escalate_multiplicity_uses_group_count() {
        let diagnostics = vec![
            diagnostic("ACME_NOTICE", "info"),
            diagnostic("ACME_NOTICE", "info"),
            diagnostic("ACME_NOTICE", "info"),
            diagnostic("ACME_NOTICE", "info"),
        ];
        let escalated = escalate_multiplicity(&diagnostics, None);
        assert!(escalated
            .iter()
            .all(|d| d.severity == crate::Severity::Error));

        let pair = vec![
            diagnostic("ACME_NOTICE", "info"),
            diagnostic("ACME_NOTICE", "info"),
        ];
        let escalated = escalate_multiplicity(&pair, None);
        assert!(escalated
            .iter()
            .all(|d| d.severity == crate::Severity::Warning));
    }

    #[test]
    fn attestation_and_profile_digest_stability() {
        let diagnostics = Diagnostics::from_value(&json!({
            "diagnostics": [{
                "code": "ACME_PARSE_ERROR",
                "severity": "error",
                "message": "m",
                "source": "acme"
            }]
        }))
        .expect("diagnostics");
        let tool = json!({"name": "acme", "version": "1.0.0"});
        let statement = attestation(
            &diagnostics,
            &tool,
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        );
        assert_eq!(statement["_type"], "https://in-toto.io/Statement/v1");
        assert_eq!(statement["predicate"]["diagnostic_count"], 1);
        assert_eq!(
            statement["predicate"]["content_keys"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        let profile = json!({"profile": "acme", "source": "acme", "schema_version": "0.3.0"});
        let mut signed = profile.clone();
        signed["signature"] = json!({"algorithm": "ed25519", "keyid": "k", "value": "v"});
        assert_eq!(profile_digest(&profile), profile_digest(&signed));
    }
}
