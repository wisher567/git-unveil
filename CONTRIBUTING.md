# Contributing to `git-unveil`

Contributions are welcome — especially new format codecs, adversarial edge-case tests, and performance improvements!

## Development Workflow

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

## Adding a New Format Codec

1. Add a variant to `FormatId` in `src/traits.rs` and detection logic in `src/probe.rs`.
2. Implement `CanonicalText` and `FormatCodec` in `src/formats/<format>.rs`.
   - Canonical output **must be 100% deterministic**, LF-only, sanitized via `crate::sanitize::sanitize_text`, and must never embed input file paths or wall-clock timestamps.
   - Respect `ExtractLimits` (`max_rows`, `max_cols`, `max_bytes`, `max_entries`, `max_pages`, `max_decompress_bytes`).
   - Avoid `.unwrap()` / `.expect()` in library code.
3. Register the codec in `src/formats/mod.rs` behind an optional Cargo feature enabled in `default`.
4. Add unit tests and end-to-end CLI tests in `tests/cli_integration.rs`.
