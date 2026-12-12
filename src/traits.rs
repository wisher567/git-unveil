use std::collections::BTreeMap;
use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::diff::report::DiffReport;
use crate::error::UnveilError;
use crate::limits::ExtractLimits;
use crate::probe::FileProbe;

/// Supported binary / structured file families.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FormatId {
    Excel,
    Sqlite,
    Parquet,
    Pdf,
    Docx,
    Archive,
    RasterImage,
}

impl FormatId {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Excel => "excel",
            Self::Sqlite => "sqlite",
            Self::Parquet => "parquet",
            Self::Pdf => "pdf",
            Self::Docx => "docx",
            Self::Archive => "archive",
            Self::RasterImage => "image",
        }
    }

    #[must_use]
    pub const fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Excel => &["xlsx", "xlsm", "xlsb", "xls", "ods"],
            Self::Sqlite => &["sqlite", "sqlite3", "db"],
            Self::Parquet => &["parquet"],
            Self::Pdf => &["pdf"],
            Self::Docx => &["docx"],
            Self::Archive => &["zip", "tar", "tgz", "tar.gz"],
            Self::RasterImage => &["png", "jpg", "jpeg", "gif", "webp"],
        }
    }
}

impl std::fmt::Display for FormatId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Detection confidence for ordering codec matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Confidence {
    None,
    ExtensionOnly,
    ContainerMatch,
    MagicExact,
}

/// Input file reference passed to format codecs.
#[derive(Debug, Clone)]
pub struct InputSource {
    pub path: PathBuf,
    pub display_name: String,
    pub probe: FileProbe,
}

impl InputSource {
    pub fn from_path(path: &Path) -> Result<Self, UnveilError> {
        let probe = FileProbe::from_path(path)?;
        let display_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown")
            .to_string();
        Ok(Self {
            path: path.to_path_buf(),
            display_name,
            probe,
        })
    }
}

/// Options controlling diff computation.
#[derive(Debug, Clone, Copy, Default)]
pub struct DiffOptions {
    pub include_timestamps: bool,
    pub include_formulas: bool,
}

/// Deterministic canonical plain-text serializer used by Git `textconv`.
/// Implementations MUST NOT embed input file paths or wall-clock timestamps.
pub trait CanonicalText {
    fn write_canonical(&self, out: &mut dyn Write) -> Result<(), UnveilError>;
}

/// Strongly typed per-format extractor and semantic differ.
pub trait FormatCodec: Send + Sync + 'static {
    type Model: CanonicalText + Send + Sync;

    fn id(&self) -> FormatId;
    fn detect(&self, probe: &FileProbe) -> Confidence;
    fn extract(
        &self,
        input: &InputSource,
        limits: &ExtractLimits,
        opts: &DiffOptions,
    ) -> Result<Self::Model, UnveilError>;
    fn diff(
        &self,
        old: &Self::Model,
        new: &Self::Model,
        opts: &DiffOptions,
    ) -> Result<DiffReport, UnveilError>;
}

/// Object-safe bridge stored in `FormatRegistry`.
pub trait FormatDriver: Send + Sync {
    fn id(&self) -> FormatId;
    fn detect(&self, probe: &FileProbe) -> Confidence;
    fn write_textconv(
        &self,
        input: &InputSource,
        limits: &ExtractLimits,
        opts: &DiffOptions,
        out: &mut dyn Write,
    ) -> Result<(), UnveilError>;
    fn diff_inputs(
        &self,
        old: &InputSource,
        new: &InputSource,
        limits: &ExtractLimits,
        opts: &DiffOptions,
    ) -> Result<DiffReport, UnveilError>;
}

impl<T: FormatCodec> FormatDriver for T {
    fn id(&self) -> FormatId {
        FormatCodec::id(self)
    }

    fn detect(&self, probe: &FileProbe) -> Confidence {
        FormatCodec::detect(self, probe)
    }

    fn write_textconv(
        &self,
        input: &InputSource,
        limits: &ExtractLimits,
        opts: &DiffOptions,
        out: &mut dyn Write,
    ) -> Result<(), UnveilError> {
        let format = self.id().as_str();
        let model = catch_unwind(AssertUnwindSafe(|| self.extract(input, limits, opts)))
            .map_err(|payload| panic_to_error(format, payload))??;
        model.write_canonical(out)
    }

    fn diff_inputs(
        &self,
        old: &InputSource,
        new: &InputSource,
        limits: &ExtractLimits,
        opts: &DiffOptions,
    ) -> Result<DiffReport, UnveilError> {
        let format = self.id().as_str();
        let old_model = catch_unwind(AssertUnwindSafe(|| self.extract(old, limits, opts)))
            .map_err(|payload| panic_to_error(format, payload))??;
        let new_model = catch_unwind(AssertUnwindSafe(|| self.extract(new, limits, opts)))
            .map_err(|payload| panic_to_error(format, payload))??;
        catch_unwind(AssertUnwindSafe(|| self.diff(&old_model, &new_model, opts)))
            .map_err(|payload| panic_to_error(format, payload))?
    }
}

fn panic_to_error(format: &'static str, payload: Box<dyn std::any::Any + Send>) -> UnveilError {
    let detail = if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unexpected internal parser panic".to_string()
    };
    UnveilError::ParserPanic { format, detail }
}

/// Registry mapping `FormatId` to active `FormatDriver` implementations.
#[derive(Default)]
pub struct FormatRegistry {
    drivers: BTreeMap<FormatId, Box<dyn FormatDriver>>,
}

impl FormatRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register<D: FormatDriver + 'static>(&mut self, driver: D) {
        self.drivers.insert(driver.id(), Box::new(driver));
    }

    #[must_use]
    pub fn get(&self, id: FormatId) -> Option<&dyn FormatDriver> {
        self.drivers.get(&id).map(Box::as_ref)
    }

    #[must_use]
    pub fn supported_formats(&self) -> Vec<FormatId> {
        self.drivers.keys().copied().collect()
    }
}
