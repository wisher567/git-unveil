use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};

use crate::diff::report::{
    ChangeKind, DiffReport, DiffSection, DiffStatus, SectionBody, TableRowChange,
};
use crate::diff::{hex_encode, sha256_file};
use crate::error::{DiagnosticWarning, UnveilError};
use crate::limits::{BudgetedReader, ExtractLimits, SharedByteBudget};
use crate::probe::{FileProbe, ProbeKind};
use crate::sanitize::sanitize_text;
use crate::traits::{CanonicalText, Confidence, DiffOptions, FormatCodec, FormatId, InputSource};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveEntry {
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub digest: String,
    pub mode: Option<u32>,
    pub mtime: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct ArchiveModel {
    pub container: &'static str,
    pub full_file_sha256: String,
    pub entries: BTreeMap<String, ArchiveEntry>,
    pub total_entries_seen: usize,
    pub truncated: bool,
    pub include_timestamps: bool,
    pub warnings: Vec<DiagnosticWarning>,
}

impl CanonicalText for ArchiveModel {
    fn write_canonical(&self, out: &mut dyn Write) -> Result<(), UnveilError> {
        writeln!(out, "[archive: {}]", self.container)?;
        writeln!(out, "full_file_sha256: {}", self.full_file_sha256)?;
        writeln!(out, "entries: {}", self.entries.len())?;
        for entry in self.entries.values() {
            let kind = if entry.is_dir { "dir " } else { "file" };
            let mode = entry
                .mode
                .map_or_else(|| "----".to_string(), |m| format!("{:04o}", m & 0o7777));
            if self.include_timestamps {
                let ts = entry
                    .mtime
                    .map_or_else(|| "-".to_string(), |t| t.to_string());
                writeln!(
                    out,
                    "{kind} | {:>10} | {} | {} | {} | {}",
                    entry.size,
                    entry.digest,
                    mode,
                    ts,
                    sanitize_text(&entry.path, false)
                )?;
            } else {
                writeln!(
                    out,
                    "{kind} | {:>10} | {} | {} | {}",
                    entry.size,
                    entry.digest,
                    mode,
                    sanitize_text(&entry.path, false)
                )?;
            }
        }
        if self.truncated {
            writeln!(
                out,
                "[truncated: showing {} of {} entries; pass --max-entries to expand]",
                self.entries.len(),
                self.total_entries_seen
            )?;
        }
        for warn in &self.warnings {
            writeln!(
                out,
                "[warning: {}] {}",
                sanitize_text(&warn.code, false),
                sanitize_text(&warn.message, false)
            )?;
        }
        Ok(())
    }
}

pub struct ArchiveCodec;

impl FormatCodec for ArchiveCodec {
    type Model = ArchiveModel;

    fn id(&self) -> FormatId {
        FormatId::Archive
    }

    fn detect(&self, probe: &FileProbe) -> Confidence {
        match probe.classify() {
            ProbeKind::Detected(FormatId::Archive) => Confidence::ContainerMatch,
            _ => Confidence::None,
        }
    }

    fn extract(
        &self,
        input: &InputSource,
        limits: &ExtractLimits,
        opts: &DiffOptions,
    ) -> Result<Self::Model, UnveilError> {
        if input.probe.header.starts_with(b"PK\x03\x04")
            || input.probe.header.starts_with(b"PK\x05\x06")
        {
            extract_zip(input, limits, opts.include_timestamps)
        } else if input.probe.header.starts_with(&[0x1F, 0x8B]) {
            extract_tar_gz(input, limits, opts.include_timestamps)
        } else {
            extract_tar(input, limits, opts.include_timestamps)
        }
    }

    fn diff(
        &self,
        old: &Self::Model,
        new: &Self::Model,
        _opts: &DiffOptions,
    ) -> Result<DiffReport, UnveilError> {
        let mut added = 0usize;
        let mut removed = 0usize;
        let mut modified = 0usize;
        let mut rows = Vec::new();

        for (path, old_entry) in &old.entries {
            match new.entries.get(path) {
                None => {
                    removed += 1;
                    rows.push(TableRowChange {
                        kind: ChangeKind::Removed,
                        key: path.clone(),
                        cells: vec![
                            path.clone(),
                            format!("{} B", old_entry.size),
                            "-".to_string(),
                            "removed".to_string(),
                        ],
                    });
                }
                Some(new_entry) if old_entry != new_entry => {
                    modified += 1;
                    let note = if old_entry.digest != new_entry.digest
                        || old_entry.size != new_entry.size
                    {
                        "content changed"
                    } else {
                        "metadata changed"
                    };
                    rows.push(TableRowChange {
                        kind: ChangeKind::Modified,
                        key: path.clone(),
                        cells: vec![
                            path.clone(),
                            format!("{} B", old_entry.size),
                            format!("{} B", new_entry.size),
                            note.to_string(),
                        ],
                    });
                }
                Some(_) => {}
            }
        }

        for (path, new_entry) in &new.entries {
            if !old.entries.contains_key(path) {
                added += 1;
                rows.push(TableRowChange {
                    kind: ChangeKind::Added,
                    key: path.clone(),
                    cells: vec![
                        path.clone(),
                        "-".to_string(),
                        format!("{} B", new_entry.size),
                        "added".to_string(),
                    ],
                });
            }
        }

        rows.sort_by(|a, b| a.key.cmp(&b.key));

        let status = if rows.is_empty() {
            DiffStatus::Unchanged
        } else {
            DiffStatus::Modified
        };
        let summary = if rows.is_empty() {
            format!("Archive contents identical ({} entries)", new.entries.len())
        } else {
            format!("+{added} added, ~{modified} modified, -{removed} removed")
        };

        let mut report = DiffReport::new(Some(FormatId::Archive), "", "", status, summary);
        for w in old.warnings.iter().chain(new.warnings.iter()) {
            report.push_warning(w.clone());
        }
        if !rows.is_empty() {
            report.push_section(DiffSection {
                title: format!("Archive Entries ({})", new.container),
                summary: format!("{} changed entries", rows.len()),
                body: SectionBody::Table {
                    headers: vec![
                        "Entry".to_string(),
                        "Old Size".to_string(),
                        "New Size".to_string(),
                        "Detail".to_string(),
                    ],
                    changes: rows,
                },
            });
        }
        Ok(report)
    }
}

fn normalize_archive_path(raw: &str) -> String {
    let mut s = raw.replace('\\', "/");
    loop {
        if let Some(stripped) = s.strip_prefix('/') {
            s = stripped.to_string();
        } else if let Some(stripped) = s.strip_prefix("./") {
            s = stripped.to_string();
        } else {
            break;
        }
    }
    s
}

fn extract_zip(
    input: &InputSource,
    limits: &ExtractLimits,
    include_timestamps: bool,
) -> Result<ArchiveModel, UnveilError> {
    let file = File::open(&input.path)?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| UnveilError::Corrupt {
        format: "zip",
        detail: e.to_string(),
    })?;

    let total_entries = archive.len();
    let mut entries = BTreeMap::new();
    let mut budget = SharedByteBudget::new(limits.max_decompress_bytes);
    let mut budget_exhausted = false;
    let mut warnings = Vec::new();
    let mut truncated = false;

    for i in 0..total_entries {
        // Check visited index (not map len) to prevent duplicate-name map-collision DoS
        if i >= limits.max_entries {
            truncated = true;
            break;
        }
        let mut item = match archive.by_index(i) {
            Ok(it) => it,
            Err(zip::result::ZipError::UnsupportedArchive(msg))
                if msg.to_ascii_lowercase().contains("password")
                    || msg.to_ascii_lowercase().contains("encrypt") =>
            {
                return Err(UnveilError::Encrypted {
                    detail: format!("encrypted ZIP archive: {msg}"),
                });
            }
            Err(e) => {
                return Err(UnveilError::Corrupt {
                    format: "zip",
                    detail: e.to_string(),
                });
            }
        };
        let norm_path = normalize_archive_path(item.name());
        let is_dir = item.is_dir();
        let crc = item.crc32();
        let mode = item.unix_mode();
        let declared_size = item.size();

        let (actual_size, digest) = if is_dir {
            (0, "dir".to_string())
        } else if budget_exhausted
            || declared_size > limits.max_hash_bytes
            || declared_size > budget.remaining()
        {
            if !budget_exhausted && declared_size > budget.remaining() {
                warnings.push(DiagnosticWarning::new(
                    "decompress_budget",
                    format!(
                        "switched large archive entry `{norm_path}` to metadata/CRC32 (exceeded {} bytes budget)",
                        limits.max_decompress_bytes
                    ),
                ));
            }
            (declared_size, format!("crc32:{crc:08x}"))
        } else {
            let mut hasher = Sha256::new();
            let mut buf = [0u8; 8192];
            let mut total = 0u64;
            let mut entry_capped = false;
            loop {
                let n = item.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                let n_u64 = n as u64;
                if total.saturating_add(n_u64) > limits.max_hash_bytes
                    || budget.consume(n_u64).is_err()
                {
                    if !budget_exhausted {
                        warnings.push(DiagnosticWarning::new(
                            "decompress_budget",
                            format!(
                                "switched remaining archive entries to metadata/CRC32 after {} bytes cap (zip bomb guard)",
                                limits.max_decompress_bytes
                            ),
                        ));
                    }
                    budget_exhausted = true;
                    entry_capped = true;
                    break;
                }
                hasher.update(&buf[..n]);
                total += n_u64;
            }
            if entry_capped {
                (declared_size.max(total), format!("crc32:{crc:08x}"))
            } else {
                let hex = hex_encode(&hasher.finalize());
                (total, format!("sha256:{}", &hex[..16]))
            }
        };

        entries.insert(
            norm_path.clone(),
            ArchiveEntry {
                path: norm_path,
                is_dir,
                size: actual_size,
                digest,
                mode,
                mtime: None,
            },
        );
    }

    let full_file_sha256 = sha256_file(&input.path)?;
    Ok(ArchiveModel {
        container: "zip",
        full_file_sha256,
        entries,
        total_entries_seen: total_entries,
        truncated,
        include_timestamps,
        warnings,
    })
}

fn extract_tar(
    input: &InputSource,
    limits: &ExtractLimits,
    include_timestamps: bool,
) -> Result<ArchiveModel, UnveilError> {
    let full_file_sha256 = sha256_file(&input.path)?;
    let file = File::open(&input.path)?;
    // Wrap underlying stream in BudgetedReader so tar::Entries cannot read unbounded gigabytes
    let bounded = BudgetedReader::new(file, limits.max_decompress_bytes);
    extract_tar_reader("tar", full_file_sha256, bounded, limits, include_timestamps)
}

fn extract_tar_gz(
    input: &InputSource,
    limits: &ExtractLimits,
    include_timestamps: bool,
) -> Result<ArchiveModel, UnveilError> {
    let full_file_sha256 = sha256_file(&input.path)?;
    let file = File::open(&input.path)?;
    let gz = GzDecoder::new(file);
    // Wrap GzDecoder BEFORE tar::Archive to defeat gzip-bomb read-ahead when skipping entries
    let bounded = BudgetedReader::new(gz, limits.max_decompress_bytes);
    extract_tar_reader(
        "tar.gz",
        full_file_sha256,
        bounded,
        limits,
        include_timestamps,
    )
}

fn extract_tar_reader<R: Read>(
    container: &'static str,
    full_file_sha256: String,
    reader: BudgetedReader<R>,
    limits: &ExtractLimits,
    include_timestamps: bool,
) -> Result<ArchiveModel, UnveilError> {
    let mut tar = tar::Archive::new(reader);
    let mut entries = BTreeMap::new();
    let mut warnings = Vec::new();
    let mut total_seen = 0usize;
    let mut truncated = false;

    let iter = tar.entries().map_err(|e| UnveilError::Corrupt {
        format: container,
        detail: e.to_string(),
    })?;

    for entry_res in iter {
        // Gate on total_seen (not entries.len()) to prevent duplicate-path DoS
        if total_seen >= limits.max_entries {
            truncated = true;
            break;
        }
        total_seen += 1;

        let mut entry = match entry_res {
            Ok(e) => e,
            Err(e) if is_budget_error(&e) => {
                warnings.push(DiagnosticWarning::new(
                    "decompress_budget",
                    format!(
                        "stopped reading {container} stream after {} bytes cap",
                        limits.max_decompress_bytes
                    ),
                ));
                truncated = true;
                break;
            }
            Err(e) => {
                return Err(UnveilError::Corrupt {
                    format: container,
                    detail: e.to_string(),
                });
            }
        };

        let raw_path = entry
            .path()
            .map_err(|e| UnveilError::Corrupt {
                format: container,
                detail: e.to_string(),
            })?
            .to_string_lossy()
            .to_string();
        let norm_path = normalize_archive_path(&raw_path);
        let is_dir = entry.header().entry_type().is_dir();
        let size = entry.header().size().unwrap_or(0);
        let mode = entry.header().mode().ok();
        let mtime = if include_timestamps {
            entry.header().mtime().ok()
        } else {
            None
        };

        let digest = if is_dir {
            "dir".to_string()
        } else if size > limits.max_hash_bytes {
            format!("size:{size}")
        } else {
            let mut hasher = Sha256::new();
            let mut buf = [0u8; 8192];
            let mut hit_cap = false;
            loop {
                match entry.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => hasher.update(&buf[..n]),
                    Err(e) if is_budget_error(&e) => {
                        warnings.push(DiagnosticWarning::new(
                            "decompress_budget",
                            format!(
                                "stopped reading {container} stream after {} bytes cap",
                                limits.max_decompress_bytes
                            ),
                        ));
                        hit_cap = true;
                        truncated = true;
                        break;
                    }
                    Err(e) => {
                        return Err(UnveilError::Corrupt {
                            format: container,
                            detail: e.to_string(),
                        });
                    }
                }
            }
            if hit_cap {
                entries.insert(
                    norm_path.clone(),
                    ArchiveEntry {
                        path: norm_path,
                        is_dir,
                        size,
                        digest: format!("size:{size}"),
                        mode,
                        mtime,
                    },
                );
                break;
            }
            let hex = hex_encode(&hasher.finalize());
            format!("sha256:{}", &hex[..16])
        };

        entries.insert(
            norm_path.clone(),
            ArchiveEntry {
                path: norm_path,
                is_dir,
                size,
                digest,
                mode,
                mtime,
            },
        );
    }

    Ok(ArchiveModel {
        container,
        full_file_sha256,
        entries,
        total_entries_seen: total_seen,
        truncated,
        include_timestamps,
        warnings,
    })
}

fn is_budget_error(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::InvalidData
        && err
            .to_string()
            .contains("decompression byte budget exceeded")
}
