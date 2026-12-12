use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;

use rusqlite::config::DbConfig;
use rusqlite::limits::Limit;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};

use crate::diff::report::{
    ChangeKind, DiffReport, DiffSection, DiffStatus, KeyValueChange, SectionBody, TableRowChange,
};
use crate::diff::text::unified_text_diff;
use crate::diff::{hex_encode, sha256_file};
use crate::error::{DiagnosticWarning, UnveilError};
use crate::limits::ExtractLimits;
use crate::probe::{FileProbe, ProbeKind};
use crate::sanitize::{format_float, sanitize_text};
use crate::traits::{CanonicalText, Confidence, DiffOptions, FormatCodec, FormatId, InputSource};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableDump {
    pub name: String,
    pub columns: Vec<String>,
    pub pk_columns: Vec<String>,
    pub rows: Vec<(String, Vec<String>)>,
    pub total_rows: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct SqliteModel {
    pub full_file_sha256: String,
    pub logical_sha256: String,
    pub any_truncated: bool,
    pub schema_objects: BTreeMap<(String, String), String>,
    pub tables: BTreeMap<String, TableDump>,
    pub warnings: Vec<DiagnosticWarning>,
}

impl CanonicalText for SqliteModel {
    fn write_canonical(&self, out: &mut dyn Write) -> Result<(), UnveilError> {
        writeln!(out, "[sqlite]")?;
        writeln!(out, "tables: {}", self.tables.len())?;
        writeln!(out, "content_sha256: {}", self.logical_sha256)?;
        if self.any_truncated {
            writeln!(out, "full_file_sha256: {}", self.full_file_sha256)?;
            writeln!(
                out,
                "[truncated: one or more tables exceeded --max-rows; full_file_sha256 included so unseen changes remain visible]"
            )?;
        }

        if !self.schema_objects.is_empty() {
            writeln!(out)?;
            writeln!(out, "=== Schema ===")?;
            for ((obj_type, name), sql) in &self.schema_objects {
                writeln!(out, "-- {obj_type}: {}", sanitize_text(name, false))?;
                writeln!(out, "{};", sanitize_text(sql.trim(), true))?;
            }
        }

        for table in self.tables.values() {
            writeln!(out)?;
            writeln!(
                out,
                "=== Table: {} ({} rows) ===",
                sanitize_text(&table.name, false),
                table.total_rows
            )?;
            writeln!(
                out,
                "columns: {}",
                table
                    .columns
                    .iter()
                    .map(|c| sanitize_text(c, false))
                    .collect::<Vec<_>>()
                    .join(" | ")
            )?;
            for (_, row) in &table.rows {
                let line = row
                    .iter()
                    .map(|v| sanitize_text(v, false))
                    .collect::<Vec<_>>()
                    .join(" | ");
                writeln!(out, "  {line}")?;
            }
            if table.truncated {
                writeln!(
                    out,
                    "[truncated: showing {} of {} rows; pass --max-rows to expand]",
                    table.rows.len(),
                    table.total_rows
                )?;
            }
        }

        for w in &self.warnings {
            writeln!(
                out,
                "[warning: {}] {}",
                sanitize_text(&w.code, false),
                sanitize_text(&w.message, false)
            )?;
        }
        Ok(())
    }
}

pub struct SqliteCodec;

impl FormatCodec for SqliteCodec {
    type Model = SqliteModel;

    fn id(&self) -> FormatId {
        FormatId::Sqlite
    }

    fn detect(&self, probe: &FileProbe) -> Confidence {
        match probe.classify() {
            ProbeKind::Detected(FormatId::Sqlite) => Confidence::MagicExact,
            _ => Confidence::None,
        }
    }

    fn extract(
        &self,
        input: &InputSource,
        limits: &ExtractLimits,
        _opts: &DiffOptions,
    ) -> Result<Self::Model, UnveilError> {
        let (_tmp_guard, conn) = open_sqlite_safely(&input.path, limits)?;

        // Defense-in-depth hardening against hostile/corrupt SQLite files
        let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true);
        let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false);
        let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false);
        let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false);
        conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, 1_000_000);
        conn.set_limit(Limit::SQLITE_LIMIT_EXPR_DEPTH, 64);
        conn.set_limit(Limit::SQLITE_LIMIT_COMPOUND_SELECT, 8);
        conn.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0);
        conn.set_limit(Limit::SQLITE_LIMIT_COLUMN, 512);

        conn.execute_batch(
            "PRAGMA query_only = ON; PRAGMA trusted_schema = OFF; PRAGMA cell_size_check = ON;",
        )
        .map_err(|e| UnveilError::Corrupt {
            format: "sqlite",
            detail: e.to_string(),
        })?;

        let mut schema_objects = BTreeMap::new();
        let mut table_names = Vec::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT type, name, COALESCE(sql, '') \
                     FROM sqlite_master \
                     WHERE name NOT LIKE 'sqlite_%' AND type IN ('table','index','view','trigger') \
                     ORDER BY type, name",
                )
                .map_err(|e| UnveilError::Corrupt {
                    format: "sqlite",
                    detail: e.to_string(),
                })?;

            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })
                .map_err(|e| UnveilError::Corrupt {
                    format: "sqlite",
                    detail: e.to_string(),
                })?;

            for item in rows {
                let (obj_type, name, sql) = item.map_err(|e| UnveilError::Corrupt {
                    format: "sqlite",
                    detail: e.to_string(),
                })?;
                let is_virtual = sql
                    .trim_start()
                    .to_ascii_uppercase()
                    .starts_with("CREATE VIRTUAL TABLE");
                if obj_type == "table" && !is_virtual {
                    table_names.push(name.clone());
                }
                schema_objects.insert((obj_type, name), sql);
            }
        }

        let mut tables = BTreeMap::new();
        let mut warnings = Vec::new();

        for name in table_names {
            match extract_table(&conn, &name, limits) {
                Ok(dump) => {
                    tables.insert(name, dump);
                }
                Err(e) => {
                    warnings.push(DiagnosticWarning::new(
                        "table_read_error",
                        format!(
                            "skipped table `{}`: {}",
                            sanitize_text(&name, false),
                            sanitize_text(&e.to_string(), false)
                        ),
                    ));
                }
            }
        }

        let full_file_sha256 = sha256_file(&input.path)?;
        let any_truncated = tables.values().any(|t| t.truncated);
        let logical_sha256 = compute_sqlite_logical_hash(&schema_objects, &tables);

        Ok(SqliteModel {
            full_file_sha256,
            logical_sha256,
            any_truncated,
            schema_objects,
            tables,
            warnings,
        })
    }

    fn diff(
        &self,
        old: &Self::Model,
        new: &Self::Model,
        _opts: &DiffOptions,
    ) -> Result<DiffReport, UnveilError> {
        let mut sections = Vec::new();
        let old_schema = render_schema(&old.schema_objects);
        let new_schema = render_schema(&new.schema_objects);
        let schema_diff = unified_text_diff(&old_schema, &new_schema, 2, 150);
        if !schema_diff.is_empty() {
            sections.push(DiffSection {
                title: "Schema DDL".to_string(),
                summary: "Database schema changed".to_string(),
                body: SectionBody::TextDiff {
                    unified: schema_diff,
                },
            });
        }

        let mut changed_tables = 0usize;
        let mut total_row_deltas = 0usize;

        for (name, old_tbl) in &old.tables {
            match new.tables.get(name) {
                None => {
                    changed_tables += 1;
                    sections.push(DiffSection {
                        title: format!("Table: {name} (Removed)"),
                        summary: format!("{} rows removed", old_tbl.total_rows),
                        body: SectionBody::Note {
                            text: format!("Table `{name}` was dropped."),
                        },
                    });
                }
                Some(new_tbl) => {
                    let changes = diff_table_rows(old_tbl, new_tbl);
                    if !changes.is_empty() {
                        changed_tables += 1;
                        total_row_deltas += changes.len();
                        let mut headers = vec!["Key".to_string()];
                        headers.extend(new_tbl.columns.clone());
                        sections.push(DiffSection {
                            title: format!("Table: {name}"),
                            summary: format!(
                                "{} row change(s) ({} -> {} total rows)",
                                changes.len(),
                                old_tbl.total_rows,
                                new_tbl.total_rows
                            ),
                            body: SectionBody::Table { headers, changes },
                        });
                    }
                }
            }
        }

        for (name, new_tbl) in &new.tables {
            if !old.tables.contains_key(name) {
                changed_tables += 1;
                sections.push(DiffSection {
                    title: format!("Table: {name} (Added)"),
                    summary: format!("{} rows added", new_tbl.total_rows),
                    body: SectionBody::Note {
                        text: format!(
                            "New table `{name}` with columns: {}",
                            new_tbl.columns.join(", ")
                        ),
                    },
                });
            }
        }

        if sections.is_empty()
            && (old.any_truncated || new.any_truncated)
            && old.full_file_sha256 != new.full_file_sha256
        {
            sections.push(DiffSection {
                title: "Changes Beyond Row Cap".to_string(),
                summary: "Visible rows match, but full database hash differs".to_string(),
                body: SectionBody::KeyValues {
                    changes: vec![KeyValueChange {
                        key: "full_file_sha256".to_string(),
                        kind: ChangeKind::Modified,
                        old: Some(old.full_file_sha256[..16].to_string()),
                        new: Some(new.full_file_sha256[..16].to_string()),
                    }],
                },
            });
        }

        let status = if sections.is_empty() {
            DiffStatus::Unchanged
        } else {
            DiffStatus::Modified
        };
        let summary = if sections.is_empty() {
            format!(
                "SQLite schema and rows identical across {} table(s)",
                new.tables.len()
            )
        } else if changed_tables == 0
            && total_row_deltas == 0
            && (old.any_truncated || new.any_truncated)
        {
            "SQLite file changed beyond --max-rows cap (full_file_sha256 differs)".to_string()
        } else {
            format!("{changed_tables} table(s) changed, {total_row_deltas} row delta(s)")
        };

        let mut report = DiffReport::new(Some(FormatId::Sqlite), "", "", status, summary);
        if old.any_truncated || new.any_truncated {
            report.push_warning(DiagnosticWarning::new(
                "truncated_tables",
                "one or more tables exceeded --max-rows; pass --max-rows to inspect all rows",
            ));
        }
        for w in old.warnings.iter().chain(new.warnings.iter()) {
            report.push_warning(w.clone());
        }
        for s in sections {
            report.push_section(s);
        }
        Ok(report)
    }
}

fn open_sqlite_safely(
    path: &Path,
    limits: &ExtractLimits,
) -> Result<(Option<tempfile::TempDir>, Connection), UnveilError> {
    let wal_path = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .map(|name| path.with_file_name(format!("{name}-wal")));

    // If a regular, bounded `-wal` sidecar exists, copy ONLY db + `-wal` (never untrusted `-shm`)
    // into an isolated TempDir so SQLite recovers WAL frames safely without mutating the repo.
    if let Some(ref wal) = wal_path {
        if let Ok(wal_meta) = fs::symlink_metadata(wal) {
            if wal_meta.file_type().is_file() {
                let db_meta = fs::symlink_metadata(path)?;
                if !db_meta.file_type().is_file() {
                    return Err(UnveilError::Config(
                        "refusing to snapshot non-regular SQLite database path".to_string(),
                    ));
                }
                let combined = db_meta.len().saturating_add(wal_meta.len());
                if combined > limits.max_decompress_bytes {
                    return Err(UnveilError::LimitExceeded {
                        limit: "max_decompress_bytes",
                        detail: format!(
                            "SQLite database + WAL ({combined} bytes) exceeds snapshot cap ({} bytes)",
                            limits.max_decompress_bytes
                        ),
                    });
                }
                let dir = tempfile::tempdir()?;
                let dst_db = dir.path().join("snapshot.sqlite");
                fs::copy(path, &dst_db)?;
                fs::copy(wal, dir.path().join("snapshot.sqlite-wal"))?;
                let conn = Connection::open_with_flags(
                    &dst_db,
                    OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )
                .map_err(|e| UnveilError::Corrupt {
                    format: "sqlite",
                    detail: e.to_string(),
                })?;
                return Ok((Some(dir), conn));
            }
        }
    }

    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| UnveilError::Corrupt {
        format: "sqlite",
        detail: e.to_string(),
    })?;
    Ok((None, conn))
}

fn quote_ident(name: &str) -> Result<String, UnveilError> {
    if name.contains('\0') {
        return Err(UnveilError::Corrupt {
            format: "sqlite",
            detail: "identifier contains NUL byte".to_string(),
        });
    }
    Ok(format!("\"{}\"", name.replace('"', "\"\"")))
}

fn extract_table(
    conn: &Connection,
    name: &str,
    limits: &ExtractLimits,
) -> Result<TableDump, UnveilError> {
    let quoted = quote_ident(name)?;
    let mut columns = Vec::new();
    let mut pk_indexed: Vec<(i64, String)> = Vec::new();

    // Use PRAGMA table_xinfo so we can skip virtual/stored generated columns (hidden == 2 or 3)
    // which could otherwise evaluate expensive SQL expressions on untrusted databases.
    {
        let mut stmt = conn
            .prepare(&format!("PRAGMA table_xinfo({quoted})"))
            .map_err(|e| UnveilError::Corrupt {
                format: "sqlite",
                detail: e.to_string(),
            })?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(6)?,
                ))
            })
            .map_err(|e| UnveilError::Corrupt {
                format: "sqlite",
                detail: e.to_string(),
            })?;
        let mut all_cols = Vec::new();
        for r in rows {
            let (col_name, pk_pos, hidden) = r.map_err(|e| UnveilError::Corrupt {
                format: "sqlite",
                detail: e.to_string(),
            })?;
            if hidden != 0 {
                continue;
            }
            if pk_pos > 0 {
                pk_indexed.push((pk_pos, col_name.clone()));
            }
            all_cols.push(col_name);
        }
        pk_indexed.sort_by_key(|(pos, _)| *pos);
        // Ensure all primary key columns are always included within max_cols before non-PK columns
        for (_, pk_col) in &pk_indexed {
            if !columns.contains(pk_col) {
                columns.push(pk_col.clone());
            }
        }
        for col in all_cols {
            if columns.len() >= limits.max_cols {
                break;
            }
            if !columns.contains(&col) {
                columns.push(col);
            }
        }
    }

    let pk_columns: Vec<String> = pk_indexed.into_iter().map(|(_, c)| c).collect();

    let total_rows: usize = conn
        .query_row(&format!("SELECT COUNT(*) FROM {quoted}"), [], |r| {
            r.get::<_, i64>(0)
        })
        .map_err(|e| UnveilError::Corrupt {
            format: "sqlite",
            detail: e.to_string(),
        })?
        .max(0) as usize;

    let select_cols = if columns.is_empty() {
        "*".to_string()
    } else {
        columns
            .iter()
            .map(|c| quote_ident(c))
            .collect::<Result<Vec<_>, _>>()?
            .join(", ")
    };

    let order_clause = if !pk_columns.is_empty() {
        pk_columns
            .iter()
            .map(|c| quote_ident(c))
            .collect::<Result<Vec<_>, _>>()?
            .join(", ")
    } else if !columns.is_empty() {
        select_cols.clone()
    } else {
        "1".to_string()
    };

    let sql = format!(
        "SELECT {select_cols} FROM {quoted} ORDER BY {order_clause} LIMIT {}",
        limits.max_rows
    );

    let mut stmt = conn.prepare(&sql).map_err(|e| UnveilError::Corrupt {
        format: "sqlite",
        detail: e.to_string(),
    })?;
    let col_count = columns.len();
    let pk_indices: Vec<usize> = pk_columns
        .iter()
        .filter_map(|pk| columns.iter().position(|c| c == pk))
        .collect();

    let mut rows = Vec::new();
    let mut query = stmt.query([]).map_err(|e| UnveilError::Corrupt {
        format: "sqlite",
        detail: e.to_string(),
    })?;

    let mut row_num = 0usize;
    let mut seen_keys: BTreeMap<String, usize> = BTreeMap::new();
    while let Some(row) = query.next().map_err(|e| UnveilError::Corrupt {
        format: "sqlite",
        detail: e.to_string(),
    })? {
        row_num += 1;
        let mut vals = Vec::with_capacity(col_count);
        for idx in 0..col_count {
            let val = row
                .get_ref(idx)
                .map(format_sqlite_value)
                .unwrap_or_else(|_| "ERR".to_string());
            vals.push(val);
        }
        let base_key = if !pk_indices.is_empty() {
            if pk_indices.len() == 1 {
                vals.get(pk_indices[0]).cloned().unwrap_or_default()
            } else {
                // JSON array encoding prevents comma-collision on composite primary keys
                let parts: Vec<&str> = pk_indices
                    .iter()
                    .map(|&i| vals.get(i).map(String::as_str).unwrap_or(""))
                    .collect();
                serde_json::to_string(&parts).unwrap_or_else(|_| format!("#{row_num}"))
            }
        } else {
            format!("#{row_num}")
        };
        let dup_count = seen_keys.entry(base_key.clone()).or_insert(0);
        *dup_count += 1;
        let key = if *dup_count == 1 {
            base_key
        } else {
            format!("{base_key}#dup{dup_count}")
        };
        rows.push((key, vals));
    }

    Ok(TableDump {
        name: name.to_string(),
        columns,
        pk_columns,
        truncated: total_rows > limits.max_rows,
        total_rows,
        rows,
    })
}

fn format_sqlite_value(val: ValueRef<'_>) -> String {
    match val {
        ValueRef::Null => "NULL".to_string(),
        ValueRef::Integer(i) => i.to_string(),
        ValueRef::Real(f) => format_float(f),
        ValueRef::Text(bytes) => sanitize_text(&String::from_utf8_lossy(bytes), false),
        ValueRef::Blob(bytes) => {
            let digest = hex_encode(&Sha256::digest(bytes));
            format!("blob(len={}, sha256={})", bytes.len(), &digest[..12])
        }
    }
}

fn compute_sqlite_logical_hash(
    schema_objects: &BTreeMap<(String, String), String>,
    tables: &BTreeMap<String, TableDump>,
) -> String {
    let mut hasher = Sha256::new();
    for ((obj_type, name), sql) in schema_objects {
        hasher.update(obj_type.as_bytes());
        hasher.update(b"\0");
        hasher.update(name.as_bytes());
        hasher.update(b"\0");
        hasher.update(sql.trim().as_bytes());
        hasher.update(b"\n");
    }
    for (name, tbl) in tables {
        hasher.update(b"TABLE:");
        hasher.update(name.as_bytes());
        hasher.update(b"\0");
        for col in &tbl.columns {
            hasher.update(col.as_bytes());
            hasher.update(b"\x1f");
        }
        for (k, vals) in &tbl.rows {
            hasher.update(k.as_bytes());
            hasher.update(b"\x1e");
            for v in vals {
                hasher.update(v.as_bytes());
                hasher.update(b"\x1f");
            }
            hasher.update(b"\n");
        }
    }
    hex_encode(&hasher.finalize())
}

fn render_schema(objects: &BTreeMap<(String, String), String>) -> String {
    objects
        .iter()
        .map(|((t, n), sql)| {
            format!(
                "-- {}: {}\n{};",
                sanitize_text(t, false),
                sanitize_text(n, false),
                sanitize_text(sql.trim(), true)
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn diff_table_rows(old: &TableDump, new: &TableDump) -> Vec<TableRowChange> {
    let old_col_idx: BTreeMap<&str, usize> = old
        .columns
        .iter()
        .enumerate()
        .map(|(i, c)| (c.as_str(), i))
        .collect();
    let old_map: BTreeMap<&str, &Vec<String>> =
        old.rows.iter().map(|(k, v)| (k.as_str(), v)).collect();
    let new_map: BTreeMap<&str, &Vec<String>> =
        new.rows.iter().map(|(k, v)| (k.as_str(), v)).collect();

    let mut changes = Vec::new();
    for (key, old_vals) in &old_map {
        match new_map.get(key) {
            None => {
                // Align removed row values to new.columns by column name
                let mut cells = vec![(*key).to_string()];
                for col_name in &new.columns {
                    let val = old_col_idx
                        .get(col_name.as_str())
                        .and_then(|&i| old_vals.get(i))
                        .cloned()
                        .unwrap_or_else(|| "-".to_string());
                    cells.push(val);
                }
                changes.push(TableRowChange {
                    kind: ChangeKind::Removed,
                    key: (*key).to_string(),
                    cells,
                });
            }
            Some(new_vals) => {
                let mut cells = vec![(*key).to_string()];
                let mut any_diff = false;
                for (new_idx, col_name) in new.columns.iter().enumerate() {
                    let o = old_col_idx
                        .get(col_name.as_str())
                        .and_then(|&i| old_vals.get(i))
                        .map(String::as_str);
                    let n = new_vals.get(new_idx).map(String::as_str).unwrap_or("");
                    match o {
                        Some(ov) if ov == n => cells.push(n.to_string()),
                        Some(ov) => {
                            any_diff = true;
                            cells.push(format!("{ov} -> {n}"));
                        }
                        None => {
                            any_diff = true;
                            cells.push(format!("(new) {n}"));
                        }
                    }
                }
                if any_diff {
                    changes.push(TableRowChange {
                        kind: ChangeKind::Modified,
                        key: (*key).to_string(),
                        cells,
                    });
                }
            }
        }
    }

    for (key, new_vals) in &new_map {
        if !old_map.contains_key(key) {
            let mut cells = vec![(*key).to_string()];
            cells.extend((*new_vals).clone());
            changes.push(TableRowChange {
                kind: ChangeKind::Added,
                key: (*key).to_string(),
                cells,
            });
        }
    }

    changes.sort_by(|a, b| a.key.cmp(&b.key));
    changes
}
