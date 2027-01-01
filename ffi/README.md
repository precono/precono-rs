# precono-ffi

C ABI for the Rust Precono core, used by non-Rust language bindings (Go via cgo, and any other C-capable runtime).

Every function accepts UTF-8 JSON strings and returns a heap-allocated JSON envelope:

```json
{"ok": true, "result": ...}
```

or

```json
{"ok": false, "error": "..."}
```

Release returned strings with `precono_string_free`.

Build a static or shared library with `cargo build --manifest-path ffi/Cargo.toml --release`.
