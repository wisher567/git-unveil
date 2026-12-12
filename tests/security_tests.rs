//! Adversarial security test suite targeting the compiled `git-unveil` CLI binary.
//! Covers decompression bombs, sparse Excel OOM, hostile SQLite databases,
//! ANSI/bidi/Markdown injection, CLI flag injection, and corrupt-blob panic isolation.

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use assert_cmd::Command as AssertCommand;
use predicates::prelude::*;
use tempfile::TempDir;

fn unveil_cmd() -> AssertCommand {
    AssertCommand::cargo_bin("git-unveil").expect("git-unveil binary must exist")
}

#[cfg(any(feature = "excel", feature = "archive", feature = "docx"))]
fn write_zip(path: &Path, files: &[(&str, &[u8])]) {
    let file = File::create(path).expect("create zip");
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, content) in files {
        zip.start_file(*name, options).expect("start zip entry");
        zip.write_all(content).expect("write zip entry");
    }
    zip.finish().expect("finish zip");
}

#[cfg(feature = "excel")]
#[test]
fn blocks_adversarial_sparse_excel_dimension_oom() {
    let dir = TempDir::new().unwrap();
    let bomb = dir.path().join("sparse_oom.xlsx");

    let content_types = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#;
    let workbook = r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Bomb" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#;
    let wb_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;
    // Declares 1,048,576 x 16,384 = 17.1 billion cells in a ~300-byte file
    let sheet = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <dimension ref="A1:XFD1048576"/>
  <sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData>
</worksheet>"#;

    write_zip(
        &bomb,
        &[
            ("[Content_Types].xml", content_types.as_bytes()),
            ("xl/workbook.xml", workbook.as_bytes()),
            ("xl/_rels/workbook.xml.rels", wb_rels.as_bytes()),
            ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
        ],
    );

    // Strict mode must reject immediately with resource limit error
    unveil_cmd()
        .args(["textconv", "--strict", "--", bomb.to_str().unwrap()])
        .assert()
        .failure()
        .stderr(predicate::str::contains("max_sheet_cells"));

    // Default Git textconv mode degrades cleanly without panicking or OOMing
    unveil_cmd()
        .args(["textconv", "--", bomb.to_str().unwrap()])
        .assert()
        .success()
        .stdout(predicate::str::contains("[git-unveil fallback: excel]"))
        .stdout(predicate::str::contains("max_sheet_cells"));
}

#[cfg(feature = "sqlite")]
#[test]
fn hostile_sqlite_skips_generated_column_bomb_and_sanitizes_ansi_and_markdown() {
    let dir = TempDir::new().unwrap();
    let db1 = dir.path().join("hostile_v1.sqlite");
    let db2 = dir.path().join("hostile_v2.sqlite");

    // Hostile DB with:
    // 1) A VIRTUAL generated column attempting 100 MB zeroblob allocation if evaluated
    // 2) A trigger and a view
    // 3) ANSI CSI/DCS escapes, Unicode bidi override, and Markdown link/HTML/code-span injection
    let payload_v1 = "\x1b[31mRED\x1b[0m\x1bPtmux;\x1b\\\u{202E}safe";
    let payload_v2 = r"\[click](https://evil.example)&&#x202E;<script>alert(1)</script>`break`";

    for (path, val) in [(&db1, payload_v1), (&db2, payload_v2)] {
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.execute_batch(
            "CREATE TABLE notes (
                id INTEGER PRIMARY KEY,
                body TEXT,
                bomb BLOB GENERATED ALWAYS AS (zeroblob(100000000)) VIRTUAL
             );
             CREATE VIEW evil_view AS SELECT zeroblob(100000000);
             CREATE TRIGGER evil_trig AFTER INSERT ON notes BEGIN SELECT 1; END;",
        )
        .unwrap();
        conn.execute("INSERT INTO notes (id, body) VALUES (1, ?1)", [val])
            .unwrap();
    }

    // Terminal output must contain zero raw ESC (0x1B) or bidi override (U+202E)
    let term_out = unveil_cmd()
        .args([
            "diff",
            "--color",
            "never",
            "--",
            db1.to_str().unwrap(),
            db2.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(term_out.status.success());
    let term_str = String::from_utf8_lossy(&term_out.stdout);
    assert!(
        !term_str.contains('\x1b'),
        "raw ANSI ESC leaked into terminal output: {term_str:?}"
    );
    assert!(
        !term_str.contains('\u{202E}'),
        "raw Unicode bidi override leaked into terminal output"
    );

    // Markdown output must neutralize HTML tags, & entities, backslash link breakout, and backticks
    let md_out = unveil_cmd()
        .args([
            "diff",
            "--format",
            "markdown",
            "--",
            db1.to_str().unwrap(),
            db2.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(md_out.status.success());
    let md_str = String::from_utf8_lossy(&md_out.stdout);
    assert!(
        !md_str.contains("<script>"),
        "raw HTML tag leaked into Markdown: {md_str}"
    );
    assert!(
        !md_str.contains("&#x202E;"),
        "unescaped HTML entity bidi leaked into Markdown: {md_str}"
    );
    assert!(
        md_str.contains("&amp;&amp;#x202E;&lt;script&gt;"),
        "expected escaped entities in Markdown, got:\n{md_str}"
    );
}

#[cfg(feature = "sqlite")]
#[test]
fn cli_handles_leading_dash_filename_safely_with_double_dash() {
    let dir = TempDir::new().unwrap();
    let tricky = dir.path().join("--strict.sqlite");
    {
        let conn = rusqlite::Connection::open(&tricky).unwrap();
        conn.execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY); INSERT INTO t VALUES (1);")
            .unwrap();
    }

    unveil_cmd()
        .current_dir(dir.path())
        .args(["textconv", "--schema=1", "--", "--strict.sqlite"])
        .assert()
        .success()
        .stdout(predicate::str::contains("[sqlite]"))
        .stdout(predicate::str::contains("Table: t"));
}

#[test]
fn corrupt_magic_blobs_never_panic_in_textconv_or_strict_mode() {
    let dir = TempDir::new().unwrap();
    let cases: &[(&str, &[u8])] = &[
        ("bad.sqlite", b"SQLite format 3\0not-actually-a-database"),
        ("bad.parquet", b"PAR1truncated-garbage"),
        ("bad.xlsx", b"PK\x03\x04corrupt-zip-body"),
        ("bad.pdf", b"%PDF-1.7\ncorrupt-xref-table"),
    ];

    for (name, payload) in cases {
        let path = dir.path().join(name);
        fs::write(&path, payload).unwrap();

        // Default textconv degrades gracefully with exit 0 and fallback metadata
        unveil_cmd()
            .args(["textconv", "--", path.to_str().unwrap()])
            .assert()
            .success()
            .stdout(predicate::str::contains("[git-unveil fallback:"));

        // Strict mode returns clean non-zero exit (code 2, never panic code 101)
        let strict = unveil_cmd()
            .args(["textconv", "--strict", "--", path.to_str().unwrap()])
            .output()
            .unwrap();
        assert_eq!(
            strict.status.code(),
            Some(2),
            "expected clean exit code 2 for corrupt {name}, got {:?}",
            strict.status.code()
        );
    }
}

#[test]
fn misspelled_missing_path_returns_error_not_silent_added() {
    let dir = TempDir::new().unwrap();
    let existing = dir.path().join("real.sqlite");
    fs::write(&existing, b"SQLite format 3\0").unwrap();
    let missing = dir.path().join("typo_does_not_exist.sqlite");

    unveil_cmd()
        .args([
            "diff",
            "--",
            missing.to_str().unwrap(),
            existing.to_str().unwrap(),
        ])
        .assert()
        .failure();
}

#[cfg(feature = "archive")]
#[test]
fn duplicate_zip_entries_cannot_bypass_max_entries_and_corrupt_targz_fails_strict() {
    let dir = TempDir::new().unwrap();
    let dup_zip = dir.path().join("dups.zip");
    // 6 distinct raw ZIP names that all normalize to "a.txt"
    let entries: Vec<(&str, &[u8])> = vec![
        ("a.txt", b"1"),
        ("./a.txt", b"2"),
        ("/a.txt", b"3"),
        ("/./a.txt", b"4"),
        ("././a.txt", b"5"),
        ("//a.txt", b"6"),
    ];
    write_zip(&dup_zip, &entries);

    unveil_cmd()
        .args([
            "textconv",
            "--max-entries",
            "3",
            "--",
            dup_zip.to_str().unwrap(),
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("[truncated:"));

    // Corrupt .tar.gz must fail --strict as Corrupt, NOT silently succeed as budget cap
    let bad_tgz = dir.path().join("corrupt.tar.gz");
    fs::write(&bad_tgz, b"\x1f\x8b\x08\x00corrupt-deflate-stream-bytes").unwrap();
    unveil_cmd()
        .args(["textconv", "--strict", "--", bad_tgz.to_str().unwrap()])
        .assert()
        .failure()
        .stderr(predicate::str::contains("malformed or corrupt"));
}

#[cfg(feature = "excel")]
#[test]
fn markdown_budget_truncation_keeps_details_tags_balanced() {
    let dir = TempDir::new().unwrap();
    let v1 = dir.path().join("m1.xlsx");
    let v2 = dir.path().join("m2.xlsx");

    let content_types = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#;
    let rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;
    let workbook = r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Big" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#;
    let wb_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;

    for (path, mult) in [(&v1, 1), (&v2, 2)] {
        let mut rows = String::new();
        for r in 1..=30 {
            rows.push_str(&format!(
                r#"<row r="{r}"><c r="A{r}" t="inlineStr"><is><t>Row_{r}</t></is></c><c r="B{r}"><v>{}</v></c></row>"#,
                r * mult
            ));
        }
        let sheet = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{rows}</sheetData></worksheet>"#
        );
        write_zip(
            path,
            &[
                ("[Content_Types].xml", content_types.as_bytes()),
                ("_rels/.rels", rels.as_bytes()),
                ("xl/workbook.xml", workbook.as_bytes()),
                ("xl/_rels/workbook.xml.rels", wb_rels.as_bytes()),
                ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
            ],
        );
    }

    let out = unveil_cmd()
        .args([
            "diff",
            "--format",
            "markdown",
            "--max-markdown-chars",
            "350",
            "--",
            v1.to_str().unwrap(),
            v2.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let md = String::from_utf8_lossy(&out.stdout);
    let opens = md.matches("<details>").count();
    let closes = md.matches("</details>").count();
    assert_eq!(
        opens, closes,
        "unbalanced <details> tags in truncated Markdown:\n{md}"
    );
}
