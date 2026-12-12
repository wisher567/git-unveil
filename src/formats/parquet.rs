use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;

use parquet::file::reader::{FileReader, SerializedFileReader};

use crate::diff::report::{
    ChangeKind, DiffReport, DiffSection, DiffStatus, KeyValueChange, SectionBody, TableRowChange,
};
use crate::diff::sha256_file;
use crate::diff::text::unified_text_diff;
use crate::error::{DiagnosticWarning, UnveilError};
use crate::limits::ExtractLimits;
use crate::probe::{FileProbe, ProbeKind};
use crate::sanitize::sanitize_text;
use crate::traits::{CanonicalText, Confidence, DiffOptions, FormatCodec, FormatId, InputSource};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParquetColumnInfo {
    pub name: String,
    pub physical_type: String,
    pub logical_type: String,
    pub null_count: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct ParquetModel {
    pub version: i32,
    pub file_size: u64,
    pub full_file_sha256: String,
    pub num_rows: i64,
    pub num_row_groups: usize,
    pub columns: Vec<ParquetColumnInfo>,
    pub total_columns: usize,
    pub preview_rows: Vec<String>,
    pub truncated: bool,
    pub warnings: Vec<DiagnosticWarning>,
}

impl CanonicalText for ParquetModel {
    fn write_canonical(&self, out: &mut dyn Write) -> Result<(), UnveilError> {
        writeln!(
            out,
            "[parquet: v{} (schema, stats & bounded preview)]",
            self.version
        )?;
        writeln!(out, "size_bytes: {}", self.file_size)?;
        writeln!(out, "full_file_sha256: {}", self.full_file_sha256)?;
        writeln!(out, "rows: {}", self.num_rows)?;
        writeln!(out, "row_groups: {}", self.num_row_groups)?;
        writeln!(out)?;
        writeln!(
            out,
            "=== Schema ({} of {} columns) ===",
            self.columns.len(),
            self.total_columns
        )?;
        for col in &self.columns {
            let nulls = col
                .null_count
                .map_or_else(|| "-".to_string(), |n| n.to_string());
            writeln!(
                out,
                "  {} | {} | {} | nulls={}",
                sanitize_text(&col.name, false),
                col.physical_type,
                col.logical_type,
                nulls
            )?;
        }
        if !self.preview_rows.is_empty() {
            writeln!(out)?;
            writeln!(
                out,
                "=== Row Preview ({} rows) ===",
                self.preview_rows.len()
            )?;
            for (idx, row) in self.preview_rows.iter().enumerate() {
                writeln!(out, "R{}: {}", idx + 1, sanitize_text(row, false))?;
            }
        }
        if self.truncated {
            writeln!(
                out,
                "[truncated: showing {} of {} rows, {} of {} cols; full_file_sha256 reflects full file]",
                self.preview_rows.len(),
                self.num_rows,
                self.columns.len(),
                self.total_columns
            )?;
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

pub struct ParquetCodec;

impl FormatCodec for ParquetCodec {
    type Model = ParquetModel;

    fn id(&self) -> FormatId {
        FormatId::Parquet
    }

    fn detect(&self, probe: &FileProbe) -> Confidence {
        match probe.classify() {
            ProbeKind::Detected(FormatId::Parquet) => Confidence::MagicExact,
            _ => Confidence::None,
        }
    }

    fn extract(
        &self,
        input: &InputSource,
        limits: &ExtractLimits,
        _opts: &DiffOptions,
    ) -> Result<Self::Model, UnveilError> {
        let file = File::open(&input.path)?;
        let reader = SerializedFileReader::new(file).map_err(|e| UnveilError::Corrupt {
            format: "parquet",
            detail: e.to_string(),
        })?;

        let meta = reader.metadata();
        let file_meta = meta.file_metadata();
        let version = file_meta.version();
        let num_rows = file_meta.num_rows().max(0);
        let num_row_groups = meta.num_row_groups();
        let schema_descr = file_meta.schema_descr();
        let col_cap = schema_descr.num_columns().min(limits.max_cols);
        let rg_cap = num_row_groups.min(1_024);

        let mut null_totals: Vec<Option<u64>> = vec![Some(0); col_cap];
        let mut warnings = Vec::new();
        for rg_idx in 0..rg_cap {
            let rg = meta.row_group(rg_idx);
            let rg_cols = rg.num_columns().min(col_cap);
            for (col_idx, acc_slot) in null_totals.iter_mut().enumerate().take(rg_cols) {
                let col_chunk = rg.column(col_idx);
                if let Some(stats) = col_chunk.statistics() {
                    if let Some(nc) = stats.null_count_opt() {
                        if let Some(ref mut acc) = acc_slot {
                            *acc = acc.saturating_add(nc);
                        }
                    } else {
                        *acc_slot = None;
                    }
                } else {
                    *acc_slot = None;
                }
            }
        }
        if num_row_groups > rg_cap {
            warnings.push(DiagnosticWarning::new(
                "row_group_cap",
                format!(
                    "aggregated null stats across first {rg_cap} of {num_row_groups} row groups"
                ),
            ));
        }

        let mut columns = Vec::new();
        for (idx, col) in schema_descr.columns().iter().take(col_cap).enumerate() {
            let logical = col
                .logical_type()
                .map(|lt| format!("{lt:?}"))
                .unwrap_or_else(|| "-".to_string());
            columns.push(ParquetColumnInfo {
                name: col.path().string(),
                physical_type: format!("{}", col.physical_type()),
                logical_type: logical,
                null_count: null_totals.get(idx).copied().flatten(),
            });
        }

        let mut preview_rows = Vec::new();
        let mut preview_bytes = 0usize;
        match reader.get_row_iter(None) {
            Ok(iter) => {
                for row_res in iter.take(limits.max_rows) {
                    match row_res {
                        Ok(row) => {
                            let rendered = sanitize_text(&row.to_string(), false);
                            preview_bytes = preview_bytes.saturating_add(rendered.len());
                            if preview_bytes > limits.max_bytes {
                                break;
                            }
                            preview_rows.push(rendered);
                        }
                        Err(e) => {
                            warnings.push(DiagnosticWarning::new(
                                "parquet_row_decode",
                                format!(
                                    "stopped row preview due to decode/codec error: {}",
                                    sanitize_text(&e.to_string(), false)
                                ),
                            ));
                            break;
                        }
                    }
                }
            }
            Err(e) => {
                warnings.push(DiagnosticWarning::new(
                    "parquet_row_iter",
                    format!(
                        "row preview unavailable: {}",
                        sanitize_text(&e.to_string(), false)
                    ),
                ));
            }
        }

        let full_file_sha256 = sha256_file(&input.path)?;
        let total_columns = schema_descr.num_columns();
        let total_rows_u64 = u64::try_from(num_rows).unwrap_or(0);
        let truncated = total_rows_u64 > preview_rows.len() as u64 || total_columns > columns.len();
        Ok(ParquetModel {
            version,
            file_size: input.probe.file_size,
            full_file_sha256,
            num_rows,
            num_row_groups,
            columns,
            total_columns,
            truncated,
            preview_rows,
            warnings,
        })
    }

    fn diff(
        &self,
        old: &Self::Model,
        new: &Self::Model,
        _opts: &DiffOptions,
    ) -> Result<DiffReport, UnveilError> {
        let mut stats_changes = Vec::new();
        if old.num_rows != new.num_rows {
            stats_changes.push(KeyValueChange {
                key: "rows".to_string(),
                kind: ChangeKind::Modified,
                old: Some(old.num_rows.to_string()),
                new: Some(new.num_rows.to_string()),
            });
        }
        if old.num_row_groups != new.num_row_groups {
            stats_changes.push(KeyValueChange {
                key: "row_groups".to_string(),
                kind: ChangeKind::Modified,
                old: Some(old.num_row_groups.to_string()),
                new: Some(new.num_row_groups.to_string()),
            });
        }

        let old_cols: BTreeMap<&str, &ParquetColumnInfo> =
            old.columns.iter().map(|c| (c.name.as_str(), c)).collect();
        let new_cols: BTreeMap<&str, &ParquetColumnInfo> =
            new.columns.iter().map(|c| (c.name.as_str(), c)).collect();

        let mut col_changes = Vec::new();
        for (name, oc) in &old_cols {
            match new_cols.get(name) {
                None => col_changes.push(TableRowChange {
                    kind: ChangeKind::Removed,
                    key: (*name).to_string(),
                    cells: vec![
                        (*name).to_string(),
                        oc.physical_type.clone(),
                        "-".to_string(),
                        "removed".to_string(),
                    ],
                }),
                Some(nc) if oc != nc => col_changes.push(TableRowChange {
                    kind: ChangeKind::Modified,
                    key: (*name).to_string(),
                    cells: vec![
                        (*name).to_string(),
                        format!("{} ({})", oc.physical_type, oc.logical_type),
                        format!("{} ({})", nc.physical_type, nc.logical_type),
                        format!("nulls: {:?} -> {:?}", oc.null_count, nc.null_count),
                    ],
                }),
                Some(_) => {}
            }
        }
        for (name, nc) in &new_cols {
            if !old_cols.contains_key(name) {
                col_changes.push(TableRowChange {
                    kind: ChangeKind::Added,
                    key: (*name).to_string(),
                    cells: vec![
                        (*name).to_string(),
                        "-".to_string(),
                        nc.physical_type.clone(),
                        "added".to_string(),
                    ],
                });
            }
        }
        col_changes.sort_by(|a, b| a.key.cmp(&b.key));

        let old_preview = old.preview_rows.join("\n");
        let new_preview = new.preview_rows.join("\n");
        let row_diff = unified_text_diff(&old_preview, &new_preview, 1, 150);

        let hash_changed = old.full_file_sha256 != new.full_file_sha256;
        if hash_changed {
            stats_changes.push(KeyValueChange {
                key: "full_file_sha256".to_string(),
                kind: ChangeKind::Modified,
                old: Some(old.full_file_sha256[..16].to_string()),
                new: Some(new.full_file_sha256[..16].to_string()),
            });
        }

        let changed = !stats_changes.is_empty() || !col_changes.is_empty() || !row_diff.is_empty();
        let status = if changed {
            DiffStatus::Modified
        } else {
            DiffStatus::Unchanged
        };
        let summary = if !changed {
            format!(
                "Parquet schema and content identical ({} rows, {} cols)",
                new.num_rows,
                new.columns.len()
            )
        } else if col_changes.is_empty() && row_diff.is_empty() && (old.truncated || new.truncated)
        {
            format!(
                "Parquet changed beyond bounded preview (rows {} -> {}, full_file_sha256 differs)",
                old.num_rows, new.num_rows
            )
        } else {
            format!(
                "rows {} -> {}, {} column change(s)",
                old.num_rows,
                new.num_rows,
                col_changes.len()
            )
        };

        let mut report = DiffReport::new(Some(FormatId::Parquet), "", "", status, summary);
        if old.truncated || new.truncated {
            report.push_warning(DiagnosticWarning::new(
                "truncated_preview",
                format!(
                    "Parquet preview capped at {} rows / {} cols; pass --max-rows to inspect further",
                    new.preview_rows.len(),
                    new.columns.len()
                ),
            ));
        }
        for w in old.warnings.iter().chain(new.warnings.iter()) {
            report.push_warning(w.clone());
        }
        if !stats_changes.is_empty() {
            report.push_section(DiffSection {
                title: "Parquet Statistics".to_string(),
                summary: format!("{} metric(s) changed", stats_changes.len()),
                body: SectionBody::KeyValues {
                    changes: stats_changes,
                },
            });
        }
        if !col_changes.is_empty() {
            report.push_section(DiffSection {
                title: "Parquet Schema".to_string(),
                summary: format!("{} column(s) changed", col_changes.len()),
                body: SectionBody::Table {
                    headers: vec![
                        "Column".to_string(),
                        "Old Type".to_string(),
                        "New Type".to_string(),
                        "Notes".to_string(),
                    ],
                    changes: col_changes,
                },
            });
        }
        if !row_diff.is_empty() {
            report.push_section(DiffSection {
                title: "Row Preview Diff".to_string(),
                summary: "Bounded row preview delta".to_string(),
                body: SectionBody::TextDiff { unified: row_diff },
            });
        }
        Ok(report)
    }
}
