//! Report projections shared by `precono report` and `preconod` sinks.

use crate::agent::to_agent_context;
use crate::canonical::canonical_json;
use crate::ci_outputs::{to_checkstyle, to_codeclimate, to_github_annotations, to_junit};
use crate::diagnostic::Diagnostic;
use crate::diagnostics::Diagnostics;
use crate::otlp_proto::otlp_protobuf;
use crate::projections::{to_otlp, to_sarif};
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportFormat {
    Text,
    Agent,
    GithubAnnotations,
    Junit,
    Checkstyle,
    Codeclimate,
    Sarif,
    OtlpJson,
    OtlpProto,
}

impl ReportFormat {
    pub const NAMES: [&'static str; 9] = [
        "text",
        "agent",
        "github-annotations",
        "junit",
        "checkstyle",
        "codeclimate",
        "sarif",
        "otlp-json",
        "otlp-proto",
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ReportFormat::Text => "text",
            ReportFormat::Agent => "agent",
            ReportFormat::GithubAnnotations => "github-annotations",
            ReportFormat::Junit => "junit",
            ReportFormat::Checkstyle => "checkstyle",
            ReportFormat::Codeclimate => "codeclimate",
            ReportFormat::Sarif => "sarif",
            ReportFormat::OtlpJson => "otlp-json",
            ReportFormat::OtlpProto => "otlp-proto",
        }
    }
}

impl FromStr for ReportFormat {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "text" => Ok(ReportFormat::Text),
            "agent" => Ok(ReportFormat::Agent),
            "github-annotations" => Ok(ReportFormat::GithubAnnotations),
            "junit" => Ok(ReportFormat::Junit),
            "checkstyle" => Ok(ReportFormat::Checkstyle),
            "codeclimate" => Ok(ReportFormat::Codeclimate),
            "sarif" => Ok(ReportFormat::Sarif),
            "otlp-json" => Ok(ReportFormat::OtlpJson),
            "otlp-proto" => Ok(ReportFormat::OtlpProto),
            other => Err(format!(
                "unknown report format `{other}`; expected one of: {}",
                ReportFormat::NAMES.join(", ")
            )),
        }
    }
}

pub fn diagnostics_payload(diagnostics: &[Diagnostic]) -> Diagnostics {
    Diagnostics {
        schema_version: crate::SCHEMA_VERSION.to_string(),
        diagnostics: diagnostics.to_vec(),
        provenance: None,
        jsonld_context: None,
        jsonld_type: None,
        jsonld_id: None,
        unmapped: Default::default(),
    }
}

/// Render diagnostics in a report format. Text/JSON formats end with a
/// newline; `otlp-proto` returns raw protobuf bytes.
pub fn render_report(
    format: ReportFormat,
    diagnostics: &[Diagnostic],
    budget: Option<u64>,
) -> Result<Vec<u8>, String> {
    let values: Vec<serde_json::Value> = diagnostics.iter().map(|item| item.to_value()).collect();
    let payload = diagnostics_payload(diagnostics);
    let text = match format {
        ReportFormat::Text => {
            let mut text = String::new();
            for diagnostic in diagnostics {
                text.push_str(&format!(
                    "{} {}: {}\n",
                    diagnostic.severity, diagnostic.code, diagnostic.message
                ));
            }
            text
        }
        ReportFormat::Agent => to_agent_context(&values, budget),
        ReportFormat::GithubAnnotations => to_github_annotations(&values),
        ReportFormat::Junit => to_junit(&values),
        ReportFormat::Checkstyle => to_checkstyle(&values),
        ReportFormat::Codeclimate => to_codeclimate(&values),
        ReportFormat::Sarif => {
            let mut text = serde_json::to_string(&to_sarif(&payload))
                .map_err(|error| format!("cannot serialize SARIF: {error}"))?;
            text.push('\n');
            text
        }
        ReportFormat::OtlpJson => {
            let mut text = serde_json::to_string(&to_otlp(&payload))
                .map_err(|error| format!("cannot serialize OTLP JSON: {error}"))?;
            text.push('\n');
            text
        }
        ReportFormat::OtlpProto => return Ok(otlp_protobuf(&payload)),
    };
    Ok(text.into_bytes())
}

/// Canonical JSON helper used by report formats that produce single JSON
/// values; kept public for callers that want deterministic serialization.
pub fn canonical_report_json(value: &serde_json::Value) -> String {
    canonical_json(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostic::Diagnostic;
    use serde_json::json;

    #[test]
    fn parses_all_formats() {
        for name in ReportFormat::NAMES {
            let format = ReportFormat::from_str(name).unwrap();
            assert_eq!(format.as_str(), name);
        }
        assert!(ReportFormat::from_str("unknown").is_err());
    }

    #[test]
    fn renders_agent_context() {
        let diagnostic = Diagnostic::from_value(&json!({
            "code": "ACME_PARSE_ERROR",
            "severity": "error",
            "message": "boom",
            "source": "acme"
        }))
        .unwrap();
        let bytes = render_report(ReportFormat::Agent, &[diagnostic], Some(100)).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("ACME_PARSE_ERROR"), "{text}");
    }
}
