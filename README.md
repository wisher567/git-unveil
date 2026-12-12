# `git-unveil`

**Replace `Binary files differ` in `git diff` and `Binary file not shown` in Pull Requests with deterministic semantic diffs.**

`git-unveil` is a single-binary, zero-runtime-dependency Rust CLI built for **SQLite, Excel, and Parquet** (with optional experimental codecs for DOCX, PDF, archives, and image metadata). No Python, DuckDB, Poppler, or `sqlite3` required.

![git-unveil demo](assets/demo.gif)

---

## Before vs. After

**Before (`git diff budget.xlsx`):**
```text
Binary files a/budget.xlsx and b/budget.xlsx differ
```

**After `git unveil install` (`git diff budget.xlsx` via `textconv`):**
```diff
 === Sheet: Budget (3 rows x 3 cols) ===
  R1: Department	Q1_USD	Owner
-R2: Infra	500	Alice
-R3: AI_Compute	1200	Bob
+R2: Infra	950	Alice
+R3: AI_Compute	1850	Bob
+R4: Security	400	Cara
```

**Direct cell-level & row-level diff (`git unveil diff`):**
```text
$ git unveil diff .demo_v1/budget.xlsx budget.xlsx
[excel] .demo_v1/budget.xlsx -> budget.xlsx (Modified)
1 sheet(s) changed, 3 change(s)

## Sheet: Budget (3 cell changes)
    Cell | Old | New
  ~ B2 | 500 | 950
  ~ B3 | 1200 | 1850
  + R4 | (inserted row) | Security | 400 | Cara
```

```text
$ git unveil diff .demo_v1/app.sqlite app.sqlite
[sqlite] .demo_v1/app.sqlite -> app.sqlite (Modified)
1 table(s) changed, 3 row delta(s)

## Table: users (3 row change(s) (3 -> 3 total rows))
    Key | id | name | role
  ~ 2 | 2 | Bob | user -> maintainer
  - 3 | 3 | Dave | guest
  + 4 | 4 | Cara | security
```

---

## Install & Usage

```bash
# Default v0.1 build (SQLite, Excel, Parquet)
cargo install --path .

# Optional: include experimental DOCX, PDF, archive, and image metadata codecs
cargo install --path . --features all-formats
```

Because the binary is named `git-unveil`, Git automatically exposes it as **`git unveil`**:

```bash
git unveil install             # Configure current repo (.gitattributes + .git/config)
git unveil install --private   # Keep config local in .git/info/attributes
git unveil install --global    # Enable across all repositories
git unveil doctor              # Verify Git wiring and cachetextconv
git unveil uninstall           # Cleanly remove managed blocks
```

Direct semantic diffs (terminal, GitHub Markdown, or JSON):
```bash
git unveil diff old.xlsx new.xlsx
git unveil diff old.sqlite new.sqlite --format markdown
git unveil diff old.parquet new.parquet --format json --exit-code
```

---

## Supported Formats

| Format | Extensions | Status | What `git-unveil` Extracts & Diffs |
| :--- | :--- | :--- | :--- |
| **SQLite** | `.sqlite`, `.sqlite3`, `.db` | **Stable** *(default)* | Schema DDL diff + primary-key-ordered row deltas (`VACUUM`-deterministic, WAL-safe). Full file hash added when `--max-rows` truncates. |
| **Excel / Spreadsheets** | `.xlsx`, `.xlsm`, `.xlsb`, `.xls`, `.ods` | **Stable** *(default)* | Row-insertion-aware cell diffs (`B2: 500 -> 950`, `+ R4 (inserted row)`), optional formulas (`--include-formulas`), full file SHA-256. |
| **Apache Parquet** | `.parquet` | **Preview** *(default)* | Schema columns/types, row counts, aggregated null stats, bounded row preview (`--max-rows`), and `full_file_sha256` (not a full row-by-row diff on large files). |
| **Git LFS Pointers** | Any LFS pointer | **Stable** *(default)* | Detects LFS pointers cleanly and diffs `oid` + `size` without failing binary parsers. |
| **DOCX** | `.docx` | Experimental *(`all-formats`)* | Metadata, paragraphs, Markdown tables, tracked changes (`[+ins:]`, `[-del:]`), full file SHA-256. |
| **PDF** | `.pdf` | Experimental *(`all-formats`)* | `Info` metadata, page count, per-page text diff, encrypted/scanned diagnostics, full file SHA-256. |
| **Archives** | `.zip`, `.tar`, `.tar.gz`, `.tgz` | Experimental *(`all-formats`)* | Sorted entry manifest (sizes, SHA-256/CRC32, volatile `mtime` omitted by default), full file SHA-256. |
| **Raster Images** | `.png`, `.jpg`, `.jpeg`, `.gif`, `.webp` | Metadata only *(`all-formats`)* | Dimensions, format, file size, sorted EXIF tags, and `full_file_sha256` (**no pixel diff**). |

> **Note on `.svg`:** SVG files are intentionally excluded — SVG is already XML text, so Git's native text diff and 3-way merge handle it better.

---

## GitHub Pull Request Action

```yaml
name: Binary Diff Summary
on:
  pull_request:

permissions:
  contents: read
  pull-requests: write

jobs:
  unveil:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0
          lfs: true # Required if your repo tracks binary files in Git LFS
      - uses: YOUR_USERNAME/git-unveil@v0.1.0
```

**Action Caveats:**
- **Fork PRs:** On public repositories, GitHub grants `pull_request` workflows from forks a **read-only `GITHUB_TOKEN`**, so posting PR comments returns `403`. `git-unveil` always writes the full Markdown diff to the workflow **Job Summary** (`$GITHUB_STEP_SUMMARY`) and skips the comment step gracefully instead of failing CI. Never check out untrusted PR code under `pull_request_target`.
- **Git LFS:** Without `lfs: true` in `actions/checkout`, Git only checks out LFS pointer files, so `git-unveil` will diff pointer metadata (`oid` + `size`) rather than file contents.

---

## Security & Limits

See [SECURITY.md](SECURITY.md) for zip-bomb budgets, SQLite read-only/defensive hardening, ANSI/Markdown injection defenses, and truncation hash guarantees.

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
