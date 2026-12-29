//! Portable policy documents: selector grammar, filter/routing expressions,
//! deterministic policy evaluation and budget application.
//!
//! See the testsuite README ("Policy evaluation") for the exact semantics.

use crate::datetime::parse_rfc3339;
use crate::error::{ValidationError, ValidationErrors};
use crate::level::Level;
use crate::severity::Severity;
use crate::sha256::sha256;
use serde::Serialize;
use serde_json::{Map, Value};
use std::sync::OnceLock;

/// One segment of a selector: `*` or a literal name segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectorSegment {
    Wildcard,
    Literal(String),
}

/// A dot-separated selector such as `relaton.*` or `STANDOC_38`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selector {
    segments: Vec<SelectorSegment>,
}

impl Selector {
    /// Parse a selector: one or more `.`-separated segments, each `*` or a
    /// literal matching `[A-Za-z_][A-Za-z0-9_]*`.
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.is_empty() {
            return Err("selector is empty".to_string());
        }
        let mut segments = Vec::new();
        for part in text.split('.') {
            if part == "*" {
                segments.push(SelectorSegment::Wildcard);
            } else if is_selector_literal(part) {
                segments.push(SelectorSegment::Literal(part.to_string()));
            } else {
                return Err(format!("invalid selector segment: {part:?}"));
            }
        }
        Ok(Self { segments })
    }

    pub fn segment_count(&self) -> usize {
        self.segments.len()
    }

    /// Whether the selector matches a dot-separated name: the selector has no
    /// more segments than the name and each segment is `*` or equal.
    pub fn matches_name(&self, name: &str) -> bool {
        let name_segments: Vec<&str> = name.split('.').collect();
        if self.segments.len() > name_segments.len() {
            return false;
        }
        self.segments.iter().zip(name_segments.iter()).all(
            |(selector, name_segment)| match selector {
                SelectorSegment::Wildcard => true,
                SelectorSegment::Literal(literal) => literal == name_segment,
            },
        )
    }

    /// Whether the selector matches any of a message's candidate names.
    pub fn matches_candidates(&self, candidates: &[String]) -> bool {
        candidates.iter().any(|name| self.matches_name(name))
    }
}

fn is_selector_literal(part: &str) -> bool {
    let mut chars = part.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {
            chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        }
        _ => false,
    }
}

/// One `selector=level` filter rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterRule {
    pub selector: Selector,
    pub level: Level,
}

/// A parsed filter expression: comma-separated `selector=level` rules.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Filter {
    pub rules: Vec<FilterRule>,
}

/// One `selector=>sink` routing rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutingRule {
    pub selector: Selector,
    pub sink: String,
}

/// A parsed routing expression: comma-separated `selector=>sink` rules.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Routing {
    pub rules: Vec<RoutingRule>,
}

/// A severity escalation rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Escalation {
    pub selector: Selector,
    pub severity: Severity,
}

/// An expiring suppression rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suppression {
    pub selector: Selector,
    pub owner: String,
    pub expires: String,
    pub reason: Option<String>,
}

/// A parsed, grammar-checked policy document.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Policy {
    pub schema_version: String,
    pub filter: Option<Filter>,
    pub routing: Option<Routing>,
    pub escalations: Vec<Escalation>,
    pub suppressions: Vec<Suppression>,
    pub sampling: Option<f64>,
    pub budget: Option<u64>,
}

/// The outcome of evaluating a policy for one message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Decision {
    pub emit: bool,
    pub sinks: Vec<String>,
    pub severity: Option<String>,
    pub reason: Option<String>,
}

impl Decision {
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("precono policy decision serializes")
    }
}

fn syntax_error(pointer: &str, message: impl Into<String>) -> ValidationErrors {
    ValidationErrors(vec![
        ValidationError::new(pointer, "syntax").with_message(message)
    ])
}

fn prefix_pointer(prefix: &str, error: ValidationError) -> ValidationError {
    ValidationError {
        pointer: format!("{prefix}{}", error.pointer),
        keyword: error.keyword,
        message: error.message,
    }
}

/// Parse a filter expression (`selector=level`, comma-separated).
pub fn parse_filter(expr: &str) -> Result<Filter, ValidationErrors> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Err(syntax_error("", "filter expression is empty"));
    }
    let mut rules = Vec::new();
    for raw in trimmed.split(',') {
        let rule = raw.trim();
        if rule.is_empty() {
            return Err(syntax_error("", "empty filter rule"));
        }
        let Some((selector_text, level_text)) = rule.split_once('=') else {
            return Err(syntax_error(
                "",
                format!("filter rule must be selector=level: {rule:?}"),
            ));
        };
        let selector =
            Selector::parse(selector_text.trim()).map_err(|message| syntax_error("", message))?;
        let level = level_text
            .trim()
            .parse::<Level>()
            .map_err(|message| syntax_error("", format!("invalid filter level: {message}")))?;
        rules.push(FilterRule { selector, level });
    }
    Ok(Filter { rules })
}

fn sink_pattern() -> &'static regex::Regex {
    static SINK: OnceLock<regex::Regex> = OnceLock::new();
    SINK.get_or_init(|| regex::Regex::new(r"^[a-z][a-z0-9+.\-]*://").expect("sink regex compiles"))
}

/// Parse a routing expression (`selector=>sink`, comma-separated).
pub fn parse_routing(expr: &str) -> Result<Routing, ValidationErrors> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Err(syntax_error("", "routing expression is empty"));
    }
    let mut rules = Vec::new();
    for raw in trimmed.split(',') {
        let rule = raw.trim();
        if rule.is_empty() {
            return Err(syntax_error("", "empty routing rule"));
        }
        let Some((selector_text, sink_text)) = rule.split_once("=>") else {
            return Err(syntax_error(
                "",
                format!("routing rule must be selector=>sink: {rule:?}"),
            ));
        };
        let selector =
            Selector::parse(selector_text.trim()).map_err(|message| syntax_error("", message))?;
        let sink = sink_text.trim();
        if !sink_pattern().is_match(sink) {
            return Err(syntax_error("", format!("invalid routing sink: {sink:?}")));
        }
        rules.push(RoutingRule {
            selector,
            sink: sink.to_string(),
        });
    }
    Ok(Routing { rules })
}

/// Validate `doc` against `policy.schema.json`, check the `filter`/`routing`
/// grammar and selector syntax, and return the parsed policy.
pub fn parse_policy(doc: &Value) -> Result<Policy, ValidationErrors> {
    let violations = crate::validate("policy", doc);
    if !violations.is_empty() {
        return Err(ValidationErrors(violations));
    }
    let object = doc.as_object().expect("validated policy is an object");

    let filter = match object.get("filter") {
        Some(Value::String(expr)) => Some(parse_filter(expr).map_err(|errors| {
            ValidationErrors(
                errors
                    .0
                    .into_iter()
                    .map(|error| prefix_pointer("/filter", error))
                    .collect(),
            )
        })?),
        _ => None,
    };

    let routing = match object.get("routing") {
        Some(Value::String(expr)) => Some(parse_routing(expr).map_err(|errors| {
            ValidationErrors(
                errors
                    .0
                    .into_iter()
                    .map(|error| prefix_pointer("/routing", error))
                    .collect(),
            )
        })?),
        _ => None,
    };

    let mut escalations = Vec::new();
    if let Some(Value::Array(items)) = object.get("escalations") {
        for (index, item) in items.iter().enumerate() {
            let item_object = item.as_object().expect("validated escalation object");
            let selector_text = item_object["selector"]
                .as_str()
                .expect("validated escalation selector");
            let selector = Selector::parse(selector_text).map_err(|message| {
                ValidationErrors(vec![ValidationError::new(
                    format!("/escalations/{index}/selector"),
                    "syntax",
                )
                .with_message(message)])
            })?;
            let severity = item_object["severity"]
                .as_str()
                .expect("validated escalation severity")
                .parse::<Severity>()
                .map_err(|message| {
                    ValidationErrors(vec![ValidationError::new(
                        format!("/escalations/{index}/severity"),
                        "enum",
                    )
                    .with_message(message)])
                })?;
            escalations.push(Escalation { selector, severity });
        }
    }

    let mut suppressions = Vec::new();
    if let Some(Value::Array(items)) = object.get("suppressions") {
        for (index, item) in items.iter().enumerate() {
            let item_object = item.as_object().expect("validated suppression object");
            let selector_text = item_object["selector"]
                .as_str()
                .expect("validated suppression selector");
            let selector = Selector::parse(selector_text).map_err(|message| {
                ValidationErrors(vec![ValidationError::new(
                    format!("/suppressions/{index}/selector"),
                    "syntax",
                )
                .with_message(message)])
            })?;
            suppressions.push(Suppression {
                selector,
                owner: item_object["owner"]
                    .as_str()
                    .expect("validated suppression owner")
                    .to_owned(),
                expires: item_object["expires"]
                    .as_str()
                    .expect("validated suppression expires")
                    .to_owned(),
                reason: item_object
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            });
        }
    }

    let sampling = object
        .get("sampling")
        .and_then(|value| value.get("rate"))
        .and_then(Value::as_f64);
    let budget = object
        .get("budget")
        .and_then(|value| value.get("max"))
        .and_then(Value::as_u64);

    Ok(Policy {
        schema_version: object
            .get("schema_version")
            .and_then(Value::as_str)
            .unwrap_or(crate::SCHEMA_VERSION)
            .to_owned(),
        filter,
        routing,
        escalations,
        suppressions,
        sampling,
        budget,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MessageKind {
    Diagnostic,
    LogEvent,
    Channel,
    Other,
}

fn message_object(message: &Value) -> Map<String, Value> {
    message.as_object().cloned().unwrap_or_default()
}

fn message_kind(object: &Map<String, Value>) -> MessageKind {
    if object.contains_key("diagnostics") {
        MessageKind::Other
    } else if object.contains_key("channel") {
        MessageKind::LogEvent
    } else if object.contains_key("name")
        && object.contains_key("level")
        && object.contains_key("source")
    {
        MessageKind::Channel
    } else if object.contains_key("code") || object.contains_key("severity") {
        MessageKind::Diagnostic
    } else {
        MessageKind::Other
    }
}

fn candidate_names(object: &Map<String, Value>, kind: MessageKind) -> Vec<String> {
    let mut names = Vec::new();
    match kind {
        MessageKind::Diagnostic => {
            for field in ["code", "source"] {
                if let Some(value) = object.get(field).and_then(Value::as_str) {
                    names.push(value.to_string());
                }
            }
        }
        MessageKind::LogEvent => {
            if let Some(channel) = object.get("channel").and_then(Value::as_str) {
                names.push(channel.to_string());
                if let Some(first) = channel.split('.').next() {
                    names.push(first.to_string());
                }
            }
        }
        MessageKind::Channel => {
            for field in ["name", "source"] {
                if let Some(value) = object.get(field).and_then(Value::as_str) {
                    names.push(value.to_string());
                }
            }
        }
        MessageKind::Other => {}
    }
    names
}

fn select_most_specific<'a, T>(
    candidates: &[String],
    entries: impl IntoIterator<Item = (&'a Selector, &'a T)>,
) -> Option<&'a T> {
    let mut best: Option<(usize, &'a T)> = None;
    for (selector, item) in entries {
        if !selector.matches_candidates(candidates) {
            continue;
        }
        let count = selector.segment_count();
        match best {
            Some((best_count, _)) if count < best_count => {}
            _ => best = Some((count, item)),
        }
    }
    best.map(|(_, item)| item)
}

fn severity_rank(severity: Severity) -> u8 {
    match severity {
        Severity::Hint => 0,
        Severity::Info => 1,
        Severity::Warning => 2,
        Severity::Error => 3,
    }
}

fn level_rank(level: Level) -> u8 {
    match level {
        Level::Trace => 0,
        Level::Debug => 1,
        Level::Info => 2,
        Level::Warn => 3,
        Level::Error => 4,
        Level::Fatal => 5,
    }
}

/// Evaluate a parsed policy against one message at instant `now` (RFC 3339).
///
/// Order of checks: escalation, filter, suppression, sampling. `reason` is
/// the first failing check (`"filter"`, `"suppression"`, `"sampling"`) or
/// `None` when emitted; `severity` and `sinks` are still reported when
/// `emit` is false.
pub fn evaluate_policy(policy: &Policy, message: &Value, now: &str) -> Decision {
    let object = message_object(message);
    let kind = message_kind(&object);
    let candidates = candidate_names(&object, kind);

    let mut effective_severity: Option<Severity> = if kind == MessageKind::Diagnostic {
        object
            .get("severity")
            .and_then(Value::as_str)
            .and_then(|raw| raw.parse::<Severity>().ok())
    } else {
        None
    };

    if kind == MessageKind::Diagnostic {
        if let Some(current) = effective_severity {
            if let Some(escalation) = select_most_specific(
                &candidates,
                policy
                    .escalations
                    .iter()
                    .map(|entry| (&entry.selector, entry)),
            ) {
                if severity_rank(escalation.severity) > severity_rank(current) {
                    effective_severity = Some(escalation.severity);
                }
            }
        }
    }

    let sinks = policy
        .routing
        .as_ref()
        .and_then(|routing| {
            select_most_specific(
                &candidates,
                routing.rules.iter().map(|rule| (&rule.selector, rule)),
            )
        })
        .map(|rule| vec![rule.sink.clone()])
        .unwrap_or_default();

    let mut reason: Option<&'static str> = None;

    if kind == MessageKind::Diagnostic || kind == MessageKind::LogEvent {
        let effective_level: Option<Level> = match kind {
            MessageKind::Diagnostic => effective_severity.map(|severity| match severity {
                Severity::Hint => Level::Debug,
                Severity::Info => Level::Info,
                Severity::Warning => Level::Warn,
                Severity::Error => Level::Error,
            }),
            MessageKind::LogEvent => object
                .get("level")
                .and_then(Value::as_str)
                .and_then(|raw| raw.parse::<Level>().ok()),
            _ => None,
        };
        if let (Some(level), Some(filter)) = (effective_level, policy.filter.as_ref()) {
            if let Some(rule) = select_most_specific(
                &candidates,
                filter.rules.iter().map(|rule| (&rule.selector, rule)),
            ) {
                if level_rank(rule.level) > level_rank(level) {
                    reason = Some("filter");
                }
            }
        }
    }

    if reason.is_none() {
        let now_instant = parse_rfc3339(now);
        let suppressed = policy.suppressions.iter().any(|suppression| {
            if !suppression.selector.matches_candidates(&candidates) {
                return false;
            }
            match (parse_rfc3339(&suppression.expires), now_instant) {
                (Some(expires), Some(now)) => expires >= now,
                _ => false,
            }
        });
        if suppressed {
            reason = Some("suppression");
        }
    }

    if reason.is_none() {
        if let Some(rate) = policy.sampling {
            let digest = sha256(crate::canonical_json(message).as_bytes());
            let sample = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]);
            let passes = (f64::from(sample)) / 4_294_967_296.0 < rate;
            if !passes {
                reason = Some("sampling");
            }
        }
    }

    Decision {
        emit: reason.is_none(),
        sinks,
        severity: effective_severity.map(|severity| severity.as_str().to_string()),
        reason: reason.map(str::to_owned),
    }
}

/// Evaluate a parsed policy for each message in order, applying the policy's
/// budget: at most `budget.max` decisions may have `emit: true`; later
/// otherwise-emitting messages get `emit: false`, `reason: "budget"`.
pub fn apply_policy(policy: &Policy, messages: &[Value], now: &str) -> Vec<Decision> {
    let mut emitted: u64 = 0;
    let mut decisions = Vec::with_capacity(messages.len());
    for message in messages {
        let mut decision = evaluate_policy(policy, message, now);
        if decision.emit {
            match policy.budget {
                Some(max) if emitted >= max => {
                    decision.emit = false;
                    decision.reason = Some("budget".to_string());
                }
                None => emitted += 1,
                Some(_) => emitted += 1,
            }
        }
        decisions.push(decision);
    }
    decisions
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn selector_grammar_and_matching() {
        let selector = Selector::parse("relaton.*").unwrap();
        assert!(selector.matches_name("relaton.compile"));
        assert!(!selector.matches_name("relaton"));
        assert!(!selector.matches_name("acme.compile"));
        assert_eq!(selector.segment_count(), 2);

        let wildcard = Selector::parse("*").unwrap();
        assert!(wildcard.matches_name("anything"));
        assert!(wildcard.matches_name("acme.compile"));

        assert!(Selector::parse("").is_err());
        assert!(Selector::parse("1bad").is_err());
        assert!(Selector::parse("a..b").is_err());
        assert!(Selector::parse("a*").is_err());
    }

    #[test]
    fn filter_and_routing_grammar() {
        let filter = parse_filter("relaton.*=warn, metanorma.compile=debug").unwrap();
        assert_eq!(filter.rules.len(), 2);
        assert_eq!(filter.rules[0].level, Level::Warn);
        assert!(parse_filter("").is_err());
        assert!(parse_filter("acme").is_err());
        assert!(parse_filter("acme=verbose").is_err());
        assert!(parse_filter("acme=warn,").is_err());

        let routing = parse_routing("metanorma.validate=>sarif://,*=>otlp://").unwrap();
        assert_eq!(routing.rules.len(), 2);
        assert_eq!(routing.rules[0].sink, "sarif://");
        assert!(parse_routing("acme->sink://").is_err());
        assert!(parse_routing("acme=otlp://").is_err());
        assert!(parse_routing("acme=>SARIF://").is_err());
        assert!(parse_routing("acme=>sarif").is_err());
    }

    #[test]
    fn parse_policy_validates_grammar_with_pointer() {
        let errors = parse_policy(&json!({
            "schema_version": "0.3.0",
            "filter": "acme=verbose"
        }))
        .unwrap_err();
        assert_eq!(errors.violations()[0].pointer, "/filter");
        assert_eq!(errors.violations()[0].keyword, "syntax");

        let errors = parse_policy(&json!({
            "schema_version": "0.3.0",
            "routing": "acme=sarif"
        }))
        .unwrap_err();
        assert_eq!(errors.violations()[0].pointer, "/routing");

        let errors = parse_policy(&json!({
            "schema_version": "0.3.0",
            "escalations": [{"selector": "bad selector", "severity": "error"}]
        }))
        .unwrap_err();
        assert_eq!(errors.violations()[0].pointer, "/escalations/0/selector");
    }

    #[test]
    fn decisions_cover_filter_routing_escalation_suppression_sampling_budget() {
        let policy = parse_policy(&json!({
            "schema_version": "0.3.0",
            "filter": "acme=warn",
            "routing": "acme.compile=>sarif://,*=>otlp://",
            "escalations": [{"selector": "ACME_WARN", "severity": "error"}],
            "suppressions": [{
                "selector": "ACME_OLD",
                "owner": "ronald",
                "expires": "2027-01-01T00:00:00Z"
            }],
            "sampling": {"rate": 1.0},
            "budget": {"max": 1}
        }))
        .unwrap();
        let now = "2026-12-29T00:00:00Z";
        let warn = json!({
            "code": "ACME_WARN",
            "severity": "warning",
            "message": "Warn",
            "source": "acme"
        });
        let other = json!({
            "code": "ACME_OTHER",
            "severity": "warning",
            "message": "Other",
            "source": "acme"
        });
        let old = json!({
            "code": "ACME_OLD",
            "severity": "error",
            "message": "Old",
            "source": "acme"
        });
        let decisions = apply_policy(&policy, &[warn, other, old], now);
        assert_eq!(decisions[0].severity.as_deref(), Some("error"));
        assert!(decisions[0].emit);
        assert_eq!(decisions[0].sinks, vec!["otlp://".to_string()]);
        assert_eq!(decisions[1].reason.as_deref(), Some("budget"));
        assert_eq!(decisions[2].reason.as_deref(), Some("suppression"));
    }
}
