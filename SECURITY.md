# Security Policy

## Supported versions

The latest released Precono Rust runtime (0.1.x) and the current `main` branch
are supported with security fixes.

## Reporting a vulnerability

Please report vulnerabilities privately through GitHub private vulnerability
reporting:

https://github.com/precono/precono-rs/security/advisories/new

Do not open a public issue for security problems. Reports are acknowledged as
soon as possible.

## Scope

The Precono Rust runtime covers:

- JSON / JSONL parsing and model deserialization (`Diagnostic`, `Location`,
  `Channel`, `LogEvent`, `Diagnostics`, `StreamEnvelope`),
- schema-driven validation and profile / registry validation,
- canonical JSON, content keys, policy evaluation, projections and stream
  helpers,
- the `precono` command-line interface, `preconod` local aggregator,
  `precono-lsp` language server, `precono-mcp` stdio/HTTP server (including
  execution consent, workspace confinement and redaction boundaries), and the
  composite GitHub Action.

## Verifying releases

Every release publishes a CycloneDX `sbom.json`, `SHA256SUMS` and GitHub
build-provenance attestations. Verify an asset with
`scripts/verify-checksum.sh` and `gh attestation verify <asset> --repo precono/precono-rs`.

## Threat model

- Messages, profiles, registries, policies and streams are untrusted JSON data.
  Validation and parsing never execute code.
- `preconod` `otlp-http://` sinks make plain-HTTP POST requests to the
  configured endpoint only; no TLS is performed by the tool (terminate TLS in
  front of the receiver or on the OTel Collector).
- The runtime depends only on `serde`, `serde_json` and `regex` and performs
  no dynamic code loading.
- Reports showing panics, hangs or unbounded resource consumption on crafted
  input are in scope.
- The library is a pure data model and validator: it does not perform
  authentication, authorization or network transport beyond explicit
  `otlp-http://` sinks.
