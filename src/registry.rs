//! A registry aggregates profile fragments declared by libraries.

use crate::error::ValidationError;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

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

    /// Validate a message against the registered profiles (non-strict).
    pub fn validate(&self, target: &str, input: &Value) -> Vec<ValidationError> {
        crate::validate_with_registry(target, input, &self.profiles)
    }

    /// Validate a message against the registered profiles in strict mode
    /// (unknown and deprecated codes are reported for diagnostics whose
    /// source profile declares a non-empty `codes` map).
    pub fn validate_strict(&self, target: &str, input: &Value) -> Vec<ValidationError> {
        crate::validate_with_registry_strict(target, input, &self.profiles)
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

    /// Resolve `code` to its canonical code (entry key) when it is a declared
    /// code or one of its aliases, else `None`.
    pub fn resolve_code(&self, code: &str) -> Option<String> {
        for profile in &self.profiles {
            let Some(Value::Object(codes)) = profile.get("codes") else {
                continue;
            };
            if codes.contains_key(code) {
                return Some(code.to_string());
            }
            for (declared, entry) in codes {
                if let Some(Value::Array(aliases)) = entry.get("aliases") {
                    if aliases.iter().any(|alias| alias.as_str() == Some(code)) {
                        return Some(declared.clone());
                    }
                }
            }
        }
        None
    }
}

/// Describe a profile fragment: its identity, sorted code/extension keys,
/// declared channels and code prefixes.
pub fn describe_profile(profile: &Value) -> Value {
    let object = profile.as_object();
    let string_field = |name: &str| -> String {
        object
            .and_then(|fields| fields.get(name))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let code_keys: Vec<String> = object
        .and_then(|fields| fields.get("codes"))
        .and_then(Value::as_object)
        .map(|codes| codes.keys().cloned().collect())
        .unwrap_or_default();
    let mut codes: Vec<String> = code_keys;
    codes.sort();

    let channels: Vec<String> = object
        .and_then(|fields| fields.get("channels"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|channel| channel.get("name").and_then(Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let extension_keys: BTreeSet<String> = object
        .and_then(|fields| fields.get("extensions"))
        .and_then(Value::as_object)
        .map(|extensions| extensions.keys().cloned().collect())
        .unwrap_or_default();
    let extensions: Vec<String> = extension_keys.into_iter().collect();

    let code_prefixes: Vec<String> = object
        .and_then(|fields| fields.get("code_prefixes"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let profile_version = match object
        .and_then(|fields| fields.get("profile_version"))
        .and_then(Value::as_str)
    {
        Some(version) => version.to_string(),
        None => crate::SCHEMA_VERSION.to_string(),
    };

    json!({
        "profile": string_field("profile"),
        "profile_version": profile_version,
        "source": string_field("source"),
        "schema_version": string_field("schema_version"),
        "codes": codes,
        "channels": channels,
        "extensions": extensions,
        "code_prefixes": code_prefixes
    })
}
