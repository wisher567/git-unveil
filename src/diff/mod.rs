pub mod report;
pub mod text;

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::diff::report::{
    ChangeKind, DiffReport, DiffSection, DiffStatus, KeyValueChange, SectionBody,
};
use crate::error::{DiagnosticWarning, UnveilError};
use crate::limits::ExtractLimits;
use crate::probe::{LfsPointer, ProbeKind};
use crate::traits::{DiffOptions, FormatId, FormatRegistry, InputSource};

/// Compare two sorted key-value metadata maps into deterministic `KeyValueChange` entries.
#[must_use]
pub fn diff_kv_maps(
    old: &BTreeMap<String, String>,
    new: &BTreeMap<String, String>,
) -> Vec<KeyValueChange> {
    let mut changes = Vec::new();
    for (k, old_v) in old {
        match new.get(k) {
            None => changes.push(KeyValueChange {
                key: k.clone(),
                kind: ChangeKind::Removed,
                old: Some(old_v.clone()),
                new: None,
            }),
            Some(new_v) if new_v != old_v => changes.push(KeyValueChange {
                key: k.clone(),
                kind: ChangeKind::Modified,
                old: Some(old_v.clone()),
                new: Some(new_v.clone()),
            }),
            Some(_) => {}
        }
    }
    for (k, new_v) in new {
        if !old.contains_key(k) {
            changes.push(KeyValueChange {
                key: k.clone(),
                kind: ChangeKind::Added,
                old: None,
                new: Some(new_v.clone()),
            });
        }
    }
    changes.sort_by(|a, b| a.key.cmp(&b.key));
    changes
}

/// Compute SHA-256 hex digest of a file using streaming reads.
pub fn sha256_file(path: &Path) -> Result<String, UnveilError> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    let digest = hasher.finalize();
    Ok(hex_encode(&digest))
}

#[must_use]
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Check whether a path represents a deleted/missing side (`/dev/null`, `NUL`, or non-existent).
#[must_use]
pub fn is_null_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    raw == "/dev/null" || raw.eq_ignore_ascii_case("nul") || raw == "-"
}

/// Execute Git `textconv` conversion on a single file.
/// When `strict` is false (default for Git), parse errors degrade gracefully to a diagnostic
/// metadata block rather than aborting `git log -p`.
pub fn run_textconv(
    registry: &FormatRegistry,
    path: &Path,
    limits: &ExtractLimits,
    opts: &DiffOptions,
    strict: bool,
    out: &mut dyn Write,
) -> Result<(), UnveilError> {
    let input = InputSource::from_path(path)?;
    match input.probe.classify() {
        ProbeKind::Empty => {
            writeln!(out, "[empty file: 0 bytes]")?;
            Ok(())
        }
        ProbeKind::LfsPointer(lfs) => write_lfs_canonical(&lfs, out),
        ProbeKind::Detected(fmt) => {
            if let Some(driver) = registry.get(fmt) {
                let mut bounded = BoundedWriter::new(out, limits.max_bytes);
                match driver.write_textconv(&input, limits, opts, &mut bounded) {
                    Ok(()) => {
                        if bounded.truncated {
                            let full_sha =
                                sha256_file(path).unwrap_or_else(|_| "unavailable".to_string());
                            writeln!(
                                bounded.inner,
                                "\n[truncated: output exceeded --max-bytes ({} bytes)]",
                                limits.max_bytes
                            )?;
                            writeln!(bounded.inner, "full_file_sha256: {full_sha}")?;
                        }
                        Ok(())
                    }
                    Err(err) if !strict => {
                        write_fallback_textconv(&input, Some(fmt), &err, bounded.inner)
                    }
                    Err(err) => Err(err),
                }
            } else if !strict {
                write_fallback_textconv(
                    &input,
                    Some(fmt),
                    &UnveilError::Config(format!("format `{fmt}` is not compiled into this build")),
                    out,
                )
            } else {
                Err(UnveilError::UnsupportedFormat)
            }
        }
        ProbeKind::Unknown => {
            if strict {
                Err(UnveilError::UnsupportedFormat)
            } else {
                write_fallback_textconv(&input, None, &UnveilError::UnsupportedFormat, out)
            }
        }
    }
}

/// Execute a semantic diff between two files (supporting added/removed sides, LFS pointers,
/// format changes, and identical byte short-circuiting).
pub fn run_diff(
    registry: &FormatRegistry,
    old_path: &Path,
    new_path: &Path,
    limits: &ExtractLimits,
    opts: &DiffOptions,
) -> Result<DiffReport, UnveilError> {
    let old_is_null = is_null_path(old_path);
    let new_is_null = is_null_path(new_path);

    let old_label = old_path.to_string_lossy().to_string();
    let new_label = new_path.to_string_lossy().to_string();

    if old_is_null && new_is_null {
        return Err(UnveilError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "neither old nor new file was provided",
        )));
    }

    if old_is_null {
        return build_single_side_report(registry, new_path, true, limits, opts);
    }
    if new_is_null {
        return build_single_side_report(registry, old_path, false, limits, opts);
    }

    let old_input = InputSource::from_path(old_path)?;
    let new_input = InputSource::from_path(new_path)?;

    // Fast byte-identical short-circuit (skip if either side has a live SQLite `-wal` sidecar)
    let has_wal_sidecar = has_sqlite_wal(old_path) || has_sqlite_wal(new_path);
    if !has_wal_sidecar && old_input.probe.file_size == new_input.probe.file_size {
        let old_hash = sha256_file(old_path)?;
        let new_hash = sha256_file(new_path)?;
        if old_hash == new_hash {
            let fmt = match new_input.probe.classify() {
                ProbeKind::Detected(f) => Some(f),
                _ => None,
            };
            return Ok(DiffReport::new(
                fmt,
                old_label,
                new_label,
                DiffStatus::Unchanged,
                format!(
                    "Files are byte-identical ({} bytes)",
                    new_input.probe.file_size
                ),
            ));
        }
    }

    let old_kind = old_input.probe.classify();
    let new_kind = new_input.probe.classify();

    match (old_kind, new_kind) {
        (ProbeKind::LfsPointer(a), ProbeKind::LfsPointer(b)) => {
            Ok(diff_lfs_pointers(&old_label, &new_label, &a, &b))
        }
        (ProbeKind::Detected(f_old), ProbeKind::Detected(f_new)) if f_old == f_new => {
            if let Some(driver) = registry.get(f_old) {
                let mut report = driver.diff_inputs(&old_input, &new_input, limits, opts)?;
                report.old_label = old_label;
                report.new_label = new_label;
                Ok(report)
            } else {
                Ok(build_binary_fallback_diff(
                    Some(f_old),
                    &old_input,
                    &new_input,
                    format!("Format `{f_old}` is not enabled in this build"),
                )?)
            }
        }
        (k_old, k_new) => {
            let mut report = DiffReport::new(
                None,
                old_label,
                new_label,
                DiffStatus::FormatChanged,
                format!(
                    "File kind changed from {} ({} bytes) to {} ({} bytes)",
                    probe_kind_label(&k_old),
                    old_input.probe.file_size,
                    probe_kind_label(&k_new),
                    new_input.probe.file_size,
                ),
            );
            report.push_section(DiffSection {
                title: "Format Change".to_string(),
                summary: "Old and new files have different binary formats".to_string(),
                body: SectionBody::KeyValues {
                    changes: vec![
                        KeyValueChange {
                            key: "format".to_string(),
                            kind: ChangeKind::Modified,
                            old: Some(probe_kind_label(&k_old)),
                            new: Some(probe_kind_label(&k_new)),
                        },
                        KeyValueChange {
                            key: "size_bytes".to_string(),
                            kind: ChangeKind::Modified,
                            old: Some(old_input.probe.file_size.to_string()),
                            new: Some(new_input.probe.file_size.to_string()),
                        },
                    ],
                },
            });
            Ok(report)
        }
    }
}

fn build_single_side_report(
    registry: &FormatRegistry,
    path: &Path,
    is_added: bool,
    limits: &ExtractLimits,
    opts: &DiffOptions,
) -> Result<DiffReport, UnveilError> {
    let input = InputSource::from_path(path)?;
    let kind = input.probe.classify();
    let fmt = match kind {
        ProbeKind::Detected(f) => Some(f),
        _ => None,
    };
    let status = if is_added {
        DiffStatus::Added
    } else {
        DiffStatus::Removed
    };
    let verb = if is_added { "Added" } else { "Removed" };
    let label = path.to_string_lossy().to_string();
    let (old_label, new_label) = if is_added {
        ("/dev/null".to_string(), label)
    } else {
        (label, "/dev/null".to_string())
    };

    let mut report = DiffReport::new(
        fmt,
        old_label,
        new_label,
        status,
        format!(
            "{verb} {} file ({} bytes)",
            probe_kind_label(&kind),
            input.probe.file_size
        ),
    );

    let mut canonical = Vec::new();
    if run_textconv(registry, path, limits, opts, false, &mut canonical).is_ok() {
        let text = String::from_utf8_lossy(&canonical).to_string();
        let unified = if is_added {
            text::unified_text_diff("", &text, 0, 120)
        } else {
            text::unified_text_diff(&text, "", 0, 120)
        };
        if !unified.is_empty() {
            report.push_section(DiffSection {
                title: format!("{verb} Content Preview"),
                summary: format!("{} bytes canonical preview", text.len()),
                body: SectionBody::TextDiff { unified },
            });
        }
    }

    Ok(report)
}

fn build_binary_fallback_diff(
    fmt: Option<FormatId>,
    old: &InputSource,
    new: &InputSource,
    reason: String,
) -> Result<DiffReport, UnveilError> {
    let old_hash = sha256_file(&old.path)?;
    let new_hash = sha256_file(&new.path)?;
    let mut report = DiffReport::new(
        fmt,
        old.path.to_string_lossy().to_string(),
        new.path.to_string_lossy().to_string(),
        DiffStatus::Modified,
        format!(
            "Binary file changed ({} -> {} bytes)",
            old.probe.file_size, new.probe.file_size
        ),
    );
    report.push_warning(DiagnosticWarning::new("fallback", reason));
    report.push_section(DiffSection {
        title: "Binary Metadata".to_string(),
        summary: "Fallback hash & size comparison".to_string(),
        body: SectionBody::KeyValues {
            changes: vec![
                KeyValueChange {
                    key: "size_bytes".to_string(),
                    kind: ChangeKind::Modified,
                    old: Some(old.probe.file_size.to_string()),
                    new: Some(new.probe.file_size.to_string()),
                },
                KeyValueChange {
                    key: "sha256".to_string(),
                    kind: ChangeKind::Modified,
                    old: Some(old_hash),
                    new: Some(new_hash),
                },
            ],
        },
    });
    Ok(report)
}

fn diff_lfs_pointers(
    old_label: &str,
    new_label: &str,
    old: &LfsPointer,
    new: &LfsPointer,
) -> DiffReport {
    if old == new {
        return DiffReport::new(
            None,
            old_label,
            new_label,
            DiffStatus::Unchanged,
            format!(
                "Git LFS pointer unchanged ({}, {} bytes)",
                new.oid, new.size
            ),
        );
    }
    let mut report = DiffReport::new(
        None,
        old_label,
        new_label,
        DiffStatus::Modified,
        format!(
            "Git LFS pointer changed ({} -> {} bytes)",
            old.size, new.size
        ),
    );
    report.push_section(DiffSection {
        title: "Git LFS Pointer".to_string(),
        summary: "Pointer metadata delta (blob not downloaded)".to_string(),
        body: SectionBody::KeyValues {
            changes: vec![
                KeyValueChange {
                    key: "oid".to_string(),
                    kind: ChangeKind::Modified,
                    old: Some(old.oid.clone()),
                    new: Some(new.oid.clone()),
                },
                KeyValueChange {
                    key: "size_bytes".to_string(),
                    kind: ChangeKind::Modified,
                    old: Some(old.size.to_string()),
                    new: Some(new.size.to_string()),
                },
            ],
        },
    });
    report
}

fn write_lfs_canonical(lfs: &LfsPointer, out: &mut dyn Write) -> Result<(), UnveilError> {
    use crate::sanitize::sanitize_text;
    writeln!(out, "[git-lfs pointer]")?;
    writeln!(out, "version: {}", sanitize_text(&lfs.version, false))?;
    writeln!(out, "oid: {}", sanitize_text(&lfs.oid, false))?;
    writeln!(out, "size: {}", lfs.size)?;
    Ok(())
}

fn write_fallback_textconv(
    input: &InputSource,
    fmt: Option<FormatId>,
    err: &UnveilError,
    out: &mut dyn Write,
) -> Result<(), UnveilError> {
    use crate::sanitize::sanitize_text;
    let digest = sha256_file(&input.path).unwrap_or_else(|_| "unavailable".to_string());
    let fmt_name = fmt.map_or("binary", FormatId::as_str);
    writeln!(out, "[git-unveil fallback: {fmt_name}]")?;
    writeln!(out, "size_bytes: {}", input.probe.file_size)?;
    writeln!(out, "sha256: {digest}")?;
    writeln!(out, "note: {}", sanitize_text(&err.to_string(), false))?;
    Ok(())
}

struct BoundedWriter<'a> {
    inner: &'a mut dyn Write,
    remaining: usize,
    truncated: bool,
}

impl<'a> BoundedWriter<'a> {
    fn new(inner: &'a mut dyn Write, max_bytes: usize) -> Self {
        Self {
            inner,
            remaining: max_bytes,
            truncated: false,
        }
    }
}

impl Write for BoundedWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.remaining == 0 {
            self.truncated = true;
            return Ok(buf.len());
        }
        if buf.len() <= self.remaining {
            self.inner.write_all(buf)?;
            self.remaining -= buf.len();
            return Ok(buf.len());
        }
        let cut = floor_char_boundary(buf, self.remaining);
        if cut > 0 {
            self.inner.write_all(&buf[..cut])?;
            self.remaining -= cut;
        }
        self.remaining = 0;
        self.truncated = true;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn probe_kind_label(kind: &ProbeKind) -> String {
    match kind {
        ProbeKind::Empty => "empty".to_string(),
        ProbeKind::LfsPointer(_) => "git-lfs".to_string(),
        ProbeKind::Detected(fmt) => fmt.as_str().to_string(),
        ProbeKind::Unknown => "binary".to_string(),
    }
}

fn has_sqlite_wal(path: &Path) -> bool {
    let mut os = path.as_os_str().to_os_string();
    os.push("-wal");
    Path::new(&os).exists()
}

fn floor_char_boundary(bytes: &[u8], max_len: usize) -> usize {
    let mut end = max_len.min(bytes.len());
    while end > 0 && std::str::from_utf8(&bytes[..end]).is_err() {
        end -= 1;
    }
    end
}
