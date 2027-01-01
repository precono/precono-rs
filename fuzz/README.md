# Fuzzing

`fuzz_validate` is a [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz)
(libFuzzer) target covering every `precono::validate` schema target, profile
lint, strict registry validation, and RFC 8785 canonical JSON fixed-point
idempotence.

```sh
cargo install cargo-fuzz
cargo +nightly fuzz run fuzz_validate -- -max_total_time=60
```

The `fuzz` directory is not included in the published crate (`Cargo.toml`
`include` list), so the fuzz dependencies never reach crates.io consumers.
