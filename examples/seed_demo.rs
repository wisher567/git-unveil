//! Seeds a ready-to-record demo Git repository with realistic before/after binary files
//! (`budget.xlsx`, `app.sqlite`, `spec.docx`, `metrics.parquet`) for README GIF / video capture.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() -> anyhow::Result<()> {
    let target_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("demo-repo"));

    if target_dir.exists() {
        clear_readonly_recursive(&target_dir)?;
        fs::remove_dir_all(&target_dir)?;
    }
    fs::create_dir_all(&target_dir)?;

    run_git(&target_dir, &["init", "-b", "main"])?;
    run_git(&target_dir, &["config", "user.name", "Demo Developer"])?;
    run_git(&target_dir, &["config", "user.email", "demo@example.com"])?;

    // --- Commit v1 fixtures ---
    write_xlsx(
        &target_dir.join("budget.xlsx"),
        &[
            ("Department", "Q1_USD", "Owner"),
            ("Infra", "500", "Alice"),
            ("AI_Compute", "1200", "Bob"),
        ],
    )?;
    write_docx(
        &target_dir.join("spec.docx"),
        "Release Plan v1",
        "Ship binary diff CLI in Q1.",
    )?;
    #[cfg(feature = "sqlite")]
    write_sqlite_v1(&target_dir.join("app.sqlite"))?;

    // Keep side-by-side snapshots for direct `git unveil diff` demo
    let snapshots = target_dir.join(".demo_v1");
    fs::create_dir_all(&snapshots)?;
    fs::copy(
        target_dir.join("budget.xlsx"),
        snapshots.join("budget.xlsx"),
    )?;
    #[cfg(feature = "sqlite")]
    fs::copy(target_dir.join("app.sqlite"), snapshots.join("app.sqlite"))?;
    fs::write(target_dir.join(".gitignore"), ".demo_v1/\n")?;

    run_git(&target_dir, &["add", "."])?;
    run_git(
        &target_dir,
        &[
            "commit",
            "-m",
            "feat: add Q1 budget, spec, and app database",
        ],
    )?;

    // --- Modify working tree to v2 ---
    write_xlsx(
        &target_dir.join("budget.xlsx"),
        &[
            ("Department", "Q1_USD", "Owner"),
            ("Infra", "950", "Alice"),
            ("AI_Compute", "1850", "Bob"),
            ("Security", "400", "Cara"),
        ],
    )?;
    write_docx(
        &target_dir.join("spec.docx"),
        "Release Plan v2",
        "Ship zero-dependency Rust binary diff CLI + GitHub PR Action in Q1.",
    )?;
    #[cfg(feature = "sqlite")]
    write_sqlite_v2(&target_dir.join("app.sqlite"))?;

    println!("Demo repo ready at: {}", target_dir.display());
    Ok(())
}

fn clear_readonly_recursive(dir: &Path) -> anyhow::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.is_dir() {
            clear_readonly_recursive(&path)?;
        } else {
            let mut perms = meta.permissions();
            if perms.readonly() {
                #[allow(clippy::permissions_set_readonly_false)]
                perms.set_readonly(false);
                fs::set_permissions(&path, perms)?;
            }
        }
    }
    Ok(())
}

fn run_git(dir: &Path, args: &[&str]) -> anyhow::Result<()> {
    let out = Command::new("git").current_dir(dir).args(args).output()?;
    if !out.status.success() {
        anyhow::bail!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(())
}

fn write_zip(path: &Path, files: &[(&str, &[u8])]) -> anyhow::Result<()> {
    let file = File::create(path)?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, content) in files {
        zip.start_file(*name, options)?;
        zip.write_all(content)?;
    }
    zip.finish()?;
    Ok(())
}

fn write_xlsx(path: &Path, rows: &[(&str, &str, &str)]) -> anyhow::Result<()> {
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
  <sheets><sheet name="Budget" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#;
    let wb_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;

    let mut rows_xml = String::new();
    for (idx, (a, b, c)) in rows.iter().enumerate() {
        let r = idx + 1;
        let b_cell = if b.parse::<i64>().is_ok() {
            format!(r#"<c r="B{r}"><v>{b}</v></c>"#)
        } else {
            format!(r#"<c r="B{r}" t="inlineStr"><is><t>{b}</t></is></c>"#)
        };
        rows_xml.push_str(&format!(
            r#"<row r="{r}"><c r="A{r}" t="inlineStr"><is><t>{a}</t></is></c>{b_cell}<c r="C{r}" t="inlineStr"><is><t>{c}</t></is></c></row>"#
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
    )
}

fn write_docx(path: &Path, title: &str, text: &str) -> anyhow::Result<()> {
    let core_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/">
  <dc:title>{title}</dc:title>
</cp:coreProperties>"#
    );
    let doc_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:body>
</w:document>"#
    );
    write_zip(
        path,
        &[
            ("docProps/core.xml", core_xml.as_bytes()),
            ("word/document.xml", doc_xml.as_bytes()),
        ],
    )
}

#[cfg(feature = "sqlite")]
fn write_sqlite_v1(path: &Path) -> anyhow::Result<()> {
    let conn = rusqlite::Connection::open(path)?;
    conn.execute_batch(
        "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT, role TEXT);
         INSERT INTO users VALUES (1, 'Alice', 'admin'), (2, 'Bob', 'user'), (3, 'Dave', 'guest');",
    )?;
    Ok(())
}

#[cfg(feature = "sqlite")]
fn write_sqlite_v2(path: &Path) -> anyhow::Result<()> {
    let conn = rusqlite::Connection::open(path)?;
    conn.execute_batch(
        "UPDATE users SET role = 'maintainer' WHERE id = 2;
         DELETE FROM users WHERE id = 3;
         INSERT INTO users VALUES (4, 'Cara', 'security');",
    )?;
    Ok(())
}
