//! Newline-delimited JSON stream helpers shared by the streamable models.
//!
//! Each line is one canonical (RFC 8785, [`crate::canonical_json`]) JSON
//! object terminated by LF. Decoding ignores blank lines and parses each
//! remaining line with the model's normal `from_json` semantics.

use crate::error::ValidationErrors;
use serde::Serialize;

/// Encode `items` as a newline-delimited JSON stream: one canonical JSON
/// object per item, each line terminated by LF. An empty iterator produces
/// an empty string.
pub fn encode<I, T>(items: I) -> String
where
    I: IntoIterator<Item = T>,
    T: Serialize,
{
    let mut stream = String::new();
    for item in items {
        let value = serde_json::to_value(item).expect("precono item serializes");
        stream.push_str(&crate::canonical_json(&value));
        stream.push('\n');
    }
    stream
}

/// Decode a newline-delimited JSON stream, ignoring blank lines and yielding
/// each non-blank line to `parse`. The parse of an invalid line fails the
/// whole stream with that line's violations.
pub fn decode<T>(
    stream: &str,
    mut parse: impl FnMut(&str) -> Result<T, ValidationErrors>,
) -> Result<Vec<T>, ValidationErrors> {
    let mut items = Vec::new();
    for line in stream.lines() {
        if line.trim().is_empty() {
            continue;
        }
        items.push(parse(line)?);
    }
    Ok(items)
}
