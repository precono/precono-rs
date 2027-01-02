//! Ensures the runtime package version follows the Precono versioning scheme.

use precono::SCHEMA_VERSION;

#[test]
fn runtime_version_shares_engine_major_minor() {
    let runtime = env!("CARGO_PKG_VERSION");
    let runtime_line: Vec<&str> = runtime.split('.').take(2).collect();
    let schema_line: Vec<&str> = SCHEMA_VERSION.split('.').take(2).collect();
    assert_eq!(
        runtime_line, schema_line,
        "runtime {runtime} must share engine major.minor with schema {SCHEMA_VERSION}"
    );
}
