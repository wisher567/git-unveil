use std::collections::BTreeMap;
use std::io::Write;

use lopdf::{Document, Object};

use crate::diff::report::{
    ChangeKind, DiffReport, DiffSection, DiffStatus, KeyValueChange, SectionBody,
};
use crate::diff::text::unified_text_diff;
use crate::diff::{diff_kv_maps, sha256_file};
use crate::error::{DiagnosticWarning, UnveilError};
use crate::limits::ExtractLimits;
use crate::probe::{FileProbe, ProbeKind};
use crate::sanitize::sanitize_text;
use crate::traits::{CanonicalText, Confidence, DiffOptions, FormatCodec, FormatId, InputSource};

#[derive(Debug, Clone)]
pub struct PdfModel {
    pub version: String,
    pub full_file_sha256: String,
    pub total_pages: usize,
    pub encrypted: bool,
    pub metadata: BTreeMap<String, String>,
    pub pages: Vec<(u32, String)>,
    pub truncated: bool,
    pub warnings: Vec<DiagnosticWarning>,
}

impl CanonicalText for PdfModel {
    fn write_canonical(&self, out: &mut dyn Write) -> Result<(), UnveilError> {
        writeln!(out, "[pdf: {}]", sanitize_text(&self.version, false))?;
        writeln!(out, "full_file_sha256: {}", self.full_file_sha256)?;
        writeln!(out, "pages: {}", self.total_pages)?;
        if self.encrypted {
            writeln!(out, "encrypted: true")?;
        }
        for (k, v) in &self.metadata {
            writeln!(
                out,
                "info.{}: {}",
                sanitize_text(k, false),
                sanitize_text(v, false)
            )?;
        }
        for (page_num, text) in &self.pages {
            writeln!(out)?;
            writeln!(out, "--- Page {page_num} ---")?;
            if text.trim().is_empty() {
                writeln!(
                    out,
                    "[page {page_num}: 0 extractable chars — likely scanned/image-only or custom font encoding]"
                )?;
            } else {
                writeln!(out, "{}", sanitize_text(text, true))?;
            }
        }
        if self.truncated {
            writeln!(
                out,
                "[truncated: showing {} of {} pages; pass --max-pages to expand]",
                self.pages.len(),
                self.total_pages
            )?;
        }
        for w in &self.warnings {
            writeln!(out, "[warning: {}] {}", w.code, w.message)?;
        }
        Ok(())
    }
}

pub struct PdfCodec;

impl FormatCodec for PdfCodec {
    type Model = PdfModel;

    fn id(&self) -> FormatId {
        FormatId::Pdf
    }

    fn detect(&self, probe: &FileProbe) -> Confidence {
        match probe.classify() {
            ProbeKind::Detected(FormatId::Pdf) => Confidence::MagicExact,
            _ => Confidence::None,
        }
    }

    fn extract(
        &self,
        input: &InputSource,
        limits: &ExtractLimits,
        _opts: &DiffOptions,
    ) -> Result<Self::Model, UnveilError> {
        if input.probe.file_size > limits.max_decompress_bytes {
            return Err(UnveilError::LimitExceeded {
                limit: "max_decompress_bytes",
                detail: format!(
                    "PDF file size ({} bytes) exceeds cap ({} bytes)",
                    input.probe.file_size, limits.max_decompress_bytes
                ),
            });
        }
        let doc = Document::load(&input.path).map_err(|e| UnveilError::Corrupt {
            format: "pdf",
            detail: e.to_string(),
        })?;

        let full_file_sha256 = sha256_file(&input.path)?;
        let version = doc.version.clone();
        let encrypted = doc.is_encrypted();
        let mut metadata = BTreeMap::new();
        let mut warnings = Vec::new();

        extract_info_dict(&doc, &mut metadata);

        let page_map = doc.get_pages();
        let total_pages = page_map.len();

        if encrypted {
            warnings.push(DiagnosticWarning::new(
                "encrypted_pdf",
                "PDF is encrypted; only unencrypted metadata and page count were extracted",
            ));
            return Ok(PdfModel {
                version,
                full_file_sha256,
                total_pages,
                encrypted: true,
                metadata,
                pages: Vec::new(),
                truncated: false,
                warnings,
            });
        }

        let mut pages = Vec::new();
        let mut truncated = false;
        let mut empty_pages = 0usize;

        for &page_num in page_map.keys() {
            if pages.len() >= limits.max_pages {
                truncated = true;
                break;
            }
            let text = doc.extract_text(&[page_num]).unwrap_or_default();
            let cleaned = normalize_pdf_text(&text);
            if cleaned.is_empty() {
                empty_pages += 1;
            }
            pages.push((page_num, cleaned));
        }

        if empty_pages > 0 && empty_pages == pages.len() && total_pages > 0 {
            warnings.push(DiagnosticWarning::new(
                "scanned_or_custom_font",
                "no extractable text found (PDF may be scanned images or use custom glyph maps)",
            ));
        }

        Ok(PdfModel {
            version,
            full_file_sha256,
            total_pages,
            encrypted: false,
            metadata,
            pages,
            truncated,
            warnings,
        })
    }

    fn diff(
        &self,
        old: &Self::Model,
        new: &Self::Model,
        _opts: &DiffOptions,
    ) -> Result<DiffReport, UnveilError> {
        let mut meta_changes = Vec::new();
        if old.total_pages != new.total_pages {
            meta_changes.push(KeyValueChange {
                key: "pages".to_string(),
                kind: ChangeKind::Modified,
                old: Some(old.total_pages.to_string()),
                new: Some(new.total_pages.to_string()),
            });
        }
        if old.version != new.version {
            meta_changes.push(KeyValueChange {
                key: "pdf_version".to_string(),
                kind: ChangeKind::Modified,
                old: Some(old.version.clone()),
                new: Some(new.version.clone()),
            });
        }
        meta_changes.extend(diff_kv_maps(&old.metadata, &new.metadata));

        let old_text = render_pages(&old.pages);
        let new_text = render_pages(&new.pages);
        let text_diff = unified_text_diff(&old_text, &new_text, 2, 200);

        let changed = !meta_changes.is_empty() || !text_diff.is_empty();
        let status = if changed {
            DiffStatus::Modified
        } else {
            DiffStatus::Unchanged
        };
        let summary = if !changed {
            format!(
                "PDF text and metadata identical ({} pages)",
                new.total_pages
            )
        } else {
            format!(
                "{} -> {} pages; {} metadata change(s)",
                old.total_pages,
                new.total_pages,
                meta_changes.len()
            )
        };

        let mut report = DiffReport::new(Some(FormatId::Pdf), "", "", status, summary);
        for w in old.warnings.iter().chain(new.warnings.iter()) {
            report.push_warning(w.clone());
        }
        if !meta_changes.is_empty() {
            report.push_section(DiffSection {
                title: "PDF Metadata".to_string(),
                summary: format!("{} field(s) changed", meta_changes.len()),
                body: SectionBody::KeyValues {
                    changes: meta_changes,
                },
            });
        }
        if !text_diff.is_empty() {
            report.push_section(DiffSection {
                title: "PDF Text Content".to_string(),
                summary: "Unified page text diff".to_string(),
                body: SectionBody::TextDiff { unified: text_diff },
            });
        }
        Ok(report)
    }
}

fn extract_info_dict(doc: &Document, out: &mut BTreeMap<String, String>) {
    let Ok(info_ref) = doc.trailer.get(b"Info") else {
        return;
    };
    let Ok(Object::Dictionary(dict)) = doc.dereference(info_ref).map(|(_, o)| o) else {
        return;
    };

    for key in [
        "Title", "Author", "Subject", "Keywords", "Creator", "Producer",
    ] {
        if let Ok(obj) = dict.get(key.as_bytes()) {
            if let Ok((_, Object::String(bytes, _))) = doc.dereference(obj) {
                let decoded = decode_pdf_string(bytes);
                let clean = sanitize_text(decoded.trim(), false);
                if !clean.is_empty() {
                    out.insert(key.to_string(), clean);
                }
            }
        }
    }
}

fn decode_pdf_string(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFE, 0xFF]) && bytes.len() >= 2 {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).to_string()
    }
}

fn normalize_pdf_text(raw: &str) -> String {
    sanitize_text(raw, true)
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

fn render_pages(pages: &[(u32, String)]) -> String {
    pages
        .iter()
        .map(|(n, text)| format!("--- Page {n} ---\n{text}"))
        .collect::<Vec<_>>()
        .join("\n\n")
}
