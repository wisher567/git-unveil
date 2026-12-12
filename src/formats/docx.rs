use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;

use quick_xml::events::Event;
use quick_xml::Reader;

use crate::diff::report::{DiffReport, DiffSection, DiffStatus, SectionBody};
use crate::diff::text::unified_text_diff;
use crate::diff::{diff_kv_maps, sha256_file};
use crate::error::UnveilError;
use crate::limits::{BudgetedReader, ExtractLimits, SharedByteBudget};
use crate::probe::{FileProbe, ProbeKind};
use crate::sanitize::sanitize_text;
use crate::traits::{CanonicalText, Confidence, DiffOptions, FormatCodec, FormatId, InputSource};

#[derive(Debug, Clone)]
pub struct DocxModel {
    pub full_file_sha256: String,
    pub metadata: BTreeMap<String, String>,
    pub sections: Vec<(String, String)>,
}

impl CanonicalText for DocxModel {
    fn write_canonical(&self, out: &mut dyn Write) -> Result<(), UnveilError> {
        writeln!(out, "[docx]")?;
        writeln!(out, "full_file_sha256: {}", self.full_file_sha256)?;
        for (k, v) in &self.metadata {
            writeln!(
                out,
                "meta.{}: {}",
                sanitize_text(k, false),
                sanitize_text(v, false)
            )?;
        }
        for (name, body) in &self.sections {
            writeln!(out)?;
            writeln!(out, "=== {} ===", sanitize_text(name, false))?;
            writeln!(out, "{}", sanitize_text(body, true))?;
        }
        Ok(())
    }
}

pub struct DocxCodec;

impl FormatCodec for DocxCodec {
    type Model = DocxModel;

    fn id(&self) -> FormatId {
        FormatId::Docx
    }

    fn detect(&self, probe: &FileProbe) -> Confidence {
        match probe.classify() {
            ProbeKind::Detected(FormatId::Docx) => Confidence::ContainerMatch,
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
        let mut archive = zip::ZipArchive::new(file).map_err(|e| UnveilError::Corrupt {
            format: "docx",
            detail: e.to_string(),
        })?;

        let mut budget = SharedByteBudget::new(limits.max_decompress_bytes);
        let mut metadata = BTreeMap::new();

        match read_zip_xml(&mut archive, "docProps/core.xml", &mut budget) {
            Ok(Some(xml)) => parse_core_metadata(&xml, &mut metadata),
            Ok(None) => {}
            Err(err) => return Err(err),
        }

        let mut xml_parts: Vec<String> = archive
            .file_names()
            .filter(|name| {
                *name == "word/document.xml"
                    || name.starts_with("word/header")
                    || name.starts_with("word/footer")
                    || *name == "word/footnotes.xml"
                    || *name == "word/comments.xml"
            })
            .map(String::from)
            .collect();
        xml_parts.sort();
        // Put document.xml first for natural reading order
        if let Some(pos) = xml_parts.iter().position(|n| n == "word/document.xml") {
            let doc = xml_parts.remove(pos);
            xml_parts.insert(0, doc);
        }

        let mut sections = Vec::new();
        for part in xml_parts {
            if let Some(xml) = read_zip_xml(&mut archive, &part, &mut budget)? {
                let text = extract_wordprocessing_text(&xml)?;
                if !text.trim().is_empty() {
                    sections.push((part, text));
                }
            }
        }

        let full_file_sha256 = sha256_file(&input.path)?;
        Ok(DocxModel {
            full_file_sha256,
            metadata,
            sections,
        })
    }

    fn diff(
        &self,
        old: &Self::Model,
        new: &Self::Model,
        _opts: &DiffOptions,
    ) -> Result<DiffReport, UnveilError> {
        let meta_changes = diff_kv_maps(&old.metadata, &new.metadata);
        let old_body = join_sections(&old.sections);
        let new_body = join_sections(&new.sections);
        let text_diff = unified_text_diff(&old_body, &new_body, 2, 200);

        let changed = !meta_changes.is_empty() || !text_diff.is_empty();
        let status = if changed {
            DiffStatus::Modified
        } else {
            DiffStatus::Unchanged
        };
        let summary = if !changed {
            "DOCX text and metadata identical".to_string()
        } else {
            let mut parts = Vec::new();
            if !meta_changes.is_empty() {
                parts.push(format!("{} metadata change(s)", meta_changes.len()));
            }
            if !text_diff.is_empty() {
                let added = text_diff
                    .lines()
                    .filter(|l| l.starts_with('+') && !l.starts_with("+++"))
                    .count();
                let removed = text_diff
                    .lines()
                    .filter(|l| l.starts_with('-') && !l.starts_with("---"))
                    .count();
                parts.push(format!("+{added} / -{removed} text lines"));
            }
            parts.join(", ")
        };

        let mut report = DiffReport::new(Some(FormatId::Docx), "", "", status, summary);
        if !meta_changes.is_empty() {
            report.push_section(DiffSection {
                title: "Document Metadata".to_string(),
                summary: format!("{} field(s) changed", meta_changes.len()),
                body: SectionBody::KeyValues {
                    changes: meta_changes,
                },
            });
        }
        if !text_diff.is_empty() {
            report.push_section(DiffSection {
                title: "Document Text".to_string(),
                summary: "Unified content diff".to_string(),
                body: SectionBody::TextDiff { unified: text_diff },
            });
        }
        Ok(report)
    }
}

fn read_zip_xml(
    archive: &mut zip::ZipArchive<File>,
    name: &str,
    budget: &mut SharedByteBudget,
) -> Result<Option<String>, UnveilError> {
    let entry = match archive.by_name(name) {
        Ok(e) => e,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(e) => {
            return Err(UnveilError::Corrupt {
                format: "docx",
                detail: e.to_string(),
            })
        }
    };
    let mut reader = BudgetedReader::new(entry, budget.remaining());
    let bytes = reader.read_to_end_strict()?;
    budget.consume(bytes.len() as u64)?;
    Ok(Some(String::from_utf8_lossy(&bytes).to_string()))
}

fn parse_core_metadata(xml: &str, out: &mut BTreeMap<String, String>) {
    let mut reader = Reader::from_str(xml);
    let mut current_tag: Option<String> = None;
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if matches!(
                    name.as_str(),
                    "title" | "subject" | "creator" | "lastModifiedBy" | "revision" | "keywords"
                ) {
                    current_tag = Some(name);
                }
            }
            Ok(Event::Text(e)) => {
                if let Some(ref tag) = current_tag {
                    if let Ok(val) = e.unescape() {
                        let cleaned = sanitize_text(val.trim(), false);
                        if !cleaned.is_empty() {
                            out.insert(tag.clone(), cleaned);
                        }
                    }
                }
            }
            Ok(Event::End(_)) => {
                current_tag = None;
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
}

fn extract_wordprocessing_text(xml: &str) -> Result<String, UnveilError> {
    let mut reader = Reader::from_str(xml);
    let mut out = String::new();
    let mut buf = Vec::new();
    let mut in_table_row = false;
    let mut row_cells: Vec<String> = Vec::new();
    let mut current_cell = String::new();
    let mut in_ins = false;
    let mut in_del = false;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                b"tr" => {
                    in_table_row = true;
                    row_cells.clear();
                }
                b"tc" => {
                    current_cell.clear();
                }
                b"ins" => {
                    in_ins = true;
                    push_target(&mut out, &mut current_cell, in_table_row, "[+ins: ");
                }
                b"del" => {
                    in_del = true;
                    push_target(&mut out, &mut current_cell, in_table_row, "[-del: ");
                }
                _ => {}
            },
            Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                b"tab" => push_target(&mut out, &mut current_cell, in_table_row, "\t"),
                b"br" => push_target(&mut out, &mut current_cell, in_table_row, "\n"),
                _ => {}
            },
            Ok(Event::Text(e)) => {
                if let Ok(text) = e.unescape() {
                    let clean = sanitize_text(&text, false);
                    if !clean.is_empty() {
                        push_target(&mut out, &mut current_cell, in_table_row, &clean);
                    }
                }
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                b"ins" if in_ins => {
                    in_ins = false;
                    push_target(&mut out, &mut current_cell, in_table_row, "]");
                }
                b"del" if in_del => {
                    in_del = false;
                    push_target(&mut out, &mut current_cell, in_table_row, "]");
                }
                b"p" => {
                    if in_table_row {
                        if !current_cell.is_empty() && !current_cell.ends_with(' ') {
                            current_cell.push(' ');
                        }
                    } else if !out.ends_with('\n') {
                        out.push('\n');
                    }
                }
                b"tc" if in_table_row => {
                    row_cells.push(current_cell.trim().to_string());
                    current_cell.clear();
                }
                b"tr" if in_table_row => {
                    in_table_row = false;
                    if !row_cells.is_empty() {
                        out.push_str("| ");
                        out.push_str(&row_cells.join(" | "));
                        out.push_str(" |\n");
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(UnveilError::Corrupt {
                    format: "docx",
                    detail: e.to_string(),
                });
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(out.trim_end().to_string())
}

fn push_target(out: &mut String, cell: &mut String, in_table_row: bool, s: &str) {
    if in_table_row {
        cell.push_str(s);
    } else {
        out.push_str(s);
    }
}

fn join_sections(sections: &[(String, String)]) -> String {
    sections
        .iter()
        .map(|(name, body)| format!("=== {name} ===\n{body}"))
        .collect::<Vec<_>>()
        .join("\n\n")
}
