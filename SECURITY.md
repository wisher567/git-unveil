# Security & Safety Design

`git-unveil` inspects untrusted binary files (often from external pull requests or third-party repositories). It is designed to fail safely rather than execute code or exhaust memory.

## Threat Mitigations

### 1. No Untrusted Code Execution
- **Excel:** Never evaluates or executes VBA macros (`.xlsm`).
- **PDF:** Never executes embedded PDF JavaScript.
- **SQLite:** Opens databases read-only (`SQLITE_OPEN_READ_ONLY`), enables `SQLITE_DBCONFIG_DEFENSIVE`, disables triggers, views, and `trusted_schema`, skips virtual tables and generated columns (`PRAGMA table_xinfo`), and applies strict `SQLITE_LIMIT_*` caps. When a live `-wal` sidecar exists, only regular bounded DB + `-wal` files (never untrusted `-shm`) are copied into an isolated temporary directory.

### 2. Decompression Bombs & Resource Caps
- ZIP/DOCX/TAR/TAR.GZ streams are read through `BudgetedReader` / `SharedByteBudget` enforcing cumulative decompression caps (`--max-decompress-bytes`, default 64 MiB).
- Excel workbooks are pre-checked for ZIP-bomb expansion and adversarial sparse `<dimension ref="A1:XFD1048576"/>` sheets before parsing.
- All codecs enforce `--max-rows`, `--max-cols`, `--max-bytes`, `--max-entries`, and `--max-pages`.
- **No silent blind spots:** When output is capped or previewed, `git-unveil` always emits a full-content SHA-256 (`full_file_sha256`) and an explicit `[truncated: ...]` notice so changes beyond preview caps remain visible in `git diff` and `git unveil diff`.

### 3. Terminal & Markdown Injection Defense
- Untrusted strings pass through `sanitize_text`, stripping ECMA-48 escape sequences (CSI, OSC, DCS, SOS, PM, APC), control characters, Unicode bidi overrides, and tag codepoints.
- Markdown output escapes `&` and `\` before Markdown punctuation, uses dynamic-length backtick fences for inline code spans and diff blocks, and truncates at clean section boundaries.

### 4. Safe Git Configuration & GitHub Action Handling
- `git unveil install` quotes the executable path with POSIX single-quote escaping and a trailing `--` (preventing shell/flag injection), rejects symlinks, writes `.bak` backups before first modification, and applies `-text -merge diff=unveil` only to binary formats (never text formats like `.svg`).
- `action.yml` passes all `${{ ... }}` values via `env:`, verifies release SHA-256 checksums over HTTPS, writes diffs to `$GITHUB_STEP_SUMMARY` for read-only fork PRs, and never advises checking out untrusted PR code under `pull_request_target`.

## Reporting a Vulnerability
Please open a private security advisory on GitHub rather than a public issue if you discover a parser crash, resource-exhaustion bypass, or injection bug.
