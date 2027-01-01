#![forbid(unsafe_code)]

//! # Precono
//!
//! Precono is the shared core data model for harmonized diagnostics and
//! logging channels in multi-library toolchains. This crate is the Rust engine:
//!
//! * typed serde models for [`Diagnostic`], [`Location`], [`Channel`],
//!   [`LogEvent`], [`Diagnostics`], [`Provenance`] and [`StreamEnvelope`];
//! * schema-driven validation against the JSON Schema contract embedded from
//!   the [`precono-schema`](https://github.com/precono/precono-schema)
//!   repository (the same schema every other runtime uses);
//! * parse / serialize with `schema_version` defaults and unknown-field
//!   preservation in `unmapped`;
//! * profile fragment lint and profile-registry validation (code namespace
//!   ownership, metadata and Location extension declarations) in normal and
//!   strict (unknown/deprecated code) modes;
//! * policy parsing and evaluation ([`parse_policy`], [`evaluate_policy`],
//!   [`apply_policy`]);
//! * derived computations: content keys ([`content_key`]), baselines
//!   ([`Baseline`]), multiplicity escalation ([`escalate_multiplicity`]),
//!   profile digests ([`profile_digest`]) and in-toto attestations
//!   ([`attestation`]);
//! * export projections: [`to_sarif`], [`to_lsp`], [`to_lsp_code_actions`],
//!   [`to_otlp`];
//! * stream helpers: [`encode_stream`], [`decode_stream`],
//!   [`sink_from_env`], [`correlation_id_from_env`];
//! * classification / redaction helpers ([`Classification`],
//!   [`Applicability`]);
//! * newline-delimited JSON streams for diagnostics and log events
//!   ([`Diagnostics::to_jsonl`] / [`Diagnostics::from_jsonl`],
//!   [`LogEvent::to_jsonl`] / [`LogEvent::from_jsonl`]).
//!
//! The name comes from Latin *praeco* — herald.

// Allow the shared CLI support helper (included by the binaries and, for unit
// tests, by this crate) to refer to the crate as `::precono`.
extern crate self as precono;

pub mod agent;
pub mod canonical;
pub mod channel;
pub mod ci_outputs;
pub mod classification;
pub mod config;
pub mod datetime;
pub mod derived;
pub mod diagnostic;
pub mod diagnostics;
pub mod diff;
pub mod error;
pub mod federation;
pub mod fix;
pub mod fixes;
pub mod jsonl;
pub mod level;
pub mod location;
pub mod log_event;
pub mod migrate;
pub mod otlp_proto;
pub mod policy;
pub mod position;
pub mod projections;
pub mod provenance;
pub mod range;
pub mod registry;
pub mod related_diagnostic;
pub mod report;
pub mod runner;
pub mod sarif;
pub mod schema;
pub mod severity;
pub mod sha256;
pub mod status;
pub mod stream;
pub mod stream_envelope;
pub mod workspace;

pub use agent::to_agent_context;
pub use canonical::canonical_json;
pub use channel::Channel;
pub use ci_outputs::{to_checkstyle, to_codeclimate, to_github_annotations, to_junit};
pub use classification::{
    apply_classification_boundary_value, effective_classification, redact_content_fields,
    resolve_classification, RedactionMode,
};
pub use classification::{Applicability, Classification};
pub use config::{AdapterConfig, CheckConfig, ProjectConfig, DEFAULT_CONFIG_RELATIVE};
pub use derived::{
    attestation, content_key, escalate_multiplicity, filter_by_artifacts, profile_digest, Baseline,
    BaselineDiff,
};
pub use diagnostic::Diagnostic;
pub use diagnostics::Diagnostics;
pub use diff::unified_diff;
pub use error::{ValidationError, ValidationErrors};
pub use federation::{negotiate_schema, profile_trust, ProfileTrust};
pub use fix::{Fix, FixEdit};
pub use fixes::{apply_fixes, FixApplyResult};
pub use level::Level;
pub use location::Location;
pub use log_event::LogEvent;
pub use migrate::migrate;
pub use otlp_proto::{otlp_protobuf, OTLP_SCHEMA_URL};
pub use policy::{
    apply_policy, evaluate_policy, parse_filter, parse_policy, parse_routing, Decision, Filter,
    Policy, Routing, Selector,
};
pub use position::Position;
pub use projections::{to_lsp, to_lsp_code_actions, to_otlp, to_sarif};
pub use provenance::{InputDigest, Provenance, ProvenanceTool};
pub use range::Range;
pub use registry::{describe_profile, Registry};
pub use related_diagnostic::RelatedDiagnostic;
pub use report::{render_report, ReportFormat};
pub use runner::{
    parse_github_annotations, parse_preset_output, run_check, run_command, CheckRun,
    CommandCapture, OutputStream, RunLimits,
};
pub use sarif::from_sarif;
pub use schema::{embedded_schema_source, SchemaSet, EMBEDDED_SCHEMA_TARGETS};
pub use severity::Severity;
pub use status::Status;
pub use stream::{correlation_id_from_env, decode_stream, encode_stream, sink_from_env};
pub use stream_envelope::{Message, StreamEnvelope};

/// The Precono schema version this crate implements.
pub const SCHEMA_VERSION: &str = "0.3.0";

/// The shared schema vocabulary, loaded once on first use.
pub fn schema() -> &'static SchemaSet {
    static SET: std::sync::OnceLock<SchemaSet> = std::sync::OnceLock::new();
    SET.get_or_init(SchemaSet::new)
}

/// Validate a JSON value against a Precono target schema.
///
/// `target` is one of `diagnostic`, `location`, `channel`, `log_event`,
/// `diagnostics`, `provenance`, `stream_envelope`, `policy` or `profile`.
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

/// Validate a message against registered profile fragments in strict mode:
/// everything [`validate_with_registry`] checks plus `unknown_code` and
/// `deprecated_code` for diagnostics whose source profile declares a
/// non-empty `codes` map.
pub fn validate_with_registry_strict(
    target: &str,
    input: &serde_json::Value,
    profiles: &[serde_json::Value],
) -> Vec<ValidationError> {
    let mut errors = validate_with_registry(target, input, profiles);
    errors.extend(schema().registry_strict_errors(target, input, profiles));
    errors
}

/// CLI support helpers: compiled only for unit tests (the binaries include
/// the same file directly).
#[cfg(test)]
#[path = "cli_support.rs"]
mod cli_support;
