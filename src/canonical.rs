//! RFC 8785 JSON Canonicalization Scheme (JCS).

use serde_json::{Number, Value};

/// Return the RFC 8785 (JCS) canonical JSON text for `value`.
///
/// Object keys are sorted by UTF-16 code units, numbers use ECMAScript
/// formatting, and strings use minimal JSON escaping.
pub fn canonical_json(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(true) => "true".to_string(),
        Value::Bool(false) => "false".to_string(),
        Value::Number(number) => number_to_canonical(number),
        Value::String(text) => string_to_canonical(text),
        Value::Array(items) => {
            let body = items
                .iter()
                .map(canonical_json)
                .collect::<Vec<_>>()
                .join(",");
            format!("[{body}]")
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|(left, _), (right, _)| left.encode_utf16().cmp(right.encode_utf16()));
            let body = entries
                .iter()
                .map(|(key, item)| format!("{}:{}", string_to_canonical(key), canonical_json(item)))
                .collect::<Vec<_>>()
                .join(",");
            format!("{{{body}}}")
        }
    }
}

fn string_to_canonical(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Integers beyond the exact IEEE 754 double range (|n| > 2^53) canonicalize
/// as their nearest double, per RFC 8785 (numbers are IEEE 754 doubles in the
/// ECMAScript data model).
const EXACT_DOUBLE_INTEGER_LIMIT: u64 = 1u64 << 53;

fn number_to_canonical(number: &Number) -> String {
    if let Some(value) = number.as_i64() {
        if value.unsigned_abs() <= EXACT_DOUBLE_INTEGER_LIMIT {
            return value.to_string();
        }
        return float_to_canonical(value as f64);
    }
    if let Some(value) = number.as_u64() {
        if value <= EXACT_DOUBLE_INTEGER_LIMIT {
            return value.to_string();
        }
        return float_to_canonical(value as f64);
    }
    let value = number.as_f64().expect("JSON number is a finite float");
    float_to_canonical(value)
}

/// ECMAScript Number::toString formatting of a finite f64 (RFC 8785 3.2.2.3).
fn float_to_canonical(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    let abs = value.abs();
    // serde_json renders f64 with ryu: the shortest round-trip decimal.
    let raw = serde_json::to_string(&abs).expect("f64 serializes");
    let (mantissa, exponent) = match raw.split_once('e') {
        Some((mantissa, exponent)) => (
            mantissa.to_string(),
            exponent.parse::<i32>().expect("exponent is an integer"),
        ),
        None => (raw, 0),
    };
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((int_part, frac_part)) => (int_part.to_string(), frac_part.to_string()),
        None => (mantissa, String::new()),
    };
    let combined = format!("{int_part}{frac_part}");
    let leading_trimmed = combined.trim_start_matches('0');
    let trimmed = leading_trimmed.trim_end_matches('0');
    let mut e10 = -(frac_part.len() as i32) + exponent;
    e10 += (leading_trimmed.len() - trimmed.len()) as i32;
    let digits = if trimmed.is_empty() { "0" } else { trimmed };

    let k = digits.len() as i32;
    let n = e10 + k;
    if k <= n && n <= 21 {
        format!("{sign}{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        let split = n as usize;
        format!("{sign}{}.{}", &digits[..split], &digits[split..])
    } else if -6 < n && n <= 0 {
        format!("{sign}0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let exponent_value = n - 1;
        let exp_sign = if exponent_value < 0 { "-" } else { "+" };
        if k == 1 {
            format!("{sign}{digits}e{exp_sign}{}", exponent_value.abs())
        } else {
            format!(
                "{sign}{}.{}e{exp_sign}{}",
                &digits[..1],
                &digits[1..],
                exponent_value.abs()
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_floats_with_round_trip_precision() {
        let value: Value = serde_json::from_str("6e86").unwrap();
        assert_eq!(canonical_json(&value), "6e+86");
        let reparsed: Value = serde_json::from_str("6e+86").unwrap();
        assert_eq!(canonical_json(&reparsed), "6e+86");
    }

    #[test]
    fn canonicalizes_extreme_floats_idempotently() {
        let input = r#"{"a":6e86,"b":1.7976931348623157e308,"c":5e-324,"d":1.2345678901234567e100,"e":-0.0}"#;
        let value: Value = serde_json::from_str(input).unwrap();
        let canonical = canonical_json(&value);
        assert_eq!(
            canonical,
            r#"{"a":6e+86,"b":1.7976931348623157e+308,"c":5e-324,"d":1.2345678901234567e+100,"e":0}"#
        );
        let reparsed: Value = serde_json::from_str(&canonical).unwrap();
        assert_eq!(canonical_json(&reparsed), canonical);
    }
}
