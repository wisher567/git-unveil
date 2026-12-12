use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};

use calamine::{open_workbook_auto, Data, Reader};
use similar::{DiffOp, TextDiff};

use crate::diff::report::{
    ChangeKind, DiffReport, DiffSection, DiffStatus, KeyValueChange, SectionBody, TableRowChange,
};
use crate::diff::sha256_file;
use crate::error::{DiagnosticWarning, UnveilError};
use crate::limits::{BudgetedReader, ExtractLimits};
use crate::probe::{FileProbe, ProbeKind};
use crate::sanitize::{format_float, sanitize_text};
use crate::traits::{CanonicalText, Confidence, DiffOptions, FormatCodec, FormatId, InputSource};

const MAX_SHEETS: usize = 64;
const MAX_SAFE_DIMENSION_CELLS: u64 = 2_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetData {
    pub name: String,
    pub start_row: usize,
    pub start_col: usize,
    pub rows: Vec<Vec<String>>,
    pub total_rows: usize,
    pub total_cols: usize,
    pub truncated_rows: bool,
    pub truncated_cols: bool,
}

#[derive(Debug, Clone)]
pub struct WorkbookModel {
    pub full_file_sha256: String,
    pub any_truncated: bool,
    pub sheets: BTreeMap<String, SheetData>,
    pub warnings: Vec<DiagnosticWarning>,
}

impl CanonicalText for WorkbookModel {
    fn write_canonical(&self, out: &mut dyn Write) -> Result<(), UnveilError> {
        writeln!(out, "[spreadsheet]")?;
        writeln!(out, "sheets: {}", self.sheets.len())?;
        writeln!(out, "full_file_sha256: {}", self.full_file_sha256)?;
        if self.any_truncated {
            writeln!(
                out,
                "[truncated: one or more sheets exceeded row/column caps; full_file_sha256 reflects full workbook]"
            )?;
        }
        for sheet in self.sheets.values() {
            writeln!(out)?;
            writeln!(
                out,
                "=== Sheet: {} ({} rows x {} cols) ===",
                sanitize_text(&sheet.name, false),
                sheet.total_rows,
                sheet.total_cols
            )?;
            for (r_idx, row) in sheet.rows.iter().enumerate() {
                let row_num = sheet.start_row + r_idx + 1;
                let joined = row
                    .iter()
                    .map(|c| sanitize_text(c, false))
                    .collect::<Vec<_>>()
                    .join("\t");
                writeln!(out, "R{row_num}: {joined}")?;
            }
            if sheet.truncated_rows {
                writeln!(
                    out,
                    "[truncated: showing {} of {} rows; pass --max-rows to expand]",
                    sheet.rows.len(),
                    sheet.total_rows
                )?;
            }
            if sheet.truncated_cols {
                let captured_cols = sheet.rows.iter().map(Vec::len).max().unwrap_or(0);
                writeln!(
                    out,
                    "[truncated: columns capped at {captured_cols}; total {}]",
                    sheet.total_cols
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

pub struct ExcelCodec;

impl FormatCodec for ExcelCodec {
    type Model = WorkbookModel;

    fn id(&self) -> FormatId {
        FormatId::Excel
    }

    fn detect(&self, probe: &FileProbe) -> Confidence {
        match probe.classify() {
            ProbeKind::Detected(FormatId::Excel) => Confidence::ContainerMatch,
            _ => Confidence::None,
        }
    }

    fn extract(
        &self,
        input: &InputSource,
        limits: &ExtractLimits,
        opts: &DiffOptions,
    ) -> Result<Self::Model, UnveilError> {
        // Pre-validate compressed file size & ZIP-bomb / sparse-matrix bounds before calamine
        if input.probe.file_size > limits.max_decompress_bytes {
            return Err(UnveilError::LimitExceeded {
                limit: "max_decompress_bytes",
                detail: format!(
                    "spreadsheet file size ({} bytes) exceeds budget ({} bytes)",
                    input.probe.file_size, limits.max_decompress_bytes
                ),
            });
        }
        if input.probe.header.starts_with(b"PK\x03\x04") {
            preflight_zip_workbook(&input.path, limits)?;
        }

        let mut workbook = open_workbook_auto(&input.path).map_err(|e| UnveilError::Corrupt {
            format: "excel",
            detail: e.to_string(),
        })?;

        let mut sheet_names = workbook.sheet_names();
        sheet_names.sort();

        let mut sheets = BTreeMap::new();
        let mut warnings = Vec::new();
        if sheet_names.len() > MAX_SHEETS {
            warnings.push(DiagnosticWarning::new(
                "sheet_limit",
                format!(
                    "workbook has {} sheets; capped at {MAX_SHEETS}",
                    sheet_names.len()
                ),
            ));
            sheet_names.truncate(MAX_SHEETS);
        }

        for name in sheet_names {
            let range = match workbook.worksheet_range(&name) {
                Ok(r) => r,
                Err(e) => {
                    warnings.push(DiagnosticWarning::new(
                        "sheet_read_error",
                        format!(
                            "could not read sheet `{}`: {}",
                            sanitize_text(&name, false),
                            sanitize_text(&e.to_string(), false)
                        ),
                    ));
                    continue;
                }
            };

            let formula_range = if opts.include_formulas {
                workbook.worksheet_formula(&name).ok()
            } else {
                None
            };

            let (raw_rows, raw_cols) = range.get_size();
            let (start_r, start_c) = range.start().unwrap_or((0, 0));
            let cap_rows = raw_rows.min(limits.max_rows);
            let cap_cols = raw_cols.min(limits.max_cols);

            let mut rows = Vec::with_capacity(cap_rows);
            for r in 0..cap_rows {
                let abs_r = start_r as usize + r;
                let mut cells = Vec::with_capacity(cap_cols);
                for c in 0..cap_cols {
                    let abs_c = start_c as usize + c;
                    let val = range.get((r, c)).map(format_cell).unwrap_or_default();
                    if let Some(ref f_range) = formula_range {
                        if let Some(formula) = f_range.get_value((abs_r as u32, abs_c as u32)) {
                            if !formula.is_empty() {
                                cells
                                    .push(format!("[={} -> {val}]", sanitize_text(formula, false)));
                                continue;
                            }
                        }
                    }
                    cells.push(val);
                }
                while cells.last().is_some_and(String::is_empty) {
                    cells.pop();
                }
                rows.push(cells);
            }

            while rows.last().is_some_and(Vec::is_empty) {
                rows.pop();
            }

            let effective_rows = if raw_rows > limits.max_rows {
                raw_rows
            } else {
                rows.len()
            };
            let max_non_empty_col = rows.iter().map(Vec::len).max().unwrap_or(0);
            let effective_cols = if raw_cols > limits.max_cols {
                raw_cols
            } else {
                max_non_empty_col
            };

            sheets.insert(
                name.clone(),
                SheetData {
                    name,
                    start_row: start_r as usize,
                    start_col: start_c as usize,
                    rows,
                    total_rows: effective_rows,
                    total_cols: effective_cols,
                    truncated_rows: raw_rows > limits.max_rows,
                    truncated_cols: raw_cols > limits.max_cols,
                },
            );
        }

        let full_file_sha256 = sha256_file(&input.path)?;
        let any_truncated = sheets
            .values()
            .any(|s| s.truncated_rows || s.truncated_cols);
        Ok(WorkbookModel {
            full_file_sha256,
            any_truncated,
            sheets,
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
        let mut changed_sheets = 0usize;
        let mut total_cell_changes = 0usize;

        for (name, old_sheet) in &old.sheets {
            match new.sheets.get(name) {
                None => {
                    changed_sheets += 1;
                    sections.push(DiffSection {
                        title: format!("Sheet: {name} (Removed)"),
                        summary: format!(
                            "{} rows x {} cols removed",
                            old_sheet.total_rows, old_sheet.total_cols
                        ),
                        body: SectionBody::Note {
                            text: format!("Entire sheet `{name}` was removed."),
                        },
                    });
                }
                Some(new_sheet) => {
                    let changes = diff_sheet_cells(old_sheet, new_sheet);
                    if !changes.is_empty() {
                        changed_sheets += 1;
                        total_cell_changes += changes.len();
                        sections.push(DiffSection {
                            title: format!("Sheet: {name}"),
                            summary: format!("{} cell changes", changes.len()),
                            body: SectionBody::Table {
                                headers: vec![
                                    "Cell".to_string(),
                                    "Old".to_string(),
                                    "New".to_string(),
                                ],
                                changes,
                            },
                        });
                    }
                }
            }
        }

        for (name, new_sheet) in &new.sheets {
            if !old.sheets.contains_key(name) {
                changed_sheets += 1;
                sections.push(DiffSection {
                    title: format!("Sheet: {name} (Added)"),
                    summary: format!(
                        "{} rows x {} cols added",
                        new_sheet.total_rows, new_sheet.total_cols
                    ),
                    body: SectionBody::Note {
                        text: format!(
                            "New sheet `{name}` added with {} rows.",
                            new_sheet.total_rows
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
                title: "Changes Beyond Cap".to_string(),
                summary: "Visible cells match, but full workbook hash differs".to_string(),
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
                "Workbook values identical across {} sheet(s)",
                new.sheets.len()
            )
        } else if changed_sheets == 0 && total_cell_changes == 0 {
            "Workbook changed beyond row/col cap (full_file_sha256 differs)".to_string()
        } else {
            format!("{changed_sheets} sheet(s) changed, {total_cell_changes} change(s)")
        };

        let mut report = DiffReport::new(Some(FormatId::Excel), "", "", status, summary);
        if old.any_truncated || new.any_truncated {
            report.push_warning(DiagnosticWarning::new(
                "truncated_sheets",
                "one or more sheets exceeded --max-rows/--max-cols; pass higher limits to inspect all cells",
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

/// Guard against ZIP bombs and crafted sparse `<dimension ref="A1:XFD1048576"/>` OOM attacks
/// before handing a ZIP-based workbook (`.xlsx`/`.xlsm`/`.xlsb`/`.ods`) to `calamine`.
#[cfg(any(feature = "excel", feature = "archive", feature = "docx"))]
fn preflight_zip_workbook(
    path: &std::path::Path,
    limits: &ExtractLimits,
) -> Result<(), UnveilError> {
    let file = File::open(path)?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| UnveilError::Corrupt {
        format: "excel",
        detail: e.to_string(),
    })?;

    if archive.len() > limits.max_entries {
        return Err(UnveilError::LimitExceeded {
            limit: "max_entries",
            detail: format!(
                "workbook archive has {} entries (limit {})",
                archive.len(),
                limits.max_entries
            ),
        });
    }

    let mut remaining = limits.max_decompress_bytes;
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| UnveilError::Corrupt {
            format: "excel",
            detail: e.to_string(),
        })?;
        let name = entry.name().to_string();
        let mut reader = BudgetedReader::new(entry, remaining);

        // Inspect worksheet XML headers for adversarial huge <dimension ref="..."/> bounds
        if name.starts_with("xl/worksheets/sheet") && name.ends_with(".xml") {
            let mut prefix = vec![0u8; 4096];
            let n = reader.read(&mut prefix).unwrap_or(0);
            if let Ok(head) = std::str::from_utf8(&prefix[..n]) {
                if let Some(cells) = parse_dimension_cell_count(head) {
                    if cells > MAX_SAFE_DIMENSION_CELLS {
                        return Err(UnveilError::LimitExceeded {
                            limit: "max_sheet_cells",
                            detail: format!(
                                "worksheet `{name}` declares {cells} cells (safety cap {MAX_SAFE_DIMENSION_CELLS})"
                            ),
                        });
                    }
                }
            }
            // Drain rest of stream under decompression budget to defeat zip bombs
            let mut sink = [0u8; 8192];
            while reader
                .read(&mut sink)
                .map_err(|_| UnveilError::LimitExceeded {
                    limit: "max_decompress_bytes",
                    detail: format!("workbook entry `{name}` exceeded decompression budget"),
                })?
                > 0
            {}
            remaining = remaining.saturating_sub(reader.total_read());
        } else {
            let mut sink = [0u8; 8192];
            while reader
                .read(&mut sink)
                .map_err(|_| UnveilError::LimitExceeded {
                    limit: "max_decompress_bytes",
                    detail: format!("workbook entry `{name}` exceeded decompression budget"),
                })?
                > 0
            {}
            remaining = remaining.saturating_sub(reader.total_read());
        }
    }

    Ok(())
}

#[cfg(not(any(feature = "excel", feature = "archive", feature = "docx")))]
fn preflight_zip_workbook(
    _path: &std::path::Path,
    _limits: &ExtractLimits,
) -> Result<(), UnveilError> {
    Ok(())
}

fn parse_dimension_cell_count(xml_head: &str) -> Option<u64> {
    let dim_idx = xml_head.find("<dimension")?;
    let rest = &xml_head[dim_idx..];
    let ref_idx = rest.find("ref=\"")?;
    let after = &rest[ref_idx + 5..];
    let end = after.find('"')?;
    let range_str = &after[..end];
    let (start, finish) = range_str.split_once(':')?;
    let (c1, r1) = parse_a1_coord(start)?;
    let (c2, r2) = parse_a1_coord(finish)?;
    let cols = c2.saturating_sub(c1).saturating_add(1);
    let rows = r2.saturating_sub(r1).saturating_add(1);
    Some(cols.saturating_mul(rows))
}

fn parse_a1_coord(coord: &str) -> Option<(u64, u64)> {
    let split = coord.find(|c: char| c.is_ascii_digit())?;
    let (col_str, row_str) = coord.split_at(split);
    if col_str.is_empty() || row_str.is_empty() {
        return None;
    }
    let mut col = 0u64;
    for b in col_str.bytes() {
        if !b.is_ascii_alphabetic() {
            return None;
        }
        col = col
            .checked_mul(26)?
            .checked_add(u64::from(b.to_ascii_uppercase() - b'A') + 1)?;
    }
    let row = row_str.parse::<u64>().ok()?;
    Some((col, row))
}

fn format_cell(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(s) => sanitize_text(s, false),
        Data::Float(f) => format_float(*f),
        Data::Int(i) => i.to_string(),
        Data::Bool(b) => b.to_string(),
        Data::DateTime(dt) => format_float(dt.as_f64()),
        Data::DateTimeIso(s) | Data::DurationIso(s) => sanitize_text(s, false),
        Data::Error(e) => format!("#ERR({e})"),
    }
}

fn col_label(mut col_idx: usize) -> String {
    let mut chars = Vec::new();
    loop {
        let rem = col_idx % 26;
        chars.push((b'A' + rem as u8) as char);
        if col_idx < 26 {
            break;
        }
        col_idx = col_idx / 26 - 1;
    }
    chars.into_iter().rev().collect()
}

/// Row-insertion-aware cell differ: aligns rows via Myers diff first so inserting or deleting
/// a row emits a single row delta instead of flagging every shifted cell below it as modified.
fn diff_sheet_cells(old: &SheetData, new: &SheetData) -> Vec<TableRowChange> {
    let old_keys: Vec<String> = old.rows.iter().map(|r| r.join("\x1f")).collect();
    let new_keys: Vec<String> = new.rows.iter().map(|r| r.join("\x1f")).collect();
    let old_refs: Vec<&str> = old_keys.iter().map(String::as_str).collect();
    let new_refs: Vec<&str> = new_keys.iter().map(String::as_str).collect();
    let diff = TextDiff::from_slices(&old_refs, &new_refs);

    let mut changes = Vec::new();
    for op in diff.ops() {
        match *op {
            DiffOp::Equal { .. } => {}
            DiffOp::Insert {
                new_index, new_len, ..
            } => {
                for offset in 0..new_len {
                    let row = &new.rows[new_index + offset];
                    let row_label = format!("R{}", new.start_row + new_index + offset + 1);
                    changes.push(TableRowChange {
                        kind: ChangeKind::Added,
                        key: row_label.clone(),
                        cells: vec![row_label, "(inserted row)".to_string(), row.join(" | ")],
                    });
                }
            }
            DiffOp::Delete {
                old_index, old_len, ..
            } => {
                for offset in 0..old_len {
                    let row = &old.rows[old_index + offset];
                    let row_label = format!("R{}", old.start_row + old_index + offset + 1);
                    changes.push(TableRowChange {
                        kind: ChangeKind::Removed,
                        key: row_label.clone(),
                        cells: vec![row_label, row.join(" | "), "(removed row)".to_string()],
                    });
                }
            }
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                let paired = old_len.min(new_len);
                for offset in 0..paired {
                    let old_row = &old.rows[old_index + offset];
                    let new_row = &new.rows[new_index + offset];
                    let abs_r = new.start_row + new_index + offset;
                    let max_cols = old_row.len().max(new_row.len());
                    for c in 0..max_cols {
                        let old_val = old_row.get(c).map(String::as_str).unwrap_or("");
                        let new_val = new_row.get(c).map(String::as_str).unwrap_or("");
                        if old_val != new_val {
                            let coord = format!("{}{}", col_label(new.start_col + c), abs_r + 1);
                            let kind = if old_val.is_empty() {
                                ChangeKind::Added
                            } else if new_val.is_empty() {
                                ChangeKind::Removed
                            } else {
                                ChangeKind::Modified
                            };
                            changes.push(TableRowChange {
                                kind,
                                key: coord.clone(),
                                cells: vec![coord, old_val.to_string(), new_val.to_string()],
                            });
                        }
                    }
                }
                for offset in paired..old_len {
                    let row = &old.rows[old_index + offset];
                    let row_label = format!("R{}", old.start_row + old_index + offset + 1);
                    changes.push(TableRowChange {
                        kind: ChangeKind::Removed,
                        key: row_label.clone(),
                        cells: vec![row_label, row.join(" | "), "(removed row)".to_string()],
                    });
                }
                for offset in paired..new_len {
                    let row = &new.rows[new_index + offset];
                    let row_label = format!("R{}", new.start_row + new_index + offset + 1);
                    changes.push(TableRowChange {
                        kind: ChangeKind::Added,
                        key: row_label.clone(),
                        cells: vec![row_label, "(inserted row)".to_string(), row.join(" | ")],
                    });
                }
            }
        }
    }

    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_labels_follow_excel_convention() {
        assert_eq!(col_label(0), "A");
        assert_eq!(col_label(25), "Z");
        assert_eq!(col_label(26), "AA");
        assert_eq!(col_label(27), "AB");
    }

    #[test]
    fn detects_adversarial_sparse_dimension_bounds() {
        let xml = r#"<worksheet><dimension ref="A1:XFD1048576"/></worksheet>"#;
        let cells = parse_dimension_cell_count(xml).expect("should parse");
        assert!(cells > MAX_SAFE_DIMENSION_CELLS);
    }
}
