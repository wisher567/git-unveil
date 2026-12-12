# `git-unveil` Developer Guide

## Commands
- `cargo fmt --check`
- `cargo clippy --all-targets -- -D warnings`
- `cargo clippy --features all-formats --all-targets -- -D warnings`
- `cargo test --all-targets`
- `cargo test --features all-formats --all-targets`
- `cargo check --no-default-features --features pure-rust`

## Architecture
- `src/probe.rs`: Pre-format detection (empty, Git LFS pointer, magic bytes, ZIP central directory sniffing for DOCX/XLSX/ODS vs plain ZIP). SVG is intentionally excluded so Git's native text diff and merge remain intact.
- `src/traits.rs`: Strongly typed `FormatCodec` + object-safe `FormatDriver` blanket adapter with `catch_unwind` panic isolation.
- `src/formats/*`: Default v0.1 codecs (`sqlite`, `excel`, `parquet`) plus optional `all-formats` experimental codecs (`docx`, `pdf`, `archive`, `image` metadata-only). Every capped/preview output includes a full-content SHA-256 and explicit truncation notice.
- `src/diff/*` & `src/render/*`: Format-agnostic `DiffReport` AST rendered to Terminal (ANSI), GitHub Markdown (60 KB budget), and JSON (`schema_version: 1`).
- `src/git/*`: Idempotent `install` / `uninstall` / `doctor` wiring `.gitattributes` (`-text -merge diff=unveil`) and `.gitconfig` (`cachetextconv = true`).

## Invariants
- Never call `.unwrap()` or `.expect()` in `src/`.
- Canonical `textconv` output must never embed input file paths or wall-clock timestamps.
- Always enforce `ExtractLimits` / `BudgetedReader` and pass untrusted strings through `crate::sanitize`.
