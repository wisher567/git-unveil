use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::process::Command;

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

#[cfg(feature = "docx")]
fn write_minimal_docx(path: &Path, title: &str, body_xml: &str) {
    let core_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/">
  <dc:title>{title}</dc:title>
  <dc:creator>Ada</dc:creator>
</cp:coreProperties>"#
    );
    let doc_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>{body_xml}</w:body>
</w:document>"#
    );
    write_zip(
        path,
        &[
            ("docProps/core.xml", core_xml.as_bytes()),
            ("word/document.xml", doc_xml.as_bytes()),
        ],
    );
}

#[cfg(feature = "excel")]
fn write_xlsx_rows(path: &Path, rows: &[(&str, &str)]) {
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
  <sheets>
    <sheet name="Revenue" sheetId="1" r:id="rId1"/>
  </sheets>
</workbook>"#;
    let wb_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;

    let mut rows_xml = String::new();
    for (idx, (a, b)) in rows.iter().enumerate() {
        let r = idx + 1;
        let b_cell = if b.parse::<i64>().is_ok() {
            format!(r#"<c r="B{r}"><v>{b}</v></c>"#)
        } else {
            format!(r#"<c r="B{r}" t="inlineStr"><is><t>{b}</t></is></c>"#)
        };
        rows_xml.push_str(&format!(
            r#"<row r="{r}"><c r="A{r}" t="inlineStr"><is><t>{a}</t></is></c>{b_cell}</row>"#
        ));
    }

    let sheet = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{rows_xml}</sheetData></worksheet>"#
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

#[test]
fn formats_command_lists_core_formats_and_excludes_svg() {
    unveil_cmd()
        .arg("formats")
        .assert()
        .success()
        .stdout(predicate::str::contains("excel"))
        .stdout(predicate::str::contains("sqlite"))
        .stdout(predicate::str::contains("parquet"))
        .stdout(predicate::str::contains("svg").not());
}

#[cfg(feature = "archive")]
#[test]
fn zip_textconv_and_diff_all_renderers() {
    let dir = TempDir::new().unwrap();
    let old_zip = dir.path().join("v1.zip");
    let new_zip = dir.path().join("v2.zip");

    write_zip(&old_zip, &[("a.txt", b"hello"), ("old.txt", b"bye")]);
    write_zip(&new_zip, &[("a.txt", b"hello world"), ("new.txt", b"hi")]);

    unveil_cmd()
        .args(["textconv", old_zip.to_str().unwrap()])
        .assert()
        .success()
        .stdout(predicate::str::contains("[archive: zip]"))
        .stdout(predicate::str::contains("full_file_sha256:"))
        .stdout(predicate::str::contains("a.txt"));

    unveil_cmd()
        .args([
            "diff",
            old_zip.to_str().unwrap(),
            new_zip.to_str().unwrap(),
            "--color",
            "never",
            "--exit-code",
        ])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "+1 added, ~1 modified, -1 removed",
        ));

    unveil_cmd()
        .args([
            "diff",
            old_zip.to_str().unwrap(),
            new_zip.to_str().unwrap(),
            "--format",
            "markdown",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("<details>"))
        .stdout(predicate::str::contains("new.txt"));

    let output = unveil_cmd()
        .args([
            "diff",
            old_zip.to_str().unwrap(),
            new_zip.to_str().unwrap(),
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["schema_version"], 1);
    assert_eq!(json["format"], "archive");
    assert_eq!(json["status"], "modified");
}

#[cfg(feature = "docx")]
#[test]
fn docx_diff_handles_tables_and_tracked_changes() {
    let dir = TempDir::new().unwrap();
    let v1 = dir.path().join("spec_v1.docx");
    let v2 = dir.path().join("spec_v2.docx");

    write_minimal_docx(
        &v1,
        "Spec v1",
        r#"<w:p><w:r><w:t>Hello world</w:t></w:r></w:p>
           <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Key</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>10</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#,
    );
    write_minimal_docx(
        &v2,
        "Spec v2",
        r#"<w:p><w:r><w:t>Hello </w:t></w:r><w:ins><w:r><w:t>Rust</w:t></w:r></w:ins></w:p>
           <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Key</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>25</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#,
    );

    unveil_cmd()
        .args([
            "diff",
            v1.to_str().unwrap(),
            v2.to_str().unwrap(),
            "--color",
            "never",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("[docx]"))
        .stdout(predicate::str::contains("Spec v1 -> Spec v2"))
        .stdout(predicate::str::contains("[+ins: Rust]"))
        .stdout(predicate::str::contains("| Key | 25 |"));
}

#[cfg(feature = "excel")]
#[test]
fn excel_xlsx_semantic_cell_diff() {
    let dir = TempDir::new().unwrap();
    let v1 = dir.path().join("q1.xlsx");
    let v2 = dir.path().join("q2.xlsx");

    write_xlsx_rows(&v1, &[("Item", "Total"), ("Widgets", "100")]);
    write_xlsx_rows(&v2, &[("Item", "Total"), ("Widgets", "250")]);

    unveil_cmd()
        .args([
            "diff",
            v1.to_str().unwrap(),
            v2.to_str().unwrap(),
            "--color",
            "never",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("[excel]"))
        .stdout(predicate::str::contains("Sheet: Revenue"))
        .stdout(predicate::str::contains("B2 | 100 | 250"));
}

#[cfg(feature = "excel")]
#[test]
fn excel_inserted_row_does_not_shift_unchanged_rows_below() {
    let dir = TempDir::new().unwrap();
    let v1 = dir.path().join("before.xlsx");
    let v2 = dir.path().join("after.xlsx");

    write_xlsx_rows(
        &v1,
        &[
            ("Dept", "Spend"),
            ("Infra", "500"),
            ("AI_Compute", "1200"),
            ("Ops", "300"),
        ],
    );
    // Insert "Security" at row 2 without changing Infra, AI_Compute, or Ops below it
    write_xlsx_rows(
        &v2,
        &[
            ("Dept", "Spend"),
            ("Security", "400"),
            ("Infra", "500"),
            ("AI_Compute", "1200"),
            ("Ops", "300"),
        ],
    );

    unveil_cmd()
        .args([
            "diff",
            v1.to_str().unwrap(),
            v2.to_str().unwrap(),
            "--color",
            "never",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("1 sheet(s) changed, 1 change(s)"))
        .stdout(predicate::str::contains(
            "+ R2 | (inserted row) | Security | 400",
        ))
        .stdout(predicate::str::contains("Infra").not())
        .stdout(predicate::str::contains("AI_Compute").not())
        .stdout(predicate::str::contains("Ops").not());
}

#[cfg(feature = "image")]
#[test]
fn image_png_metadata_diff() {
    let dir = TempDir::new().unwrap();
    let p1 = dir.path().join("a.png");
    let p2 = dir.path().join("b.png");

    let img1 = image::RgbImage::new(16, 16);
    img1.save(&p1).unwrap();
    let img2 = image::RgbImage::new(32, 24);
    img2.save(&p2).unwrap();

    unveil_cmd()
        .args([
            "diff",
            p1.to_str().unwrap(),
            p2.to_str().unwrap(),
            "--color",
            "never",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("[image]"))
        .stdout(predicate::str::contains("metadata only; no pixel diff"))
        .stdout(predicate::str::contains("16x16 -> 32x24"));
}

#[cfg(feature = "pdf")]
#[test]
fn pdf_metadata_and_text_diff() {
    use lopdf::content::{Content, Operation};
    use lopdf::{dictionary, Document, Object, Stream};

    let make_pdf = |path: &Path, title: &str, text: &str| {
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let resources_id = doc.add_object(dictionary! {
            "Font" => dictionary! { "F1" => font_id },
        });
        let content = Content {
            operations: vec![
                Operation::new("BT", vec![]),
                Operation::new("Tf", vec!["F1".into(), 12.into()]),
                Operation::new("Td", vec![50.into(), 700.into()]),
                Operation::new("Tj", vec![Object::string_literal(text)]),
                Operation::new("ET", vec![]),
            ],
        };
        let content_id = doc.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => resources_id,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        });
        let pages = dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        };
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        let info_id = doc.add_object(dictionary! {
            "Title" => Object::string_literal(title),
        });
        doc.trailer.set("Root", catalog_id);
        doc.trailer.set("Info", info_id);
        doc.save(path).unwrap();
    };

    let dir = TempDir::new().unwrap();
    let p1 = dir.path().join("doc1.pdf");
    let p2 = dir.path().join("doc2.pdf");
    make_pdf(&p1, "Draft 1", "Quarterly revenue was 10M");
    make_pdf(&p2, "Final 2", "Quarterly revenue was 14M");

    unveil_cmd()
        .args([
            "diff",
            p1.to_str().unwrap(),
            p2.to_str().unwrap(),
            "--color",
            "never",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("[pdf]"))
        .stdout(predicate::str::contains("Draft 1 -> Final 2"))
        .stdout(predicate::str::contains("14M"));
}

#[test]
fn lfs_pointer_handled_cleanly() {
    let dir = TempDir::new().unwrap();
    let lfs1 = dir.path().join("model1.parquet");
    let lfs2 = dir.path().join("model2.parquet");
    fs::write(
        &lfs1,
        "version https://git-lfs.github.com/spec/v1\noid sha256:aaa111\nsize 100\n",
    )
    .unwrap();
    fs::write(
        &lfs2,
        "version https://git-lfs.github.com/spec/v1\noid sha256:bbb222\nsize 200\n",
    )
    .unwrap();

    unveil_cmd()
        .args([
            "diff",
            lfs1.to_str().unwrap(),
            lfs2.to_str().unwrap(),
            "--color",
            "never",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("Git LFS pointer changed"));
}

#[cfg(feature = "sqlite")]
#[test]
fn sqlite_row_diff_vacuum_determinism_and_truncation_hash() {
    let dir = TempDir::new().unwrap();
    let db1 = dir.path().join("app1.sqlite");
    let db2 = dir.path().join("app2.sqlite");

    {
        let conn = rusqlite::Connection::open(&db1).unwrap();
        conn.execute_batch(
            "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT, role TEXT);
             INSERT INTO users VALUES (1, 'Alice', 'admin'), (2, 'Bob', 'user');",
        )
        .unwrap();
    }
    {
        let conn = rusqlite::Connection::open(&db2).unwrap();
        conn.execute_batch(
            "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT, role TEXT);
             INSERT INTO users VALUES (2, 'Bob', 'maintainer'), (1, 'Alice', 'admin'), (3, 'Cara', 'user');",
        )
        .unwrap();
    }

    unveil_cmd()
        .args([
            "diff",
            db1.to_str().unwrap(),
            db2.to_str().unwrap(),
            "--color",
            "never",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("[sqlite]"))
        .stdout(predicate::str::contains("Table: users"))
        .stdout(predicate::str::contains("user -> maintainer"))
        .stdout(predicate::str::contains("Cara"));

    // VACUUM / reverse insertion order yields identical canonical textconv when untruncated
    let db_same_a = dir.path().join("same_a.sqlite");
    let db_same_b = dir.path().join("same_b.sqlite");
    {
        let conn = rusqlite::Connection::open(&db_same_a).unwrap();
        conn.execute_batch(
            "CREATE TABLE items (id INTEGER PRIMARY KEY, val TEXT);
             INSERT INTO items VALUES (1, 'x'), (2, 'y');",
        )
        .unwrap();
    }
    {
        let conn = rusqlite::Connection::open(&db_same_b).unwrap();
        conn.execute_batch(
            "CREATE TABLE items (id INTEGER PRIMARY KEY, val TEXT);
             INSERT INTO items VALUES (2, 'y'), (1, 'x');
             VACUUM;",
        )
        .unwrap();
    }

    let out_a = unveil_cmd()
        .args(["textconv", db_same_a.to_str().unwrap()])
        .output()
        .unwrap();
    let out_b = unveil_cmd()
        .args(["textconv", db_same_b.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(out_a.stdout, out_b.stdout);

    // Change beyond --max-rows MUST remain visible via full_file_sha256 + truncation notice
    let db_cap_a = dir.path().join("cap_a.sqlite");
    let db_cap_b = dir.path().join("cap_b.sqlite");
    for (path, last_val) in [(&db_cap_a, "v1"), (&db_cap_b, "v2")] {
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.execute_batch(&format!(
            "CREATE TABLE rows (id INTEGER PRIMARY KEY, val TEXT);
             INSERT INTO rows VALUES (1,'a'),(2,'b'),(3,'c'),(4,'d'),(5,'{last_val}');"
        ))
        .unwrap();
    }
    let tc_a = unveil_cmd()
        .args(["textconv", "--max-rows", "2", db_cap_a.to_str().unwrap()])
        .output()
        .unwrap();
    let tc_b = unveil_cmd()
        .args(["textconv", "--max-rows", "2", db_cap_b.to_str().unwrap()])
        .output()
        .unwrap();
    assert_ne!(
        tc_a.stdout, tc_b.stdout,
        "truncated SQLite textconv must differ when rows beyond cap change"
    );
    assert!(String::from_utf8_lossy(&tc_a.stdout).contains("[truncated:"));
    assert!(String::from_utf8_lossy(&tc_a.stdout).contains("full_file_sha256:"));

    unveil_cmd()
        .args([
            "diff",
            "--max-rows",
            "2",
            "--color",
            "never",
            "--exit-code",
            db_cap_a.to_str().unwrap(),
            db_cap_b.to_str().unwrap(),
        ])
        .assert()
        .code(1)
        .stdout(predicate::str::contains("full_file_sha256"));
}

#[cfg(any(feature = "parquet", feature = "parquet-pure"))]
#[test]
fn parquet_schema_row_diff_and_beyond_preview_hash() {
    use parquet::data_type::Int32Type;
    use parquet::file::properties::WriterProperties;
    use parquet::file::writer::SerializedFileWriter;
    use parquet::schema::parser::parse_message_type;
    use std::sync::Arc;

    let write_pq = |path: &Path, values: &[i32]| {
        let schema =
            Arc::new(parse_message_type("message schema { REQUIRED INT32 score; }").unwrap());
        let props = Arc::new(WriterProperties::builder().build());
        let file = File::create(path).unwrap();
        let mut writer = SerializedFileWriter::new(file, schema, props).unwrap();
        let mut rg = writer.next_row_group().unwrap();
        if let Some(mut col) = rg.next_column().unwrap() {
            col.typed::<Int32Type>()
                .write_batch(values, None, None)
                .unwrap();
            col.close().unwrap();
        }
        rg.close().unwrap();
        writer.close().unwrap();
    };

    let dir = TempDir::new().unwrap();
    let pq1 = dir.path().join("metrics1.parquet");
    let pq2 = dir.path().join("metrics2.parquet");
    write_pq(&pq1, &[10, 20, 30, 40, 50]);
    write_pq(&pq2, &[10, 20, 30, 40, 999]);

    // With --max-rows 2, rows 1..2 are identical, yet row 5 changed: textconv AND diff must catch it!
    let tc1 = unveil_cmd()
        .args(["textconv", "--max-rows", "2", pq1.to_str().unwrap()])
        .output()
        .unwrap();
    let tc2 = unveil_cmd()
        .args(["textconv", "--max-rows", "2", pq2.to_str().unwrap()])
        .output()
        .unwrap();
    assert_ne!(
        tc1.stdout, tc2.stdout,
        "truncated Parquet textconv must not look identical when later rows change"
    );
    let tc1_str = String::from_utf8_lossy(&tc1.stdout);
    assert!(tc1_str.contains("full_file_sha256:"));
    assert!(tc1_str.contains("[truncated:"));

    unveil_cmd()
        .args([
            "diff",
            "--max-rows",
            "2",
            "--color",
            "never",
            "--exit-code",
            pq1.to_str().unwrap(),
            pq2.to_str().unwrap(),
        ])
        .assert()
        .code(1)
        .stdout(predicate::str::contains("[parquet]"))
        .stdout(predicate::str::contains("full_file_sha256"));
}

#[cfg(feature = "excel")]
#[test]
fn end_to_end_real_git_repo_install_diff_uninstall() {
    let dir = TempDir::new().unwrap();
    let repo = dir.path();

    let run_git = |args: &[&str]| {
        let status = Command::new("git")
            .current_dir(repo)
            .args(args)
            .output()
            .expect("run git");
        assert!(
            status.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&status.stderr)
        );
        String::from_utf8_lossy(&status.stdout).to_string()
    };

    run_git(&["init", "-b", "main"]);
    run_git(&["config", "user.name", "Test User"]);
    run_git(&["config", "user.email", "test@example.com"]);

    fs::write(repo.join(".gitattributes"), "*.txt text\n").unwrap();

    unveil_cmd()
        .current_dir(repo)
        .arg("install")
        .assert()
        .success()
        .stdout(predicate::str::contains("Installed git-unveil"));
    assert!(repo.join(".gitattributes.bak").exists());

    let xlsx = repo.join("budget.xlsx");
    write_xlsx_rows(&xlsx, &[("Dept", "Spend"), ("Infra", "500")]);
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "initial budget"]);

    write_xlsx_rows(&xlsx, &[("Dept", "Spend"), ("Infra", "950")]);

    let diff_out = run_git(&["diff", "--", "budget.xlsx"]);
    assert!(
        diff_out.contains("Infra\t500") && diff_out.contains("Infra\t950"),
        "expected unveiled spreadsheet diff in git diff, got:\n{diff_out}"
    );

    unveil_cmd()
        .current_dir(repo)
        .arg("doctor")
        .assert()
        .success()
        .stdout(predicate::str::contains("diff.unveil.cachetextconv: true"));

    unveil_cmd()
        .current_dir(repo)
        .arg("uninstall")
        .assert()
        .success();
    let attrs_after = fs::read_to_string(repo.join(".gitattributes")).unwrap();
    assert_eq!(attrs_after, "*.txt text\n");
}
