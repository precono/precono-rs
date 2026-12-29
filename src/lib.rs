//! # Precono
//!
//! Precono is the shared core data model for harmonized diagnostics and
//! logging channels in multi-library toolchains. This crate is the Rust engine:
//!
//! * typed serde models for [`Diagnostic`], [`Location`], [`Channel`],
//!   [`LogEvent`] and [`Diagnostics`];
//! * schema-driven validation against the JSON Schema contract embedded from
//!   the [`precono-schema`](https://github.com/precono/precono-schema)
//!   repository (the same schema every other runtime uses);
//! * parse / serialize with `schema_version` defaults and unknown-field
//!   preservation in `unmapped`;
//! * profile fragment lint and profile-registry validation (code namespace
//!   ownership, metadata and Location extension declarations);
//! * newline-delimited JSON streams for diagnostics and log events
//!   ([`Diagnostics::to_jsonl`] / [`Diagnostics::from_jsonl`],
//!   [`LogEvent::to_jsonl`] / [`LogEvent::from_jsonl`]).
//!
//! The name comes from Latin *praeco* — herald.

pub mod canonical;
pub mod channel;
pub mod diagnostic;
pub mod diagnostics;
pub mod error;
pub mod jsonl;
pub mod level;
pub mod location;
pub mod log_event;
pub mod position;
pub mod range;
pub mod registry;
pub mod related_diagnostic;
pub mod schema;
pub mod severity;
pub mod status;

pub use canonical::canonical_json;
pub use channel::Channel;
pub use diagnostic::Diagnostic;
pub use diagnostics::Diagnostics;
pub use error::{ValidationError, ValidationErrors};
pub use level::Level;
pub use location::Location;
pub use log_event::LogEvent;
pub use position::Position;
pub use range::Range;
pub use registry::Registry;
pub use related_diagnostic::RelatedDiagnostic;
pub use schema::SchemaSet;
pub use severity::Severity;
pub use status::Status;

/// The Precono schema version this crate implements.
pub const SCHEMA_VERSION: &str = "0.2.0";

/// The shared schema vocabulary, loaded once on first use.
pub fn schema() -> &'static SchemaSet {
    static SET: std::sync::OnceLock<SchemaSet> = std::sync::OnceLock::new();
    SET.get_or_init(SchemaSet::new)
}

/// Validate a JSON value against a Precono target schema.
///
/// `target` is one of `diagnostic`, `location`, `channel`, `log_event`,
/// `diagnostics` or `profile`.
pub fn validate(target: &str, input: &serde_json::Value) -> Vec<ValidationError> {
    schema().validate_target(target, input)
}

/// Validate a profile fragment: metaschema validation plus namespace
/// ownership lint rules.
pub fn validate_profile(profile: &serde_json::Value) -> Vec<ValidationError> {
    schema().validate_profile(profile)
}

/// Validate a message against a list of registered profile fragments:
/// source ownership, code namespace and metadata and Location extension
/// declarations.
pub fn validate_with_registry(
    target: &str,
    input: &serde_json::Value,
    profiles: &[serde_json::Value],
) -> Vec<ValidationError> {
    let mut errors = validate(target, input);
    errors.extend(schema().registry_errors(target, input, profiles));
    errors
}
