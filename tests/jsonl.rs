//! Tests for the JSONL stream helpers on `Diagnostics` and `LogEvent`.

use precono::{canonical_json, Diagnostic, Diagnostics, LogEvent, SCHEMA_VERSION};
use serde_json::{json, Value};

fn diagnostic_one() -> Diagnostic {
    Diagnostic::from_json(
        r#"{"code":"ACME_PARSE_ERROR","severity":"error","message":"Unexpected token at line 1","source":"acme"}"#,
    )
    .expect("diagnostic one parses")
}

fn diagnostic_two() -> Diagnostic {
    Diagnostic::from_json(
        r#"{"code":"ACME_ITEM_NOT_FOUND","severity":"warning","message":"Item not found.","source":"acme"}"#,
    )
    .expect("diagnostic two parses")
}

fn event_one() -> LogEvent {
    LogEvent::from_json(
        r#"{"timestamp":"2026-12-29T02:00:00Z","channel":"acme.parse","level":"info","message":"Parsing started","attributes":{"duration_ms":1200}}"#,
    )
    .expect("event one parses")
}

fn event_two() -> LogEvent {
    LogEvent::from_json(
        r#"{"timestamp":"2026-12-29T02:00:01Z","channel":"acme.parse","level":"warn","message":"Parsing slow"}"#,
    )
    .expect("event two parses")
}

#[test]
fn diagnostics_emits_one_canonical_json_per_line() {
    let one = diagnostic_one();
    let two = diagnostic_two();
    let stream = Diagnostics::to_jsonl([&one, &two]);
    let lines: Vec<&str> = stream.split_inclusive('\n').collect();

    assert_eq!(lines.len(), 2);
    assert!(lines.iter().all(|line| line.ends_with('\n')));
    assert_eq!(lines[0], format!("{}\n", canonical_json(&one.to_value())));
    assert_eq!(lines[1], format!("{}\n", canonical_json(&two.to_value())));
}

#[test]
fn diagnostics_canonicalizes_each_line() {
    let stream = Diagnostics::to_jsonl([&diagnostic_one()]);
    let line = stream.trim_end_matches('\n');

    assert!(line.starts_with(r#"{"code":"ACME_PARSE_ERROR""#));
    assert!(line.contains(&format!("\"schema_version\":\"{SCHEMA_VERSION}\"")));
    let parsed: Value = serde_json::from_str(line).expect("line is JSON");
    assert_eq!(canonical_json(&parsed), line);
}

#[test]
fn diagnostics_accepts_collection_array_hashes_and_single() {
    let one = diagnostic_one();
    let collection = Diagnostics {
        schema_version: SCHEMA_VERSION.to_string(),
        diagnostics: vec![one.clone()],
        provenance: None,
        jsonld_context: None,
        jsonld_type: None,
        jsonld_id: None,
        unmapped: Default::default(),
    };
    let expected = Diagnostics::to_jsonl([&one]);

    assert_eq!(Diagnostics::to_jsonl(&collection), expected);
    assert_eq!(Diagnostics::to_jsonl([&one]), expected);
    assert_eq!(Diagnostics::to_jsonl([one.to_value()]), expected);
    assert_eq!(Diagnostics::to_jsonl(std::iter::once(&one)), expected);
}

#[test]
fn diagnostics_emits_empty_string_for_empty_collection() {
    assert_eq!(Diagnostics::to_jsonl(std::iter::empty::<&Diagnostic>()), "");
}

#[test]
fn diagnostics_round_trips_through_from_jsonl() {
    let stream = Diagnostics::to_jsonl([&diagnostic_one(), &diagnostic_two()]);
    assert_eq!(
        Diagnostics::from_jsonl(&stream).expect("stream parses"),
        vec![diagnostic_one(), diagnostic_two()]
    );
}

#[test]
fn diagnostics_ignores_blank_lines_and_trailing_newline() {
    let one = diagnostic_one();
    let two = diagnostic_two();
    let stream = format!("\n  \n{}\n\t\n{}", one.to_json(), two.to_json());

    assert_eq!(
        Diagnostics::from_jsonl(&stream).expect("stream parses"),
        vec![one, two]
    );
    assert_eq!(
        Diagnostics::from_jsonl("").expect("empty stream parses"),
        Vec::<Diagnostic>::new()
    );
    assert_eq!(
        Diagnostics::from_jsonl("\n \n").expect("blank stream parses"),
        Vec::<Diagnostic>::new()
    );
}

#[test]
fn diagnostics_from_jsonl_applies_defaults_and_unmapped() {
    let raw = r#"{"code":"ACME_PARSE_ERROR","severity":"error","message":"m","source":"acme","future_flag":true}"#;
    let parsed = Diagnostics::from_jsonl(raw).expect("line parses");

    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].schema_version, SCHEMA_VERSION);
    assert_eq!(parsed[0].unmapped.get("future_flag"), Some(&json!(true)));

    let line = Diagnostics::to_jsonl(&parsed);
    let value: Value = serde_json::from_str(line.trim_end_matches('\n')).expect("line is JSON");
    let mut expected: Value = serde_json::from_str(raw).expect("raw is JSON");
    expected["schema_version"] = json!(SCHEMA_VERSION);
    assert_eq!(value, expected);
}

#[test]
fn diagnostics_from_jsonl_reports_invalid_and_malformed_lines() {
    let errors = Diagnostics::from_jsonl(r#"{"code":"ACME_PARSE_ERROR"}"#)
        .expect_err("incomplete diagnostic must fail");
    assert!(
        errors
            .violations()
            .iter()
            .any(|error| error.keyword == "required"),
        "{errors:?}"
    );

    let errors = Diagnostics::from_jsonl("{not json}\n").expect_err("malformed line must fail");
    assert_eq!(errors.violations()[0].keyword, "json");
}

#[test]
fn log_events_emit_one_canonical_json_per_line() {
    let one = event_one();
    let two = event_two();
    let stream = LogEvent::to_jsonl([&one, &two]);
    let lines: Vec<&str> = stream.split_inclusive('\n').collect();

    assert_eq!(lines.len(), 2);
    assert!(lines.iter().all(|line| line.ends_with('\n')));
    assert_eq!(lines[0], format!("{}\n", canonical_json(&one.to_value())));
    assert_eq!(lines[1], format!("{}\n", canonical_json(&two.to_value())));
}

#[test]
fn log_events_accept_single_array_and_hashes() {
    let one = event_one();
    let expected = LogEvent::to_jsonl([&one]);

    assert_eq!(LogEvent::to_jsonl(std::iter::once(&one)), expected);
    assert_eq!(LogEvent::to_jsonl([one.to_value()]), expected);
    assert_eq!(LogEvent::to_jsonl(std::iter::empty::<&LogEvent>()), "");
}

#[test]
fn log_events_round_trip_through_from_jsonl() {
    let stream = LogEvent::to_jsonl([&event_one(), &event_two()]);
    assert_eq!(
        LogEvent::from_jsonl(&stream).expect("stream parses"),
        vec![event_one(), event_two()]
    );
}

#[test]
fn log_events_ignore_blank_lines_and_apply_defaults_and_unmapped() {
    let raw =
        r#"{"timestamp":"2026-12-29T02:00:00Z","channel":"acme.parse","level":"info","extra":1}"#;
    let stream = format!("\n{raw}\n \n");
    let parsed = LogEvent::from_jsonl(&stream).expect("stream parses");

    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].schema_version, SCHEMA_VERSION);
    assert_eq!(parsed[0].unmapped.get("extra"), Some(&json!(1)));
    assert_eq!(
        LogEvent::from_jsonl("").expect("empty stream parses"),
        Vec::<LogEvent>::new()
    );
}

#[test]
fn log_events_from_jsonl_reports_invalid_lines() {
    let errors = LogEvent::from_jsonl(r#"{"channel":"acme.parse"}"#)
        .expect_err("incomplete event must fail");
    assert!(
        errors
            .violations()
            .iter()
            .any(|error| error.keyword == "required"),
        "{errors:?}"
    );
}
