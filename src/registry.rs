//! A registry aggregates profile fragments declared by libraries.

use crate::error::ValidationError;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Registry {
    profiles: Vec<Value>,
}

impl Registry {
    pub fn new(profiles: impl IntoIterator<Item = Value>) -> Self {
        Self {
            profiles: profiles.into_iter().collect(),
        }
    }

    pub fn from_slice(profiles: &[Value]) -> Self {
        Self {
            profiles: profiles.to_vec(),
        }
    }

    /// Validate a message against the registered profiles.
    pub fn validate(&self, target: &str, input: &Value) -> Vec<ValidationError> {
        crate::validate_with_registry(target, input, &self.profiles)
    }

    pub fn sources(&self) -> Vec<&str> {
        let mut sources: Vec<&str> = Vec::new();
        for profile in &self.profiles {
            if let Some(source) = profile.get("source").and_then(Value::as_str) {
                if !sources.contains(&source) {
                    sources.push(source);
                }
            }
        }
        sources
    }

    pub fn codes(&self) -> BTreeMap<String, Value> {
        let mut codes = BTreeMap::new();
        for profile in &self.profiles {
            if let Some(Value::Object(entries)) = profile.get("codes") {
                for (code, entry) in entries {
                    codes.insert(code.clone(), entry.clone());
                }
            }
        }
        codes
    }

    pub fn extensions(&self) -> BTreeMap<String, Value> {
        let mut extensions = BTreeMap::new();
        for profile in &self.profiles {
            if let Some(Value::Object(entries)) = profile.get("extensions") {
                for (key, declaration) in entries {
                    extensions.insert(key.clone(), declaration.clone());
                }
            }
        }
        extensions
    }

    pub fn channels(&self) -> Vec<&Value> {
        let mut channels = Vec::new();
        for profile in &self.profiles {
            if let Some(Value::Array(declared)) = profile.get("channels") {
                channels.extend(declared.iter());
            }
        }
        channels
    }
}
