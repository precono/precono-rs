//! C ABI for the Rust Precono core.
//!
//! Every function takes UTF-8 JSON strings and returns a heap-allocated
//! JSON envelope:
//! `{"ok":true,"result":...}` or `{"ok":false,"error":"..."}`.
//! The caller releases returned pointers with [`precono_string_free`].

use std::ffi::{CStr, CString};
use std::os::raw::c_char;

use serde_json::{json, Value};

fn cstr(ptr: *const c_char) -> Result<String, String> {
    if ptr.is_null() {
        return Err("null string pointer".to_string());
    }
    // SAFETY: callers pass a valid NUL-terminated UTF-8 string.
    let value = unsafe { CStr::from_ptr(ptr) };
    value
        .to_str()
        .map(str::to_owned)
        .map_err(|error| format!("invalid UTF-8: {error}"))
}

fn alloc_json(value: &Value) -> *mut c_char {
    let text = serde_json::to_string(value).unwrap_or_else(|error| {
        json!({"ok": false, "error": format!("serialization error: {error}")}).to_string()
    });
    // JSON output never contains NUL bytes.
    CString::new(text)
        .unwrap_or_else(|_| CString::new("{\"ok\":false,\"error\":\"NUL byte in result\"}").unwrap())
        .into_raw()
}

fn ok(result: Value) -> *mut c_char {
    alloc_json(&json!({"ok": true, "result": result}))
}

fn err(message: impl Into<String>) -> *mut c_char {
    alloc_json(&json!({"ok": false, "error": message.into()}))
}

fn parse(value: &str) -> Result<Value, String> {
    serde_json::from_str(value).map_err(|error| format!("invalid JSON: {error}"))
}

#[no_mangle]
pub extern "C" fn precono_schema_version() -> *mut c_char {
    ok(json!(precono::SCHEMA_VERSION))
}

#[no_mangle]
pub extern "C" fn precono_validate(target: *const c_char, input: *const c_char) -> *mut c_char {
    let target = match cstr(target) {
        Ok(value) => value,
        Err(message) => return err(message),
    };
    let input = match cstr(input) {
        Ok(value) => value,
        Err(message) => return err(message),
    };
    let value = match parse(&input) {
        Ok(value) => value,
        Err(message) => return err(message),
    };
    ok(json!(precono::validate(&target, &value)))
}

#[no_mangle]
pub extern "C" fn precono_validate_profile(input: *const c_char) -> *mut c_char {
    let input = match cstr(input) {
        Ok(value) => value,
        Err(message) => return err(message),
    };
    let value = match parse(&input) {
        Ok(value) => value,
        Err(message) => return err(message),
    };
    ok(json!(precono::validate_profile(&value)))
}

#[no_mangle]
pub extern "C" fn precono_validate_with_registry(
    target: *const c_char,
    input: *const c_char,
    profiles: *const c_char,
    strict: u8,
) -> *mut c_char {
    let target = match cstr(target) {
        Ok(value) => value,
        Err(message) => return err(message),
    };
    let input = match cstr(input) {
        Ok(value) => value,
        Err(message) => return err(message),
    };
    let profiles = match cstr(profiles) {
        Ok(value) => value,
        Err(message) => return err(message),
    };
    let value = match parse(&input) {
        Ok(value) => value,
        Err(message) => return err(message),
    };
    let profiles: Vec<Value> = match parse(&profiles) {
        Ok(Value::Array(items)) => items,
        Ok(_) => return err("profiles must be a JSON array"),
        Err(message) => return err(message),
    };
    let errors = if strict != 0 {
        precono::validate_with_registry_strict(&target, &value, &profiles)
    } else {
        precono::validate_with_registry(&target, &value, &profiles)
    };
    ok(json!(errors))
}

#[no_mangle]
pub extern "C" fn precono_canonical_json(input: *const c_char) -> *mut c_char {
    let input = match cstr(input) {
        Ok(value) => value,
        Err(message) => return err(message),
    };
    let value = match parse(&input) {
        Ok(value) => value,
        Err(message) => return err(message),
    };
    ok(json!(precono::canonical_json(&value)))
}

#[no_mangle]
pub extern "C" fn precono_schema_document(name: *const c_char) -> *mut c_char {
    let name = match cstr(name) {
        Ok(value) => value,
        Err(message) => return err(message),
    };
    match precono::embedded_schema_source(&name) {
        Some(source) => match parse(source) {
            Ok(value) => ok(value),
            Err(message) => err(message),
        },
        None => err(format!("unknown schema target: {name}")),
    }
}

#[no_mangle]
pub extern "C" fn precono_schema_targets() -> *mut c_char {
    ok(json!(precono::EMBEDDED_SCHEMA_TARGETS))
}

#[no_mangle]
pub extern "C" fn precono_enum_values(name: *const c_char) -> *mut c_char {
    let name = match cstr(name) {
        Ok(value) => value,
        Err(message) => return err(message),
    };
    ok(json!(precono::schema().enum_values(&name)))
}

#[no_mangle]
pub extern "C" fn precono_string_free(ptr: *mut c_char) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: pointer was allocated by CString::into_raw in this library.
    unsafe {
        let _ = CString::from_raw(ptr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    fn call(result: *mut c_char) -> Value {
        assert!(!result.is_null());
        // SAFETY: result is a valid C string allocated by alloc_json.
        let text = unsafe { CStr::from_ptr(result) }.to_str().unwrap().to_owned();
        precono_string_free(result);
        serde_json::from_str(&text).unwrap()
    }

    fn c(value: &str) -> CString {
        CString::new(value).unwrap()
    }

    #[test]
    fn validate_and_canonicalize_round_trip() {
        let input = c(r#"{"b":6e86,"a":1}"#);
        let canonical = call(precono_canonical_json(input.as_ptr()));
        assert_eq!(canonical["ok"], true);
        assert_eq!(canonical["result"], r#"{"a":1,"b":6e+86}"#);

        let target = c("diagnostic");
        let invalid = c(r#"{"severity":"critical"}"#);
        let result = call(precono_validate(target.as_ptr(), invalid.as_ptr()));
        assert_eq!(result["ok"], true);
        assert!(result["result"].as_array().unwrap().len() >= 2);
    }

    #[test]
    fn schema_and_profile_functions_work() {
        let schema = c("diagnostic");
        assert_eq!(call(precono_schema_document(schema.as_ptr()))["ok"], true);
        let profile = c(r#"{"profile":"example","source":"example","profile_version":"0.1.0","schema_version":"0.3.0"}"#);
        assert_eq!(call(precono_validate_profile(profile.as_ptr()))["ok"], true);
        assert_eq!(call(precono_schema_targets())["result"].as_array().unwrap().len(), 13);
    }
}
