# Precono Rust engine

Rust engine for **Precono** — the shared core data model for harmonized
diagnostics and logging channels in multi-library toolchains.

The Rust reference runtime claims the `core`, `workflow`, `mcp`, `lsp` and
`collector` conformance classes.

The crate is named `precono` and provides:

- serde models: `Diagnostic`, `Location`, `Range` / `Position`,
  `RelatedDiagnostic`, `Channel`, `LogEvent`, `Diagnostics`, `Provenance`,
  `StreamEnvelope` (with `Message`), `Fix` / `FixEdit`, plus the `Severity`,
  `Level`, `Status`, `Classification` and `Applicability` vocabularies;
- schema-driven validation against the JSON Schema contract embedded from the
  `precono-schema/` submodule (the single source of truth shared with the
  Ruby, Python, TypeScript and Go runtimes), including `maximum`, the `provenance`,
  `stream_envelope` and `policy` targets;
- parse / serialize with `schema_version` defaults (`0.3.0`) and unknown-field
  preservation in `unmapped`;
- profile fragment lint and profile-registry validation in normal and strict
  (`unknown_code` / `deprecated_code`) modes, code resolution and profile
  descriptions;
- policy parsing and deterministic evaluation;
- content-addressed diagnostic computations, baselines, attestations and
  profile digests;
- export projections (SARIF, LSP, LSP code actions, OTLP) and SARIF 2.1.0
  ingestion (`from_sarif`);
- stream envelopes and JSONL helpers;
- data-classification redaction and sink-restriction helpers;
- the `precono` CLI, the `preconod` local stream aggregator, the
  `precono-lsp` language server and the `precono-mcp` MCP server.

The name comes from Latin *praeco* — herald.

## Layout

| Path | Purpose |
|---|---|
| `src/` | Engine crate: one module per type, `schema.rs` validation engine. |
| `src/bin/precono.rs` | CLI: `validate`, `canonicalize`, `collect`, `run`, `report`, `profile`, `schema`, `init`, `doctor`, `version`, `migrate`, `fix`, `repair`. |
| `src/bin/preconod.rs` | Local stream aggregator: JSONL envelopes to text/jsonl/sarif/otlp/otlp-http/otlp-proto/agent/CI sinks, with policy evaluation, classification boundaries and retrying HTTP delivery. |
| `src/bin/precono_lsp.rs` | Reference LSP 3.18 server: pull/push diagnostics, incremental sync and quickfix code actions. |
| `src/bin/precono_mcp.rs` | MCP server (stdio and optional stateless HTTP; 2026-07-28 + legacy): schema validation, migration, fixes, agent context, CI outputs, schema resources, prompts, workspace checks and consent-gated repair. |
| `Dockerfile.mcp` | OCI image for `precono-mcp` (`io.modelcontextprotocol.server.name` labelled). |
| `mcpb/` | MCPB manifest and cross-platform Node launcher for the universal `precono-mcp` bundle. |
| `scripts/build-mcpb.sh` | Builds `precono-mcp-<version>.mcpb` from the release archives (macOS, Linux and Windows x64/arm64). |
| `scripts/generate-package-metadata.py` | Builds the Homebrew formula and Scoop manifest from release archives. |
| `scripts/action-run.sh` | Composite GitHub Action helper for validate and collect modes (verifies release checksums and optional build attestations). |
| `scripts/verify-checksum.sh`, `scripts/check-release-metadata.py` | Release checksum verifier and metadata consistency checker. |
| `src/config.rs`, `src/runner.rs`, `src/report.rs`, `src/workspace.rs`, `src/diff.rs` | Workflow primitives: project config, tool presets/ingestion, report projections, workspace safety/atomic writes and unified diff previews. |
| `server.json` | MCP Registry server manifest (MCPB package). |
| `precono-schema/` | Submodule: `precono/precono-schema` (JSON Schema, enums, dictionary, profiles). |
| `testsuite/` | Submodule: `precono/precono-testsuite` (shared conformance vectors). |
| `tests/conformance.rs` | Runs every vector in `testsuite/vectors/` against the engine. |
| `tests/cli.rs`, `tests/preconod.rs`, `tests/lsp.rs`, `tests/mcp.rs` | Integration tests for the binaries. |

## Usage

```rust
use precono::{validate, Diagnostic, SCHEMA_VERSION};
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
    assert_eq!(diagnostic.schema_version, SCHEMA_VERSION);
    println!("{}", diagnostic.to_json());
}
```

### Validation and models

`validate(target, &value)` accepts `diagnostic`, `location`, `channel`,
`log_event`, `diagnostics`, `provenance`, `stream_envelope` and `policy`.
Validating a `stream_envelope` validates the envelope schema and then the
wrapped `message` against the message target detected from its fields, with
message errors reported at `/message/<pointer>`. `validate_profile(&profile)`
validates a profile fragment (metaschema plus namespace ownership lint).

`SCHEMA_VERSION` is `"0.3.0"`. Models carry the 0.3.0 attributes as
first-class fields, never in `unmapped`:

- `Diagnostic.classification`, `Diagnostic.fix` (`Fix`: `applicability`,
  `confidence`, `rationale`, `edits` of `FixEdit`, `links`; unknown fields
  inside `fix` stay inside `fix`);
- `Channel.classification`, `LogEvent.classification`;
- `Diagnostics.provenance` (`Provenance`: `tool`, `schema_version`,
  `input_digest`, `correlation_id`, `produced_at`; unknown subfields stay
  inside `provenance`);
- `StreamEnvelope` (`schema_version`, `seq`, `timestamp`, `correlation_id`,
  `process`, `message`, JSON-LD keywords, `unmapped`); `message` is parsed
  into its model type (`Diagnostic`, `Channel`, `LogEvent` or `Diagnostics`)
  so defaults and unknown fields are applied per model.

Shared vocabulary: `precono::schema().enum_values("classification")`,
`Severity::ALL`, `Level::ALL`, `Status::ALL`, `Classification::ALL`,
`Applicability::ALL`.

`Location` is an abstract, platform-neutral locator: `artifact` (RFC 3986 URI
reference), `range` of `Position`s (`offset` 0-based Unicode scalar values;
`line`/`column` 1-based), `pointer` and `pointer_scheme`, `symbol`, `context`,
plus profile extension attributes keyed `<profile>.<attribute>` preserved in
`Location.unmapped`. JSON-LD keywords `@context`, `@type`, `@id` are
first-class fields. `precono::canonical_json` implements RFC 8785 (JCS).

### Profiles and registry

`Registry::new(profiles)` aggregates profile fragments: `sources()`, `codes()`,
`extensions()`, `channels()`, `resolve_code(code)` (canonical entry key for a
declared code or alias, else `None`), `validate(target, &input)` and
`validate_strict(target, &input)`.

`validate_with_registry(target, input, profiles)` performs source ownership,
code namespace and metadata / Location extension declaration checks.
`validate_with_registry_strict(target, input, profiles)` additionally reports
`/code` `unknown_code` for codes not declared (or aliased) by a profile that
declares a non-empty `codes` map, and `/code` `deprecated_code` when the code
resolves to an entry with `deprecated: true`.

`describe_profile(profile)` returns `{"profile", "profile_version", "source",
"schema_version", "codes", "channels", "extensions", "code_prefixes"}`.
`profile_digest(profile)` is the lowercase hex SHA-256 of the canonical JSON
of the profile with the top-level `signature` removed.

### Policy

```rust
use precono::{apply_policy, evaluate_policy, parse_policy};
use serde_json::json;

let policy = parse_policy(&json!({
    "schema_version": "0.3.0",
    "filter": "acme=warn",
    "routing": "*=>otlp://",
    "suppressions": [{
        "selector": "ACME_OLD",
        "owner": "ronald",
        "expires": "2027-01-01T00:00:00Z"
    }]
}))?;
let decision = evaluate_policy(&policy, &message, "2026-12-29T00:00:00Z");
let decisions = apply_policy(&policy, &messages, "2026-12-29T00:00:00Z");
# Ok::<(), precono::ValidationErrors>(())
```

`parse_filter(expr)` parses `selector=level` comma-separated rules;
`parse_routing(expr)` parses `selector=>sink` rules (sinks match
`^[a-z][a-z0-9+.-]*://`); `parse_policy(&value)` validates the policy schema
and grammar and returns a `Policy`. `evaluate_policy` resolves the most
specific matching selector over candidate names (`Diagnostic`: `[code, source]`,
`LogEvent`: `[channel, first channel segment]`, `Channel`: `[name, source]`),
applies escalation to diagnostics, then checks filter → suppression → sampling
(sampling is deterministic over the canonical JSON SHA-256), returning a
`Decision` `{emit, sinks, severity, reason}`. `apply_policy` evaluates each
message in order and enforces `budget.max` (later emissions get
`reason: "budget"`).

### Derived computations

- `content_key(&diagnostic, input_digest)` — SHA-256 of the canonical JSON of
  `{code, input_digest?, location?}`.
- `filter_by_artifacts(&diagnostics, artifacts)`.
- `Baseline` — `from_json` / `from_value` / `to_json` / `to_value`, `diff`
  (`new`, `resolved`, `unchanged`, `counts`), `update`.
- `escalate_multiplicity(&diagnostics, input_digest)` — escalates every
  occurrence of a content key by the group's multiplicity, capped at `error`.
- `attestation(&diagnostics, tool, input_digest)` — in-toto Statement with
  the payload digest as subject and sorted content keys in the predicate.

### Classification and redaction

`Classification` is ordered `public < internal < private < secret`
(`rank()`, `max()`, `min()`, `allows()`). `resolve_classification(&labels)`
returns the most restrictive label (`None` when empty). `redact_value(value,
classification, max)` replaces a value with `"[redacted]"` when its label
exceeds `max`; `redact_fields(fields, labels, max)` does the same per field;
`redact_message(message, max)` redacts the content-bearing fields (`message`,
`notes`, `description`, `metadata`, `attributes`) of a message whose
`classification` exceeds `max`. `SinkRestriction { uri, max_classification }`
and `allowed_sinks(classification, &sinks)` restrict messages to sinks whose
maximum accepted label accommodates them.

### Projections

`to_sarif(diagnostics)`, `to_lsp(diagnostics, &documents)`,
`to_lsp_code_actions(diagnostics, &documents)` and `to_otlp(diagnostics)`
accept a `Diagnostics` model or a `{"diagnostics": [...]}` payload value.
`documents` is a `projections::Documents` (`BTreeMap<String, String>` from
artifact URI to text) used to convert offsets into 0-based lines and UTF-16
code-unit characters with LF newline normalisation.

### Streams

`encode_stream(messages, process, correlation_id, timestamp, start_seq)` emits
LF-terminated canonical JSONL envelopes (`seq` from `start_seq`, timestamp
defaulting to the current UTC time). `decode_stream(jsonl)` parses envelopes
(ignoring blank lines, applying defaults and preserving unknown fields).
`sink_from_env(env)` resolves `PRECONO_ENDPOINT`, then `PRECONO_SINK`, then
`jsonl://stdout`; `correlation_id_from_env(env)` resolves
`PRECONO_CORRELATION_ID`, then the trace-id of a 4-field `TRACEPARENT`.

`Diagnostics::to_jsonl(items)` / `Diagnostics::from_jsonl(stream)` and
`LogEvent::to_jsonl(events)` / `LogEvent::from_jsonl(stream)` remain available
for bare message streams.

### CLI (`precono`)

```text
precono validate [--profile FILE]... [--registry FILE]... [--strict] FILE...
precono canonicalize FILE
precono collect [--merge] [--from sarif|github-annotations] [options] FILE...
precono run [--preset NAME | --check NAME | --all-checks] [options]
precono report --format FORMAT [options] FILE...
precono profile validate|digest|trust ...
precono schema [NAME]
precono init [--dir DIR] [--force] [--preset NAME]...
precono doctor [--config FILE] [--dir DIR] [--json]
precono completions bash|zsh|fish|powershell
precono version
precono migrate FILE
precono fix [--unsafe] [--in-place|--diff] [--verify CHECK] DIAGNOSTICS_FILE ARTIFACT_FILE...
precono repair --check NAME [--max-rounds N] [--config FILE] [--output FILE]
```

- `validate` detects the document type by the canonical dispatch rule, in
  order: a `message` object (without message-target discriminator keys) is a
  StreamEnvelope; `diagnostics` is Diagnostics; `severity`/`code` is a
  Diagnostic; `channel`/`timestamp` is a LogEvent; `name` or `level`+`source` is
  a Channel; `tool`/`input_digest` is Provenance; any policy key is a Policy.
  It validates the document, optionally lints profile files and validates
  against the profile registry (`--strict` enables strict registry
  validation). Violations are printed as `path: /pointer [keyword]`.
- `canonicalize` prints the RFC 8785 canonical JSON of one file.
- `collect --merge` reads JSON or JSONL inputs (bare messages, Diagnostics
  payloads or stream envelopes) and writes one `Diagnostics` payload with all
  Diagnostic messages in input order (to `--output FILE` or stdout). With
  `--from sarif` it reads SARIF 2.1.0 logs using the shared `from_sarif`
  contract; with `--from github-annotations` it normalizes GitHub workflow
  command annotations (`::error`/`::warning`/`::notice`).
- `run` executes an existing tool without a shell and normalizes its output to
  one `Diagnostics` payload (or `--output FILE`), preserving the tool exit
  status when parsing succeeds (usage/parse/I/O failures exit `2`). Presets:
  `cargo-json`, `clippy`, `sarif`, `gcc`, `clang`, `eslint`, `ruff`, `mypy`,
  `pyright`, `go-vet`. The `gcc` and `clang` presets accept structured JSON
  diagnostics as well as plain compiler stderr lines (with notes attached and
  `-W...` options normalized to codes); absolute artifact paths inside a
  check's working directory are made relative so outputs and baselines are
  stable across machines. Example:
  `precono run --preset cargo-json -- cargo check --message-format=json`.
  Configured named checks load from `.precono/config.json` (`--check NAME`,
  repeatable, or `--all-checks`); commands are argv arrays never shell strings.
- `report --format FORMAT` reads Precono JSON/JSONL (or `-` for stdin) and
  renders `text`, `agent` (`--budget N`), `github-annotations`, `junit`,
  `checkstyle`, `codeclimate`, `sarif`, `otlp-json` or `otlp-proto` (via
  `--output FILE` or stdout).
- `profile validate|digest|trust` validates profile fragments against the
  profile schema and namespace lint, prints the canonical profile digest, and
  evaluates signed-profile trust against `--trusted-keys FILE` and optional
  `--revoked-keyids FILE` (`--json` for machine-readable output).
- `schema` lists the embedded schema targets (diagnostic, location, channel,
  log_event, diagnostics, profile, dictionary, provenance, stream_envelope,
  policy, enums, dictionary_data, manifest); `schema NAME` prints one embedded
  JSON document (exit `2` on an unknown name).
- `init` creates `.precono/config.json` with checks detected from `Cargo.toml`,
  Python project files, `package.json` and `go.mod` (or from repeatable
  `--preset` names), includes the default baseline path, validates the
  generated config and refuses to overwrite an existing file without
  `--force`.
- `doctor` validates the project config, resolves each check working directory,
  looks up each check command on `PATH` (or relative to the working directory),
  reports baseline status and exits `1` on any error. `--json` prints a
  canonical JSON report.
- `completions SHELL` prints a completion script for `bash`, `zsh`, `fish` or
  `powershell` to stdout, covering top-level commands, subcommands and common
  options.
- `version` (and `--version`) prints the crate version.
- `migrate FILE` migrates a schema 0.1/0.2 document to 0.3.0 (including the
  Location `document`/`element_id`/`line`/`column`/`span` mapping) and prints
  its canonical JSON.
- `fix` applies safe machine-applicable `fix.edits` from a Diagnostics payload
  (or array of diagnostics) to the given artifact files, prints the canonical
  JSON result (`sources`, `applied`, `skipped`), and with `--in-place` rewrites
  changed files through a transactional multi-file write (rolled back on
  failure); `--unsafe` also applies unsafe fixes. `--diff` prints a unified
  diff preview without writing; `--in-place --verify CHECK` reruns a configured
  check and adds a `verification` report (`resolved`, `remaining`, `new`,
  keys), exiting `1` when diagnostics remain or new regressions appear.
- `repair --check NAME` runs a configured check, applies safe fixes in place
  transactionally, reruns the check and verifies in up to `--max-rounds`
  rounds (default 3). It prints a JSON report (`rounds`, `applied`, `skipped`,
  `resolved`, `remaining`, `new`, keys, `changed_files`, `round_details`) and
  exits `1` when diagnostics remain or new regressions appear.

Configured check commands are executed without a shell and with a scrubbed
environment (`PATH`, `HOME`, toolchain homes, temp and locale variables only);
tokens and cloud/CI secrets are not inherited. `precono-mcp` additionally
requires `--allow-exec` before it will execute configured checks.

`collect` and `report` share baseline/delta options: `--baseline FILE`
(emit only new diagnostics by default; `--include-unchanged` keeps all),
`--update-baseline FILE`, `--diff-out FILE`, `--changed-files FILE` and
`--diff-base REF` (`git diff --name-only REF...HEAD`). They also accept
`--max-classification LEVEL` and `--redaction-mode redact|drop` to enforce the
classification boundary before output; with configured profiles, effective
classification also considers profile channel and extension declarations.

Example `.precono/config.json` (shared by `precono run`, `precono fix
--verify`, the MCP server and the GitHub Action):

```json
{
  "config_version": 1,
  "baseline": ".precono/baseline.json",
  "checks": {
    "lint": {
      "preset": "eslint",
      "command": ["npx", "eslint", "--format", "json", "."],
      "description": "Lint JavaScript"
    }
  }
}
```

Custom tools can use `"preset": "custom"` with an `adapter`:

```json
{
  "checks": {
    "mytool": {
      "preset": "custom",
      "command": ["mytool", "--json"],
      "adapter": {
        "format": "json",
        "items": "results",
        "source": "mytool",
        "fields": {
          "code": "rule",
          "message": "message",
          "severity": "level",
          "file": "path",
          "line": "line",
          "column": "column",
          "end_line": "end_line",
          "end_column": "end_column",
          "notes": "notes"
        }
      }
    }
  }
}
```

Supported adapter formats are `json` (root array or `items` dot-path; defaults
to `diagnostics`/`results` arrays), `jsonl` (one JSON object per line) and
`regex` (a `pattern` with named capture groups or `fields` mappings for
`code`, `message`, `severity`, `file`, `line`, `column`, `end_line`,
`end_column`, `notes`). Optional adapter fields: `source` (default `custom`),
`code_prefix`, `default_severity` (default `warning`) and `stream`
(`stdout`/`stderr`). Unknown fields and invalid patterns are rejected with
exit `2`.

Wave-3 helpers: `negotiate_schema`, `profile_trust` (federation),
`apply_fixes`, `to_agent_context`, `migrate`, `to_github_annotations`,
`to_junit`, `to_checkstyle` and `to_codeclimate`.

Exit codes: `0` ok, `1` validation/parse error, `2` usage/IO error.
`--profile` loads one fragment, an array of fragments, or a registry object
with a `profiles` map/array; `--registry` accepts the same shapes.

### Aggregator (`preconod`)

`preconod` reads JSONL stream envelopes from stdin, `--input FILE...` or
`--listen SOCKET` (Unix domain socket), validates diagnostics against
`--profile FILE...` / `--registry FILE...` profiles, optionally deduplicates,
and routes messages to sinks.

- `--strict-errors` — exit `1` when registry validation reported violations
  (violations are always printed to stderr; unknown/deprecated codes are
  checked in strict mode).
- `--dedupe` — drop repeated diagnostics (by content key) and log events (by
  canonical JSON), reporting `preconod: dedupe: <kept> kept, <dropped> dropped`
  on stderr.
- `--policy FILE` — validate the policy document (schema + grammar; an
  invalid policy exits `2`) and evaluate every message with the 0.3.0 policy
  engine: filter levels, severity escalation (applied to emitted diagnostics),
  expiring suppressions, deterministic sampling, routing to the sinks named in
  the policy `routing` rules, and a run-wide `budget.max`. Dropped messages are
  counted in the stderr summary
  `preconod: policy: <emitted> emitted, <dropped> dropped (...)`. The file is
  re-read automatically when its contents change; an invalid reload reports
  `preconod: policy: reload failed` on stderr and keeps the last valid policy.
- `--dry-run` — evaluate policy/dedupe and report counts without writing to
  sinks (sink files are not opened or truncated).
- `--explain` — print one deterministic decision line per message on stderr:
  `preconod: explain: <label> drop reason=<reason>` or
  `preconod: explain: <label> emit reason=<reason> sinks=<s1,s2|- > severity=<severity|->`.
- `--metrics-json FILE` — write a final JSON summary
  (`received`, `emitted`, `dropped`, `by_reason`, `input_errors`, `sink_errors`,
  `redacted`, `classification_dropped`).
- `--max-classification LEVEL`, `--redaction-mode redact|drop` and
  `--sink-clearance URI=LEVEL` (repeatable) — enforce the classification
  boundary: labels above a sink's clearance are redacted (schema-valid content
  fields become `[redacted]`) or dropped for that sink; effective
  classification also comes from profile channel/extension declarations.
- `--http-retries N` (default `2`), `--http-retry-delay-ms N` (default
  `200`) and `--http-header NAME=VALUE` (repeatable) — OTLP HTTP/protobuf
  delivery retries connect/timeout errors and HTTP 429/5xx responses with
  backoff, and sends the configured headers (invalid names or CR/LF are
  rejected) on every attempt.
- `--sink URI` (repeatable) — `text://`, `jsonl://`, `sarif://`, `otlp://`,
  `agent://`, `github-annotations://`, `junit://`, `checkstyle://` or
  `codeclimate://` with target `stdout`, `stderr` or a file path, or
  `otlp-http://HOST:PORT[/path]` (default path `/v1/logs`), which POSTs OTLP
  JSON logs over HTTP/1.1 (`Content-Type: application/json`), or
  `otlp-proto://HOST:PORT[/path]`, which POSTs the same OTLP logs encoded as a
  proto3 `ExportLogsServiceRequest` (`Content-Type: application/x-protobuf`,
  `ResourceLogs.schema_url = "https://precono.org/schema/0.3/"`) (plain HTTP;
  no TLS). Default `text://stdout`. When a policy routing rule matches, its sinks
  are used; otherwise the explicit `--sink` flags apply. Text lines are
  `severity CODE: message` for diagnostics and `level channel: message` for log
  events; JSONL emits canonical JSON messages; SARIF and OTLP accumulate
  diagnostic projections. Non-2xx HTTP responses are reported on stderr and
  cause exit `1`.

### Language server (`precono-lsp`)

`precono-lsp` is a reference Language Server Protocol 3.18 server over stdio
(JSON-RPC 2.0 with `Content-Length` framing):

- lifecycle: `initialize` (UTF-16 position encoding, incremental document
  sync, quickfix `codeActionProvider`, `diagnosticProvider` with workspace
  diagnostics), `shutdown`, `exit`;
- `textDocument/didOpen`, `didChange` (full or incremental UTF-16 range
  changes, multiple changes per notification), `didClose`: validates the
  buffer using the canonical CLI document-target detection;
- **pull diagnostics**: `textDocument/diagnostic` and `workspace/diagnostic`
  return full reports with source-mapped ranges (JSON pointers resolved to
  spans; parse errors at their line/column), `code` = schema keyword,
  `codeDescription` linking to the schema reference and
  `data: {pointer, keyword}`. Clients without pull support receive
  `textDocument/publishDiagnostics` pushes on open/change/close;
- `textDocument/codeAction`: returns `quickfix` code actions built from
  `Diagnostic.fix.edits` as LSP `WorkspaceEdit` changes, with `isPreferred`
  for `safe` fixes; artifact paths are resolved relative to the open document
  and converted to `file://` URIs.

### MCP server (`precono-mcp`)

`precono-mcp` is a stdio Model Context Protocol server for AI agents:

- **MCP 2026-07-28** stateless requests: `server/discover`, per-request
  `_meta["io.modelcontextprotocol/protocolVersion"]`, `resultType`,
  `ttlMs`/`cacheScope` on cacheable results and `serverInfo` result metadata;
  unsupported requested versions return JSON-RPC error `-32022`.
- **Legacy clients**: `initialize` (protocol versions 2024-11-05 through
  2025-11-25), `notifications/initialized` and `ping`.
- **Tools** (deterministic order, JSON Schema 2020-12 input/output schemas,
  read-only annotations except the write-gated apply tool):
  `precono_validate`, `precono_canonicalize`, `precono_migrate`,
  `precono_fix`, `precono_agent_context`, `precono_negotiate_schema`,
  `precono_profile_trust`, `precono_ci_format`, `precono_schema`, plus
  workspace-aware tools backed by `.precono/config.json`:
  `precono_list_checks`, `precono_collect`, `precono_context` (optional
  baseline filtering and token budget), `precono_preview_fix`,
  `precono_apply_fix` (dry-run by default; writes require the server
  `--allow-write` flag; only `safe` fixes; workspace-confined), and
  `precono_verify` (resolved/remaining/new diagnostics using content keys).
- **Workspace flags**: `--workspace DIR`, `--config FILE`, `--allow-write`,
  `--allow-exec` (required before configured checks may execute; default off),
  `--trusted-config-sha256 HASH` (repeatable pin for `.precono/config.json`;
  mismatches fail closed), `--timeout SECONDS` (default 120),
  `--max-output-bytes N` (default 8 MiB), `--profile`/`--registry`,
  `--max-classification`, `--redaction-mode`.
- **Output schemas and errors**: every tool has a precise JSON Schema 2020-12
  `outputSchema`; execution errors return `isError: true` with a PS 0003
  `Diagnostics` payload in `structuredContent` (`MCP_TOOL_ERROR`).
- **Prompts**: `prompts/list` and `prompts/get` provide `precono_triage` and
  `precono_repair` safe-workflow prompts (advertised in capabilities).
- **HTTP transport**: `--http ADDR` serves a stateless JSON-RPC endpoint at
  `POST /mcp` (single or batch JSON-RPC; notifications return `202`), plus
  `GET /healthz` and `GET /.well-known/oauth-protected-resource` (resource
  metadata; set `PRECONO_MCP_PUBLIC_URL`/`PRECONO_MCP_AUTHORIZATION_SERVER` for
  proxy/OIDC deployments). A bearer token from `--http-token-env` (default
  `PRECONO_MCP_TOKEN`) is required by default; `--allow-unauthenticated-http`
  is an explicit local-only override. Responses use `Connection: close`;
  terminate TLS at a reverse proxy. Stdio remains the default mode.
- **Resources**: `precono://schema/0.3/<target>` for every embedded schema,
  vocabulary and manifest document (`resources/list`, `resources/read`,
  `resources/templates/list`).

Run it directly (`precono-mcp`), via `cargo install precono`, from the
release archives, from the universal MCPB bundle
(`precono-mcp-<version>.mcpb` on every GitHub release), or discover it in the
MCP Registry as `io.github.precono/precono-mcp` (`server.json`). The OCI image
`ghcr.io/precono/precono-mcp:<version>` is also published by the Release
workflow. A typical MCP client configuration:

```json
{
  "mcpServers": {
    "precono": {
      "command": "precono-mcp"
    }
  }
}
```

The MCPB bundle embeds `precono-mcp` for `darwin-arm64`, `darwin-x64`,
`linux-arm64`, `linux-x64` and `win32-x64` and a minimal Node.js launcher
(`server/index.js`) that selects the host binary. The Release workflow builds
the bundle in its `mcpb` job and attaches it to the GitHub release;
`.github/workflows/mcp-registry.yml` then syncs `server.json` (version, asset
URL and SHA-256), publishes the registry entry with GitHub OIDC, and opens an
auto-merged pull request recording the MCPB SHA-256 in `server.json` on `main`
(the workflow dispatches CI on that branch because a pull request opened with
`GITHUB_TOKEN` does not trigger `pull_request` workflows itself).

The Release workflow also pushes `ghcr.io/precono/preconod` and
`ghcr.io/precono/precono-mcp` to GHCR. Both container packages are publicly
pullable, so anonymous `docker pull` works without authentication.

## Tests

```sh
git submodule update --init
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

## Packaging and distribution

### Installation

- **crates.io** — `cargo add precono`; `cargo install precono` (or `cargo binstall precono`) installs the `precono`, `preconod`, `precono-lsp` and `precono-mcp` binaries.
- **One-line installer** — `curl -fsSL https://github.com/precono/precono-rs/releases/latest/download/install.sh | sh`
  downloads the archive for the current macOS/Linux platform, verifies it
  against the release `SHA256SUMS`, and installs the four binaries into
  `~/.local/bin`, including musl Linux detection (override with
  `PRECONO_VERSION`, `PRECONO_INSTALL_DIR` and `PRECONO_TARGET`).
- **Prebuilt archives** — every GitHub release attaches
  `precono-<version>-<target>.tar.gz` for `x86_64-unknown-linux-gnu`,
  `aarch64-unknown-linux-gnu`, `x86_64-unknown-linux-musl`,
  `aarch64-unknown-linux-musl`, `x86_64-apple-darwin`, `aarch64-apple-darwin`,
  `x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc`, each containing
  `precono`, `preconod`,
  `precono-lsp` and `precono-mcp`, plus `SHA256SUMS` covering all release
  assets, `install.sh`, a CycloneDX 1.5 `sbom.json` generated from
  `Cargo.lock`, and GitHub build-provenance attestations covering the
  archives, MCPB bundle, package metadata, installer, SBOM and checksum
  manifest.
- **Docker** — the Release workflow publishes multi-architecture
  (`linux/amd64`, `linux/arm64`) `ghcr.io/precono/preconod` (`:latest` and the
  version tag) and `ghcr.io/precono/precono-mcp` images with BuildKit SBOM and
  provenance attestations; images run as numeric UID/GID `10001:10001` and
  carry OCI version/revision labels. Both images are publicly pullable.
- **MCPB / MCP Registry** — every GitHub release attaches
  `precono-mcp-<version>.mcpb` (universal macOS/Linux/Windows bundle, built
  reproducibly with fixed timestamps and sorted entries); the MCP Registry
  entry `io.github.precono/precono-mcp` (`server.json`) is published from it
  by `.github/workflows/mcp-registry.yml` after each release.
- **Homebrew / Scoop** — install with `brew install precono/tap/precono` or
  `scoop bucket add precono https://github.com/precono/scoop-bucket` followed
  by `scoop install precono` (x64 and arm64 Windows). Every GitHub release
  attaches `precono.rb` and `scoop-precono.json` generated from the release
  archives; the
  `precono/homebrew-tap` and `precono/scoop-bucket` repositories sync their
  formula/manifest from the latest release on a schedule, and when
  `HOMEBREW_TAP_TOKEN`/`SCOOP_BUCKET_TOKEN` secrets are configured the Release
  workflow updates them immediately as well.
- **GitHub Actions** — composite action in this repository (`action.yml`):
  `uses: precono/precono-rs@<tag>` with `mode: collect` runs configured checks
  or ingests `from` artifacts (`sarif`/`github-annotations`), writes
  `precono.json`, GitHub annotations, a job summary, `precono.sarif`, optional
  baseline diff and safe-fix preview artifacts, and can upload the artifact or
  SARIF to code scanning. `mode: validate` (default) keeps the original
  `files:`/`args:` interface. `max-classification` and `redaction-mode` inputs
  enforce the classification boundary before reports/artifacts; downloaded
  release archives are verified against the release `SHA256SUMS` asset (and
  `gh attestation verify` when `gh` is available). See also
  `scripts/test-action.sh`, `scripts/test-package-metadata.sh`,
  `scripts/test-checksum.sh`, `scripts/test-sbom.sh`,
  `scripts/test-mcpb.sh`, `scripts/test-install.sh` and
  `scripts/test-release-metadata.sh`.
- **pre-commit** — `.pre-commit-hooks.yaml` exposes the `precono-validate`
  hook (`precono validate` on changed JSON files).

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

## Schema 0.3

- `SCHEMA_VERSION` and parse defaults are `0.3.0`; `$id`s are
  `https://precono.org/schema/0.3/<file>`.
- New shared enums `classification` and `applicability`.
- `Diagnostic.fix` (applicability, confidence bounded by `maximum`, rationale,
  edits with Locations, links), `Diagnostic`/`Channel`/`LogEvent`
  `classification`, `Diagnostics.provenance`.
- `provenance`, `stream_envelope` and `policy` validation targets.
- `maximum` keyword support.
- Profile code lifecycle (`deprecated`, `replacement`, `aliases`), extension
  and channel `classification`, and detached `signature`; strict registry
  validation; `profile_digest`, `resolve_code`, `describe_profile`.
- Policies, projections, derived computations, stream helpers and the
  `preconod` aggregator (see above).
