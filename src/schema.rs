//! Schema-driven validation engine for the Precono JSON Schema subset.
//!
//! The schema documents are embedded at compile time from the
//! `precono-schema/` submodule, so validation always uses the single source
//! of truth shared with the other runtimes.

use crate::error::ValidationError;
use std::collections::BTreeMap;
use std::sync::OnceLock;

const DIAGNOSTIC_SCHEMA: &str = include_str!("../precono-schema/schema/diagnostic.schema.json");
const LOCATION_SCHEMA: &str = include_str!("../precono-schema/schema/location.schema.json");
const CHANNEL_SCHEMA: &str = include_str!("../precono-schema/schema/channel.schema.json");
const LOG_EVENT_SCHEMA: &str = include_str!("../precono-schema/schema/log_event.schema.json");
const DIAGNOSTICS_SCHEMA: &str = include_str!("../precono-schema/schema/diagnostics.schema.json");
const PROFILE_SCHEMA: &str = include_str!("../precono-schema/schema/profile.schema.json");
const PROVENANCE_SCHEMA: &str = include_str!("../precono-schema/schema/provenance.schema.json");
const STREAM_ENVELOPE_SCHEMA: &str =
    include_str!("../precono-schema/schema/stream_envelope.schema.json");
const POLICY_SCHEMA: &str = include_str!("../precono-schema/schema/policy.schema.json");
const DICTIONARY_SCHEMA: &str = include_str!("../precono-schema/schema/dictionary.schema.json");
const ENUMS_JSON: &str = include_str!("../precono-schema/schema/enums.json");
const DICTIONARY_DATA: &str = include_str!("../precono-schema/schema/dictionary.json");
const MANIFEST_JSON: &str = include_str!("../precono-schema/manifest.json");

/// Names of the embedded schema, vocabulary and manifest documents, in
/// listing order.
pub const EMBEDDED_SCHEMA_TARGETS: [&str; 13] = [
    "diagnostic",
    "location",
    "channel",
    "log_event",
    "diagnostics",
    "profile",
    "dictionary",
    "provenance",
    "stream_envelope",
    "policy",
    "enums",
    "dictionary_data",
    "manifest",
];

/// Return the embedded JSON source of an embedded schema, vocabulary or
/// manifest target.
pub fn embedded_schema_source(name: &str) -> Option<&'static str> {
    match name {
        "diagnostic" => Some(DIAGNOSTIC_SCHEMA),
        "location" => Some(LOCATION_SCHEMA),
        "channel" => Some(CHANNEL_SCHEMA),
        "log_event" => Some(LOG_EVENT_SCHEMA),
        "diagnostics" => Some(DIAGNOSTICS_SCHEMA),
        "profile" => Some(PROFILE_SCHEMA),
        "dictionary" => Some(DICTIONARY_SCHEMA),
        "provenance" => Some(PROVENANCE_SCHEMA),
        "stream_envelope" => Some(STREAM_ENVELOPE_SCHEMA),
        "policy" => Some(POLICY_SCHEMA),
        "enums" => Some(ENUMS_JSON),
        "dictionary_data" | "dictionary-data" => Some(DICTIONARY_DATA),
        "manifest" => Some(MANIFEST_JSON),
        _ => None,
    }
}

fn parse_embedded(source: &str) -> serde_json::Value {
    serde_json::from_str(source).expect("embedded Precono schema is valid JSON")
}

/// The loaded schema documents and shared vocabulary.
#[derive(Debug, Clone)]
pub struct SchemaSet {
    documents: BTreeMap<String, serde_json::Value>,
    files: BTreeMap<String, serde_json::Value>,
    enums: serde_json::Value,
}

impl Default for SchemaSet {
    fn default() -> Self {
        Self::new()
    }
}

impl SchemaSet {
    pub fn new() -> Self {
        let mut documents = BTreeMap::new();
        documents.insert("diagnostic".to_string(), parse_embedded(DIAGNOSTIC_SCHEMA));
        documents.insert("location".to_string(), parse_embedded(LOCATION_SCHEMA));
        documents.insert("channel".to_string(), parse_embedded(CHANNEL_SCHEMA));
        documents.insert("log_event".to_string(), parse_embedded(LOG_EVENT_SCHEMA));
        documents.insert(
            "diagnostics".to_string(),
            parse_embedded(DIAGNOSTICS_SCHEMA),
        );
        documents.insert("profile".to_string(), parse_embedded(PROFILE_SCHEMA));
        documents.insert("provenance".to_string(), parse_embedded(PROVENANCE_SCHEMA));
        documents.insert(
            "stream_envelope".to_string(),
            parse_embedded(STREAM_ENVELOPE_SCHEMA),
        );
        documents.insert("policy".to_string(), parse_embedded(POLICY_SCHEMA));

        let mut files = BTreeMap::new();
        files.insert(
            "diagnostic.schema.json".to_string(),
            documents["diagnostic"].clone(),
        );
        files.insert(
            "location.schema.json".to_string(),
            documents["location"].clone(),
        );
        files.insert(
            "channel.schema.json".to_string(),
            documents["channel"].clone(),
        );
        files.insert(
            "log_event.schema.json".to_string(),
            documents["log_event"].clone(),
        );
        files.insert(
            "diagnostics.schema.json".to_string(),
            documents["diagnostics"].clone(),
        );
        files.insert(
            "profile.schema.json".to_string(),
            documents["profile"].clone(),
        );
        files.insert(
            "provenance.schema.json".to_string(),
            documents["provenance"].clone(),
        );
        files.insert(
            "stream_envelope.schema.json".to_string(),
            documents["stream_envelope"].clone(),
        );
        files.insert(
            "policy.schema.json".to_string(),
            documents["policy"].clone(),
        );

        Self {
            documents,
            files,
            enums: parse_embedded(ENUMS_JSON),
        }
    }

    /// The schema version from `enums.json`.
    pub fn schema_version(&self) -> &str {
        self.enums
            .get("schema_version")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(crate::SCHEMA_VERSION)
    }

    /// The values of a shared enum vocabulary (`severity`, `level`, `status`).
    pub fn enum_values(&self, name: &str) -> Vec<&str> {
        self.enums
            .get("enums")
            .and_then(|enums| enums.get(name))
            .and_then(|entry| entry.get("values"))
            .and_then(serde_json::Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Validate `input` against the schema for `target`.
    ///
    /// A `stream_envelope` is validated against its envelope schema and then
    /// its `message` is validated against the dispatched message target with
    /// pointers reported under `/message/<pointer>`.
    pub fn validate_target(&self, target: &str, input: &serde_json::Value) -> Vec<ValidationError> {
        if target == "stream_envelope" {
            return self.validate_stream_envelope(input);
        }
        match self.documents.get(target) {
            Some(document) => {
                let mut errors = Vec::new();
                self.validate_node(document, input, "", document, &mut errors);
                errors
            }
            None => vec![ValidationError::new("", "unknown_target")],
        }
    }

    fn validate_stream_envelope(&self, input: &serde_json::Value) -> Vec<ValidationError> {
        let Some(document) = self.documents.get("stream_envelope") else {
            return vec![ValidationError::new("", "unknown_target")];
        };
        let mut errors = Vec::new();
        self.validate_node(document, input, "", document, &mut errors);
        let Some(message) = input.get("message") else {
            return errors;
        };
        if !message.is_object() {
            // The envelope schema already reports the type violation for a
            // non-object message.
            if !errors
                .iter()
                .any(|error| error.pointer == "/message" && error.keyword == "type")
            {
                errors.push(ValidationError::new("/message", "type"));
            }
            return errors;
        }
        match crate::stream_envelope::detect_message_target(message) {
            Some(message_target) => {
                if let Some(message_schema) = self.documents.get(message_target) {
                    self.validate_node(
                        message_schema,
                        message,
                        "/message",
                        message_schema,
                        &mut errors,
                    );
                }
            }
            None => errors.push(ValidationError::new("/message", "type")),
        }
        errors
    }

    /// Strict registry checks for a diagnostic input: when the diagnostic's
    /// source has a registered profile declaring a non-empty `codes` map, the
    /// code must be declared (or an alias) and must not resolve to a
    /// deprecated entry.
    pub fn registry_strict_errors(
        &self,
        target: &str,
        input: &serde_json::Value,
        profiles: &[serde_json::Value],
    ) -> Vec<ValidationError> {
        if target != "diagnostic" {
            return Vec::new();
        }
        let Some(input_obj) = input.as_object() else {
            return Vec::new();
        };
        let Some(source) = input_obj.get("source").and_then(serde_json::Value::as_str) else {
            return Vec::new();
        };
        let mut by_source: BTreeMap<&str, &serde_json::Value> = BTreeMap::new();
        for profile in profiles {
            if let Some(profile_obj) = profile.as_object() {
                if let Some(profile_source) = profile_obj
                    .get("source")
                    .and_then(serde_json::Value::as_str)
                {
                    by_source.insert(profile_source, profile);
                }
            }
        }
        let Some(profile) = by_source.get(source).and_then(|value| value.as_object()) else {
            return Vec::new();
        };
        let Some(codes) = profile.get("codes").and_then(serde_json::Value::as_object) else {
            return Vec::new();
        };
        if codes.is_empty() {
            return Vec::new();
        }
        let Some(code) = input_obj.get("code").and_then(serde_json::Value::as_str) else {
            return Vec::new();
        };
        let resolved = resolve_code_entry(codes, code);
        match resolved {
            None => vec![ValidationError::new("/code", "unknown_code")],
            Some(entry) => {
                if entry.get("deprecated").and_then(serde_json::Value::as_bool) == Some(true) {
                    vec![ValidationError::new("/code", "deprecated_code")]
                } else {
                    Vec::new()
                }
            }
        }
    }

    /// Validate a profile fragment: metaschema plus namespace ownership lint.
    pub fn validate_profile(&self, profile: &serde_json::Value) -> Vec<ValidationError> {
        if !profile.is_object() {
            return vec![ValidationError::new("", "type")];
        }
        let mut errors = self.validate_target("profile", profile);
        errors.extend(profile_lint(profile));
        errors
    }

    /// Profile-registry checks for a diagnostic input: source ownership, code
    /// namespace and metadata and Location extension declarations.
    pub fn registry_errors(
        &self,
        target: &str,
        input: &serde_json::Value,
        profiles: &[serde_json::Value],
    ) -> Vec<ValidationError> {
        let mut errors = Vec::new();
        if target != "diagnostic" {
            return errors;
        }
        let Some(input_obj) = input.as_object() else {
            return errors;
        };

        let mut by_source: BTreeMap<String, &serde_json::Map<String, serde_json::Value>> =
            BTreeMap::new();
        let mut extensions: BTreeMap<String, &serde_json::Value> = BTreeMap::new();
        for profile in profiles {
            let Some(profile_obj) = profile.as_object() else {
                continue;
            };
            if let Some(source) = profile_obj
                .get("source")
                .and_then(serde_json::Value::as_str)
            {
                by_source.insert(source.to_string(), profile_obj);
            }
            if let Some(serde_json::Value::Object(declared)) = profile_obj.get("extensions") {
                for (key, declaration) in declared {
                    extensions.insert(key.clone(), declaration);
                }
            }
        }

        let source = input_obj
            .get("source")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        match by_source.get(source) {
            None => errors.push(ValidationError::new("/source", "unregistered_source")),
            Some(profile) => {
                let mut prefixes = Vec::new();
                if let Some(serde_json::Value::Array(list)) = profile.get("code_prefixes") {
                    for item in list {
                        if let Some(prefix) = item.as_str() {
                            prefixes.push(prefix.to_string());
                        }
                    }
                }
                prefixes.push(format!("{}_", source.to_uppercase()));
                if let Some(code) = input_obj.get("code").and_then(serde_json::Value::as_str) {
                    if !prefixes.iter().any(|prefix| code.starts_with(prefix)) {
                        errors.push(ValidationError::new("/code", "namespace"));
                    }
                }
            }
        }

        for (prefix, container) in [
            ("/metadata", input_obj.get("metadata")),
            ("/location", input_obj.get("location")),
        ] {
            if let Some(serde_json::Value::Object(fields)) = container {
                check_extension_fields(prefix, fields, &extensions, &mut errors);
            }
        }

        errors
    }

    fn validate_node(
        &self,
        schema: &serde_json::Value,
        value: &serde_json::Value,
        pointer: &str,
        root: &serde_json::Value,
        errors: &mut Vec<ValidationError>,
    ) {
        let Some(schema_obj) = schema.as_object() else {
            return;
        };

        if let Some(reference) = schema_obj.get("$ref").and_then(serde_json::Value::as_str) {
            if let Some(fragment) = reference.strip_prefix('#') {
                if let Some(target_schema) = resolve_fragment(root, fragment) {
                    self.validate_node(target_schema, value, pointer, root, errors);
                }
            } else if let Some(target_schema) = self.files.get(reference) {
                self.validate_node(target_schema, value, pointer, target_schema, errors);
            }
            return;
        }

        if let Some(schema_type) = schema_obj.get("type") {
            let matches = match schema_type {
                serde_json::Value::String(single) => type_matches(single, value),
                serde_json::Value::Array(types) => types
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .any(|candidate| type_matches(candidate, value)),
                _ => true,
            };
            if !matches {
                errors.push(ValidationError::new(pointer, "type"));
                return;
            }
        }

        if let Some(serde_json::Value::Array(allowed)) = schema_obj.get("enum") {
            if !allowed.contains(value) {
                errors.push(ValidationError::new(pointer, "enum"));
            }
        }

        if let serde_json::Value::Object(map) = value {
            self.validate_object(schema_obj, map, pointer, root, errors);
        }

        if let (serde_json::Value::Array(items), Some(item_schema)) =
            (value, schema_obj.get("items"))
        {
            if item_schema.is_object() {
                for (index, item) in items.iter().enumerate() {
                    self.validate_node(
                        item_schema,
                        item,
                        &format!("{pointer}/{index}"),
                        root,
                        errors,
                    );
                }
            }
        }

        if let serde_json::Value::String(text) = value {
            if let Some(min_length) = schema_obj
                .get("minLength")
                .and_then(serde_json::Value::as_u64)
            {
                if (text.chars().count() as u64) < min_length {
                    errors.push(ValidationError::new(pointer, "minLength"));
                }
            }
            if let Some(pattern) = schema_obj
                .get("pattern")
                .and_then(serde_json::Value::as_str)
            {
                if !pattern_matches(pattern, text) {
                    errors.push(ValidationError::new(pointer, "pattern"));
                }
            }
            if schema_obj.get("format").and_then(serde_json::Value::as_str) == Some("date-time")
                && !is_rfc3339(text)
            {
                errors.push(ValidationError::new(pointer, "format"));
            }
        }

        if let serde_json::Value::Number(number) = value {
            if let Some(minimum) = schema_obj
                .get("minimum")
                .and_then(serde_json::Value::as_f64)
            {
                if number.as_f64().is_some_and(|value| value < minimum) {
                    errors.push(ValidationError::new(pointer, "minimum"));
                }
            }
            if let Some(maximum) = schema_obj
                .get("maximum")
                .and_then(serde_json::Value::as_f64)
            {
                if number.as_f64().is_some_and(|value| value > maximum) {
                    errors.push(ValidationError::new(pointer, "maximum"));
                }
            }
        }
    }

    fn validate_object(
        &self,
        schema: &serde_json::Map<String, serde_json::Value>,
        value: &serde_json::Map<String, serde_json::Value>,
        pointer: &str,
        root: &serde_json::Value,
        errors: &mut Vec<ValidationError>,
    ) {
        if let Some(min_properties) = schema
            .get("minProperties")
            .and_then(serde_json::Value::as_u64)
        {
            if (value.len() as u64) < min_properties {
                errors.push(ValidationError::new(pointer, "minProperties"));
            }
        }
        if let Some(serde_json::Value::Array(required)) = schema.get("required") {
            for property in required.iter().filter_map(serde_json::Value::as_str) {
                if !value.contains_key(property) {
                    errors.push(ValidationError::new(
                        format!("{pointer}/{property}"),
                        "required",
                    ));
                }
            }
        }
        let properties = schema
            .get("properties")
            .and_then(serde_json::Value::as_object);
        if let Some(properties) = properties {
            for (property, property_schema) in properties {
                if let Some(sub_value) = value.get(property) {
                    self.validate_node(
                        property_schema,
                        sub_value,
                        &format!("{pointer}/{property}"),
                        root,
                        errors,
                    );
                }
            }
        }
        match schema.get("additionalProperties") {
            Some(serde_json::Value::Bool(false)) => {
                for key in value.keys() {
                    if !properties.is_some_and(|props| props.contains_key(key)) {
                        errors.push(ValidationError::new(
                            format!("{pointer}/{key}"),
                            "additionalProperties",
                        ));
                    }
                }
            }
            Some(extra @ serde_json::Value::Object(_)) => {
                for (key, sub_value) in value {
                    if properties.is_some_and(|props| props.contains_key(key)) {
                        continue;
                    }
                    self.validate_node(extra, sub_value, &format!("{pointer}/{key}"), root, errors);
                }
            }
            _ => {}
        }
    }
}

/// Resolve a code to its profile/dictionary code entry: the code itself when
/// declared, otherwise an entry whose `aliases` list contains it.
pub(crate) fn resolve_code_entry<'a>(
    codes: &'a serde_json::Map<String, serde_json::Value>,
    code: &str,
) -> Option<&'a serde_json::Value> {
    if let Some(entry) = codes.get(code) {
        return Some(entry);
    }
    for entry in codes.values() {
        if let Some(serde_json::Value::Array(aliases)) = entry.get("aliases") {
            if aliases.iter().any(|alias| alias.as_str() == Some(code)) {
                return Some(entry);
            }
        }
    }
    None
}

/// Check the extension-keyed fields of a registry-checked object (a
/// diagnostic's `metadata` or `location`) against the merged extension
/// declarations: every `<profile>.<attribute>` key must be declared and its
/// JSON value must match the declared `type`. Plain (unnamespaced) fields are
/// free-form and never rejected.
fn check_extension_fields(
    pointer_prefix: &str,
    fields: &serde_json::Map<String, serde_json::Value>,
    extensions: &BTreeMap<String, &serde_json::Value>,
    errors: &mut Vec<ValidationError>,
) {
    for (key, value) in fields {
        if !is_extension_key(key) {
            continue;
        }
        match extensions.get(key) {
            None => errors.push(ValidationError::new(
                format!("{pointer_prefix}/{key}"),
                "undeclared_extension",
            )),
            Some(declaration) => {
                let declared_type = declaration
                    .get("type")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                if !type_matches(declared_type, value) {
                    errors.push(ValidationError::new(
                        format!("{pointer_prefix}/{key}"),
                        "type",
                    ));
                }
            }
        }
    }
}

fn profile_lint(profile: &serde_json::Value) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    let Some(profile_obj) = profile.as_object() else {
        return errors;
    };

    let name = profile_obj
        .get("profile")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let source = profile_obj
        .get("source")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");

    let mut prefixes: Vec<String> = Vec::new();
    if let Some(serde_json::Value::Array(list)) = profile_obj.get("code_prefixes") {
        for item in list {
            if let Some(prefix) = item.as_str() {
                prefixes.push(prefix.to_string());
            }
        }
    }
    prefixes.push(format!("{}_", source.to_uppercase()));

    if let Some(serde_json::Value::Object(codes)) = profile_obj.get("codes") {
        for code in codes.keys() {
            if !prefixes.iter().any(|prefix| code.starts_with(prefix)) {
                errors.push(ValidationError::new(format!("/codes/{code}"), "namespace"));
            }
        }
    }

    if let Some(serde_json::Value::Object(extensions)) = profile_obj.get("extensions") {
        for key in extensions.keys() {
            if !is_profile_extension_key(key, name) {
                errors.push(ValidationError::new(
                    format!("/extensions/{key}"),
                    "namespace",
                ));
            }
        }
    }

    if let Some(serde_json::Value::Array(channels)) = profile_obj.get("channels") {
        for (index, channel) in channels.iter().enumerate() {
            let Some(channel_obj) = channel.as_object() else {
                continue;
            };
            if let Some(channel_name) = channel_obj.get("name").and_then(serde_json::Value::as_str)
            {
                let first = channel_name.split('.').next().unwrap_or("");
                if first != source && first != name {
                    errors.push(ValidationError::new(
                        format!("/channels/{index}/name"),
                        "namespace",
                    ));
                }
            }
            if let Some(serde_json::Value::String(channel_source)) = channel_obj.get("source") {
                if channel_source != source {
                    errors.push(ValidationError::new(
                        format!("/channels/{index}/source"),
                        "const",
                    ));
                }
            }
        }
    }

    errors
}

fn resolve_fragment<'a>(
    root: &'a serde_json::Value,
    fragment: &str,
) -> Option<&'a serde_json::Value> {
    let mut node = root;
    for raw in fragment.split('/').filter(|part| !part.is_empty()) {
        let token = raw.replace("~1", "/").replace("~0", "~");
        node = node.as_object()?.get(&token)?;
    }
    Some(node)
}

fn type_matches(schema_type: &str, value: &serde_json::Value) -> bool {
    match schema_type {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => true,
    }
}

fn pattern_matches(pattern: &str, value: &str) -> bool {
    regex::Regex::new(pattern).is_ok_and(|compiled| compiled.is_match(value))
}

fn is_rfc3339(value: &str) -> bool {
    static DATE_TIME: OnceLock<regex::Regex> = OnceLock::new();
    DATE_TIME
        .get_or_init(|| {
            regex::Regex::new(
                r"^[0-9]{4}-[0-9]{2}-[0-9]{2}[Tt][0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]+)?(?:[Zz]|[+-][0-9]{2}:[0-9]{2})$",
            )
            .expect("date-time regex compiles")
        })
        .is_match(value)
}

fn is_attr_name(value: &str) -> bool {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {
            chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        }
        _ => false,
    }
}

fn is_extension_key(key: &str) -> bool {
    match key.split_once('.') {
        Some((prefix, attribute)) => is_attr_name(prefix) && is_attr_name(attribute),
        None => false,
    }
}

fn is_profile_extension_key(key: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    key.strip_prefix(name)
        .and_then(|rest| rest.strip_prefix('.'))
        .is_some_and(is_attr_name)
}
