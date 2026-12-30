//! Deterministic malformed-input smoke tests.

use precono::{
    apply_fixes, canonical_json, decode_stream, migrate, parse_policy, validate, Channel,
    Diagnostic, Diagnostics, LogEvent,
};
use serde_json::{json, Value};

const SEED: u64 = 20_261_230;
const ALPHABET: &str = "abcXYZ 0123_-.:/é😀\"\\\n\t\u{1}";

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    fn below(&mut self, bound: usize) -> usize {
        if bound == 0 {
            0
        } else {
            (self.next() % bound as u64) as usize
        }
    }
}

fn rand_string(rng: &mut Rng, max_len: usize) -> String {
    let chars: Vec<char> = ALPHABET.chars().collect();
    let len = rng.below(max_len + 1);
    (0..len).map(|_| chars[rng.below(chars.len())]).collect()
}

fn random_json(rng: &mut Rng, depth: usize) -> Value {
    if depth > 5 {
        return match rng.below(8) {
            0 => Value::Null,
            1 => Value::Bool(true),
            2 => Value::Bool(false),
            3 => json!(0),
            4 => json!(-1),
            5 => json!(1.5),
            6 => json!(1e21),
            _ => Value::String(rand_string(rng, 8)),
        };
    }
    match rng.below(7) {
        0 => {
            let mut map = serde_json::Map::new();
            for _ in 0..rng.below(5) {
                map.insert(rand_string(rng, 8), random_json(rng, depth + 1));
            }
            Value::Object(map)
        }
        1 => Value::Array(
            (0..rng.below(5))
                .map(|_| random_json(rng, depth + 1))
                .collect(),
        ),
        2 => match rng.below(8) {
            0 => json!(0),
            1 => json!(-0.0),
            2 => json!(1),
            3 => json!(-1),
            4 => json!(1.5),
            5 => json!(1e21),
            6 => json!(1e-7),
            _ => json!(9_007_199_254_740_992u64),
        },
        3 => match rng.below(3) {
            0 => Value::Null,
            1 => Value::Bool(true),
            _ => Value::Bool(false),
        },
        _ => Value::String(rand_string(rng, 10)),
    }
}

const TARGETS: [&str; 8] = [
    "diagnostic",
    "location",
    "channel",
    "log_event",
    "diagnostics",
    "provenance",
    "stream_envelope",
    "policy",
];

#[test]
fn validate_never_panics_on_random_json() {
    let mut rng = Rng(SEED);
    for _ in 0..150 {
        let value = random_json(&mut rng, 0);
        let target = TARGETS[rng.below(TARGETS.len())];
        let errors = validate(target, &value);
        for error in errors {
            assert!(!error.keyword.is_empty());
        }
    }
}

#[test]
fn model_parsers_return_results_on_random_json() {
    let mut rng = Rng(SEED + 1);
    for _ in 0..150 {
        let value = random_json(&mut rng, 0);
        let _ = Diagnostic::from_value(&value);
        let _ = Channel::from_value(&value);
        let _ = LogEvent::from_value(&value);
        let _ = Diagnostics::from_value(&value);
    }
}

#[test]
fn policy_and_stream_parsers_return_results_on_random_input() {
    let mut rng = Rng(SEED + 2);
    for _ in 0..100 {
        let value = random_json(&mut rng, 0);
        let _ = parse_policy(&value);
        let text = rand_string(&mut rng, 30);
        let _ = decode_stream(&text);
    }
}

#[test]
fn canonical_json_is_deterministic_for_random_values() {
    let mut rng = Rng(SEED + 3);
    for _ in 0..100 {
        let value = random_json(&mut rng, 0);
        let first = canonical_json(&value);
        let second = canonical_json(&value);
        assert_eq!(first, second);
        let reparsed: Value = serde_json::from_str(&first).expect("canonical JSON parses");
        assert_eq!(canonical_json(&reparsed), first);
    }
}

#[test]
fn deeply_nested_input_is_handled() {
    let mut node = json!({"diagnostics": []});
    for _ in 0..30 {
        node = json!({"nested": node});
    }
    // Validating an object that is not a recognized target shape is safe.
    let errors = validate("diagnostics", &node);
    assert!(!errors.is_empty());
}

#[test]
fn property_invariants_on_random_documents() {
    let mut rng = Rng(SEED + 5);
    let targets = [
        "diagnostic",
        "location",
        "channel",
        "log_event",
        "diagnostics",
        "provenance",
        "stream_envelope",
        "policy",
    ];
    let mut sources = std::collections::BTreeMap::new();
    sources.insert("a.txt".to_string(), "hello 😀 world".to_string());
    for _ in 0..80 {
        let value = random_json(&mut rng, 0);
        for target in targets {
            for violation in validate(target, &value) {
                assert!(!violation.keyword.is_empty());
            }
        }
        let canonical = canonical_json(&value);
        let reparsed: Value = serde_json::from_str(&canonical).expect("canonical JSON parses");
        assert_eq!(canonical_json(&reparsed), canonical);
        let migrated = migrate(&value);
        assert_eq!(migrate(&migrated), migrated);
        let diagnostics = match &value {
            Value::Array(items) => items.clone(),
            other => vec![other.clone()],
        };
        let expected_edits: usize = diagnostics
            .iter()
            .filter_map(|diagnostic| diagnostic.get("fix"))
            .filter_map(|fix| fix.get("edits"))
            .filter_map(Value::as_array)
            .map(Vec::len)
            .sum();
        let result = apply_fixes(&sources, &diagnostics, true);
        assert!(result.applied + result.skipped <= expected_edits);
        assert!(result.sources.contains_key("a.txt"));
    }
}
