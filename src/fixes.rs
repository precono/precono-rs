//! Machine-applicable fix applier: apply `Diagnostic.fix` edits to source
//! texts.

use serde_json::Value;
use std::collections::BTreeMap;

/// Outcome of [`apply_fixes`]: every input artifact with its resulting text
/// plus counters of accepted and rejected edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixApplyResult {
    pub sources: BTreeMap<String, String>,
    pub applied: usize,
    pub skipped: usize,
}

#[derive(Debug, Clone)]
struct AcceptedEdit {
    start: usize,
    end: usize,
    replacement: String,
}

/// Apply the `fix.edits` of `diagnostics` to `sources`.
///
/// Only `safe` fixes are applied by default; `unsafe` fixes are applied when
/// `unsafe_edits` is true; `manual` fixes are never applied. Offsets count
/// Unicode scalar values. Returns the resulting sources (including untouched
/// artifacts) and edit counters.
pub fn apply_fixes(
    sources: &BTreeMap<String, String>,
    diagnostics: &[Value],
    unsafe_edits: bool,
) -> FixApplyResult {
    let mut accepted: BTreeMap<String, Vec<AcceptedEdit>> = BTreeMap::new();
    let mut applied = 0usize;
    let mut skipped = 0usize;

    for diagnostic in diagnostics {
        let Some(fix) = diagnostic.get("fix").and_then(Value::as_object) else {
            continue;
        };
        let Some(edits) = fix.get("edits").and_then(Value::as_array) else {
            continue;
        };
        let applicability = fix.get("applicability").and_then(Value::as_str);
        let allowed =
            applicability == Some("safe") || (unsafe_edits && applicability == Some("unsafe"));
        for edit in edits {
            let Some(edit) = edit.as_object() else {
                skipped += 1;
                continue;
            };
            if !allowed {
                skipped += 1;
                continue;
            }
            let Some(location) = edit.get("location").and_then(Value::as_object) else {
                skipped += 1;
                continue;
            };
            let Some(artifact) = location.get("artifact").and_then(Value::as_str) else {
                skipped += 1;
                continue;
            };
            let Some(text) = sources.get(artifact) else {
                skipped += 1;
                continue;
            };
            let Some(range) = location.get("range").and_then(Value::as_object) else {
                skipped += 1;
                continue;
            };
            let start = range
                .get("start")
                .and_then(Value::as_object)
                .and_then(|position| position.get("offset"))
                .and_then(Value::as_u64);
            let end = range
                .get("end")
                .and_then(Value::as_object)
                .and_then(|position| position.get("offset"))
                .and_then(Value::as_u64);
            let (Some(start), Some(end)) = (start, end) else {
                skipped += 1;
                continue;
            };
            if end < start || end > text.chars().count() as u64 {
                skipped += 1;
                continue;
            }
            let replacement = match edit.get("replacement") {
                None => String::new(),
                Some(Value::String(value)) => value.clone(),
                Some(_) => {
                    skipped += 1;
                    continue;
                }
            };
            let (start, end) = (start as usize, end as usize);
            let list = accepted.entry(artifact.to_string()).or_default();
            let conflict = list
                .iter()
                .any(|other| (start < other.end && other.start < end) || start == other.start);
            if conflict {
                skipped += 1;
                continue;
            }
            list.push(AcceptedEdit {
                start,
                end,
                replacement,
            });
            applied += 1;
        }
    }

    let mut result = sources.clone();
    for (artifact, mut edits) in accepted {
        if edits.is_empty() {
            continue;
        }
        let Some(text) = sources.get(&artifact) else {
            continue;
        };
        let mut chars: Vec<char> = text.chars().collect();
        edits.sort_by(|a, b| b.start.cmp(&a.start).then(b.end.cmp(&a.end)));
        for edit in edits {
            let AcceptedEdit {
                start,
                end,
                replacement,
            } = edit;
            chars.splice(start..end, replacement.chars());
        }
        result.insert(artifact, chars.into_iter().collect());
    }

    FixApplyResult {
        sources: result,
        applied,
        skipped,
    }
}
