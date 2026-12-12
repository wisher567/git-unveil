use serde::Serialize;

use crate::error::DiagnosticWarning;
use crate::traits::FormatId;

/// Versioned schema number for `--format json`.
pub const JSON_SCHEMA_VERSION: u32 = 1;

/// High-level change status for a diffed file pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffStatus {
    Unchanged,
    Modified,
    Added,
    Removed,
    FormatChanged,
}

/// Kind of delta for individual rows, keys, or archive entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Removed,
    Modified,
}

/// Key-value metadata delta (EXIF, PDF info, Parquet stats, file properties).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeyValueChange {
    pub key: String,
    pub kind: ChangeKind,
    pub old: Option<String>,
    pub new: Option<String>,
}

/// Tabular row delta (Excel cells, SQLite rows, Parquet preview, Archive entries).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TableRowChange {
    pub kind: ChangeKind,
    pub key: String,
    pub cells: Vec<String>,
}

/// Structured content block inside a `DiffSection`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SectionBody {
    KeyValues {
        changes: Vec<KeyValueChange>,
    },
    Table {
        headers: Vec<String>,
        changes: Vec<TableRowChange>,
    },
    TextDiff {
        unified: String,
    },
    Note {
        text: String,
    },
}

/// Named section in a semantic diff (e.g., "Sheet: Revenue", "Table: users", "EXIF Metadata").
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffSection {
    pub title: String,
    pub summary: String,
    pub body: SectionBody,
}

/// Format-agnostic semantic diff AST shared by Terminal, Markdown, and JSON renderers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffReport {
    pub schema_version: u32,
    pub format: Option<FormatId>,
    pub old_label: String,
    pub new_label: String,
    pub status: DiffStatus,
    pub summary: String,
    pub sections: Vec<DiffSection>,
    pub warnings: Vec<DiagnosticWarning>,
}

impl DiffReport {
    #[must_use]
    pub fn new(
        format: Option<FormatId>,
        old_label: impl Into<String>,
        new_label: impl Into<String>,
        status: DiffStatus,
        summary: impl Into<String>,
    ) -> Self {
        Self {
            schema_version: JSON_SCHEMA_VERSION,
            format,
            old_label: old_label.into(),
            new_label: new_label.into(),
            status,
            summary: summary.into(),
            sections: Vec::new(),
            warnings: Vec::new(),
        }
    }

    #[must_use]
    pub fn is_changed(&self) -> bool {
        self.status != DiffStatus::Unchanged
    }

    pub fn push_section(&mut self, section: DiffSection) {
        self.sections.push(section);
    }

    pub fn push_warning(&mut self, warning: DiagnosticWarning) {
        self.warnings.push(warning);
    }
}
