use std::fs::File;
#[cfg(any(feature = "archive", feature = "docx", feature = "excel"))]
use std::io::Cursor;
use std::io::Read;
use std::path::Path;

use crate::error::UnveilError;
use crate::traits::FormatId;

/// Parsed Git LFS pointer metadata (when a tracked binary is actually an LFS pointer file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LfsPointer {
    pub version: String,
    pub oid: String,
    pub size: u64,
}

/// High-level pre-format classification returned by `FileProbe`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeKind {
    Empty,
    LfsPointer(LfsPointer),
    Detected(FormatId),
    Unknown,
}

/// Lightweight inspection of magic bytes, ZIP central directory, and optional filename extension.
#[derive(Debug, Clone)]
pub struct FileProbe {
    pub header: Vec<u8>,
    pub file_size: u64,
    pub extension: Option<String>,
    pub zip_entries: Vec<String>,
}

impl FileProbe {
    /// Inspect an on-disk file by reading only its magic header (and ZIP central directory if PK-prefixed).
    pub fn from_path(path: &Path) -> Result<Self, UnveilError> {
        let meta = std::fs::metadata(path)?;
        let file_size = meta.len();
        let is_regular_file = meta.is_file();
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase());

        let mut file = File::open(path)?;
        let header_cap = usize::try_from(file_size.min(4096)).unwrap_or(4096);
        let mut header = if is_regular_file {
            vec![0u8; header_cap]
        } else {
            Vec::new()
        };
        if !header.is_empty() {
            file.read_exact(&mut header)?;
        } else if !is_regular_file {
            let mut buf = [0u8; 4096];
            let n = file.read(&mut buf)?;
            header.extend_from_slice(&buf[..n]);
        }

        let zip_entries = if is_zip_magic(&header) {
            peek_zip_entry_names_from_file(path)
        } else {
            Vec::new()
        };

        Ok(Self {
            header,
            file_size,
            extension,
            zip_entries,
        })
    }

    /// Inspect an in-memory byte slice (useful for tests or stdin).
    #[must_use]
    pub fn from_bytes(bytes: &[u8], extension: Option<&str>) -> Self {
        let header = bytes[..4096.min(bytes.len())].to_vec();
        let zip_entries = if is_zip_magic(&header) {
            peek_zip_entry_names_from_bytes(bytes)
        } else {
            Vec::new()
        };
        Self {
            header,
            file_size: bytes.len() as u64,
            extension: extension.map(|s| s.to_ascii_lowercase()),
            zip_entries,
        }
    }

    /// Classify empty files, Git LFS pointers, magic bytes, ZIP sub-formats, and extension fallbacks.
    #[must_use]
    pub fn classify(&self) -> ProbeKind {
        if self.file_size == 0 {
            return ProbeKind::Empty;
        }

        if let Some(lfs) = parse_lfs_pointer(&self.header, self.file_size) {
            return ProbeKind::LfsPointer(lfs);
        }

        // Exact binary magic signatures
        if self.header.starts_with(b"SQLite format 3\0") {
            return ProbeKind::Detected(FormatId::Sqlite);
        }
        if self.header.starts_with(b"PAR1") {
            return ProbeKind::Detected(FormatId::Parquet);
        }
        if self.header.starts_with(b"%PDF-") {
            return ProbeKind::Detected(FormatId::Pdf);
        }
        // Raster images: PNG, JPEG, GIF, WebP
        if self.header.starts_with(b"\x89PNG\r\n\x1a\n")
            || self.header.starts_with(b"\xFF\xD8\xFF")
            || self.header.starts_with(b"GIF87a")
            || self.header.starts_with(b"GIF89a")
            || (self.header.len() >= 12
                && &self.header[0..4] == b"RIFF"
                && &self.header[8..12] == b"WEBP")
        {
            return ProbeKind::Detected(FormatId::RasterImage);
        }
        // Legacy OLE2 Compound Document (.xls)
        if self.header.starts_with(b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1")
            && matches!(self.extension.as_deref(), Some("xls") | Some("xla"))
        {
            return ProbeKind::Detected(FormatId::Excel);
        }
        // Gzip (.tar.gz / .tgz)
        if self.header.starts_with(&[0x1F, 0x8B])
            && matches!(self.extension.as_deref(), Some("gz") | Some("tgz"))
        {
            return ProbeKind::Detected(FormatId::Archive);
        }
        // POSIX ustar TAR magic at offset 257
        if self.header.len() >= 263 && &self.header[257..262] == b"ustar" {
            return ProbeKind::Detected(FormatId::Archive);
        }
        // ZIP container disambiguation (DOCX vs XLSX/ODS vs plain ZIP)
        if is_zip_magic(&self.header) {
            if self.has_zip_entry("word/document.xml") {
                return ProbeKind::Detected(FormatId::Docx);
            }
            if self.has_zip_entry("xl/workbook.xml")
                || self.has_zip_entry("xl/workbook.bin")
                || (self.has_zip_entry("content.xml") && self.has_zip_entry("mimetype"))
            {
                return ProbeKind::Detected(FormatId::Excel);
            }
            // Fallback to extension if central directory was unreadable
            if let Some(ext) = self.extension.as_deref() {
                match ext {
                    "docx" => return ProbeKind::Detected(FormatId::Docx),
                    "xlsx" | "xlsm" | "xlsb" | "ods" => {
                        return ProbeKind::Detected(FormatId::Excel)
                    }
                    _ => {}
                }
            }
            return ProbeKind::Detected(FormatId::Archive);
        }
        // Extension fallback
        match self.extension.as_deref() {
            Some("xlsx" | "xlsm" | "xlsb" | "xls" | "ods") => ProbeKind::Detected(FormatId::Excel),
            Some("sqlite" | "sqlite3" | "db") => ProbeKind::Detected(FormatId::Sqlite),
            Some("parquet") => ProbeKind::Detected(FormatId::Parquet),
            Some("pdf") => ProbeKind::Detected(FormatId::Pdf),
            Some("docx") => ProbeKind::Detected(FormatId::Docx),
            Some("zip" | "tar" | "tgz") => ProbeKind::Detected(FormatId::Archive),
            Some("png" | "jpg" | "jpeg" | "gif" | "webp") => {
                ProbeKind::Detected(FormatId::RasterImage)
            }
            _ => ProbeKind::Unknown,
        }
    }

    #[must_use]
    pub fn has_zip_entry(&self, target: &str) -> bool {
        self.zip_entries
            .iter()
            .any(|name| name.eq_ignore_ascii_case(target))
    }
}

#[must_use]
fn is_zip_magic(header: &[u8]) -> bool {
    header.starts_with(b"PK\x03\x04") || header.starts_with(b"PK\x05\x06")
}

#[must_use]
fn parse_lfs_pointer(header: &[u8], file_size: u64) -> Option<LfsPointer> {
    // Git LFS pointers are tiny UTF-8 text files (< 1 KiB)
    if file_size > 1024 {
        return None;
    }
    let text = std::str::from_utf8(header).ok()?;
    let mut version = None;
    let mut oid = None;
    let mut size = None;

    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("version ") {
            if rest.trim() == "https://git-lfs.github.com/spec/v1" {
                version = Some(rest.trim().to_string());
            }
        } else if let Some(rest) = line.strip_prefix("oid ") {
            let trimmed = rest.trim();
            if let Some(hex) = trimmed.strip_prefix("sha256:") {
                if !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    oid = Some(trimmed.to_string());
                }
            }
        } else if let Some(rest) = line.strip_prefix("size ") {
            size = rest.trim().parse::<u64>().ok();
        }
    }

    Some(LfsPointer {
        version: version?,
        oid: oid?,
        size: size?,
    })
}

#[cfg(any(feature = "archive", feature = "docx", feature = "excel"))]
fn peek_zip_entry_names_from_file(path: &Path) -> Vec<String> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let Ok(archive) = zip::ZipArchive::new(file) else {
        return Vec::new();
    };
    archive.file_names().take(512).map(String::from).collect()
}

#[cfg(not(any(feature = "archive", feature = "docx", feature = "excel")))]
fn peek_zip_entry_names_from_file(_path: &Path) -> Vec<String> {
    Vec::new()
}

#[cfg(any(feature = "archive", feature = "docx", feature = "excel"))]
fn peek_zip_entry_names_from_bytes(bytes: &[u8]) -> Vec<String> {
    let Ok(archive) = zip::ZipArchive::new(Cursor::new(bytes)) else {
        return Vec::new();
    };
    archive.file_names().take(512).map(String::from).collect()
}

#[cfg(not(any(feature = "archive", feature = "docx", feature = "excel")))]
fn peek_zip_entry_names_from_bytes(_bytes: &[u8]) -> Vec<String> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_empty_file() {
        let probe = FileProbe::from_bytes(&[], Some("xlsx"));
        assert_eq!(probe.classify(), ProbeKind::Empty);
    }

    #[test]
    fn detects_git_lfs_pointer() {
        let lfs = b"version https://git-lfs.github.com/spec/v1\noid sha256:4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393\nsize 12345\n";
        let probe = FileProbe::from_bytes(lfs, Some("parquet"));
        assert_eq!(
            probe.classify(),
            ProbeKind::LfsPointer(LfsPointer {
                version: "https://git-lfs.github.com/spec/v1".into(),
                oid: "sha256:4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393"
                    .into(),
                size: 12345,
            })
        );
    }

    #[test]
    fn detects_magic_headers_without_extension() {
        assert_eq!(
            FileProbe::from_bytes(b"SQLite format 3\0rest", None).classify(),
            ProbeKind::Detected(FormatId::Sqlite)
        );
        assert_eq!(
            FileProbe::from_bytes(b"PAR1xxxx", None).classify(),
            ProbeKind::Detected(FormatId::Parquet)
        );
        assert_eq!(
            FileProbe::from_bytes(b"%PDF-1.7\n", None).classify(),
            ProbeKind::Detected(FormatId::Pdf)
        );
        assert_eq!(
            FileProbe::from_bytes(b"\x89PNG\r\n\x1a\nxxxx", None).classify(),
            ProbeKind::Detected(FormatId::RasterImage)
        );
    }

    #[test]
    fn leaves_svg_untouched_as_plain_text() {
        let svg = b"<?xml version=\"1.0\"?><svg viewBox=\"0 0 100 100\"></svg>";
        assert_eq!(
            FileProbe::from_bytes(svg, Some("svg")).classify(),
            ProbeKind::Unknown
        );
    }
}
