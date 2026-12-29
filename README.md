# Precono Rust engine

Rust engine for **Precono** — the shared core data model for harmonized
diagnostics and logging channels in multi-library toolchains.

The crate is named `precono` and provides:

- serde models: `Diagnostic`, `Location`, `Span`, `RelatedDiagnostic`,
  `Channel`, `LogEvent`, `Diagnostics`, plus the `Severity`, `Level` and
  `Status` vocabularies;
- schema-driven validation against the JSON Schema contract embedded from the
  `precono-schema/` submodule (the single source of truth shared with the
  Ruby, Python and TypeScript runtimes);
- parse / serialize with `schema_version` defaults and unknown-field
  preservation in `unmapped`;
- profile fragment lint and profile-registry validation (code namespace
  ownership, metadata extension declarations).

The name comes from Latin *praeco* — herald.

## Layout

| Path | Purpose |
|---|---|
| `src/` | Engine crate: one module per type, `schema.rs` validation engine. |
| `precono-schema/` | Submodule: `precono/precono-schema` (JSON Schema, enums, dictionary, profiles). |
| `testsuite/` | Submodule: `precono/precono-testsuite` (shared conformance vectors). |
| `tests/conformance.rs` | Runs every vector in `testsuite/vectors/` against the engine. |

## Usage

```rust
use precono::{validate, Diagnostic};
use serde_json::json;

fn main() {
    let input = json!({
        "code": "ACME_PARSE_ERROR",
        "severity": "error",
        "message": "Unexpected token at line 1",
        "source": "acme"
    });

    // Schema validation: errors carry a JSON Pointer and the failed keyword.
    let errors = validate("diagnostic", &input);
    assert!(errors.is_empty());

    // Validated parse: defaults schema_version, captures unknown fields in unmapped.
    let diagnostic = Diagnostic::from_value(&input).unwrap();
    assert_eq!(diagnostic.schema_version, "0.1.0");
    println!("{}", diagnostic.to_json());
}
```

Validation helpers: `validate(target, &value)`, `validate_profile(&profile)`,
`validate_with_registry(target, &value, &profiles)`, and `Registry`.
Shared vocabulary: `precono::schema().enum_values("severity")`,
`Severity::ALL`, `Level::ALL`, `Status::ALL`.

## Tests

```sh
git submodule update --init
cargo test
```

## Packaging and distribution

```sh
cargo package --list       # packaged files: src/, tests/, testsuite/, precono-schema/schema/
cargo publish --dry-run
```

The crate embeds the JSON Schema contract at compile time (`include_str!`
from the `precono-schema/schema/` submodule directory), and `Cargo.toml`'s
`include` list ships `src/`, `tests/` and `testsuite/` in the `.crate` so
`cargo test` also passes from the packaged crate.

CI runs `cargo package --locked`, runs the tests from the unpacked package,
and uploads the `.crate` as the `precono-crate` artifact. The Release workflow
(`.github/workflows/release.yml`) publishes to crates.io with Trusted
Publishing (`rust-lang/crates-io-auth-action`, OIDC, `id-token: write`).
Trusted Publishing is configured per existing crate on crates.io, so the first
release (0.1.0) must be published once with the owner's crates.io API token
(`CARGO_REGISTRY_TOKEN`); afterwards add `precono/precono-rs`, workflow
`release.yml`, environment `release` as a trusted publisher in the crate's
settings and release through the workflow.

## License

MIT
