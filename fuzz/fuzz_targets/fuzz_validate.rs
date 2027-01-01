#![no_main]

use libfuzzer_sys::fuzz_target;
use serde_json::json;

const TARGETS: &[&str] = &[
    "diagnostic",
    "location",
    "channel",
    "log_event",
    "diagnostics",
    "provenance",
    "stream_envelope",
    "policy",
    "profile",
];

fuzz_target!(|data: &[u8]| {
    let Ok(input) = serde_json::from_slice::<serde_json::Value>(data) else {
        return;
    };

    for target in TARGETS {
        let _ = precono::validate(target, &input);
    }

    let _ = precono::validate_profile(&input);

    let profiles = vec![json!({
        "profile": "example",
        "source": "example",
        "code_prefixes": ["EXAMPLE_"],
        "codes": {"EXAMPLE_001": {"title": "Example"}},
        "extensions": {"example.note": {"type": "string"}}
    })];
    let _ = precono::validate_with_registry("diagnostic", &input, &profiles);
    let _ = precono::validate_with_registry_strict("diagnostic", &input, &profiles);

    let canonical = precono::canonical_json(&input);
    if let Ok(reparsed) = serde_json::from_str::<serde_json::Value>(&canonical) {
        assert_eq!(precono::canonical_json(&reparsed), canonical);
    }
});
