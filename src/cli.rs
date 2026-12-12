use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::limits::ExtractLimits;
use crate::render::OutputFormat;
use crate::traits::DiffOptions;

/// Single-binary semantic git diff & PR comment engine for binary and structured files.
#[derive(Debug, Parser)]
#[command(name = "git-unveil", version, about, long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Emit deterministic canonical text for Git's `textconv` diff driver.
    Textconv(TextconvArgs),

    /// Produce a rich semantic diff between two binary or structured files.
    Diff(DiffArgs),

    /// Configure Git (.gitattributes + .gitconfig) to use git-unveil automatically.
    Install(InstallArgs),

    /// Remove git-unveil managed blocks from Git configuration.
    Uninstall(UninstallArgs),

    /// Verify Git wiring, cache settings, and supported format parsers.
    Doctor,

    /// List all compiled-in formats and their file extensions.
    Formats,
}

#[derive(Debug, Args)]
pub struct CommonLimitsArgs {
    /// Maximum rows extracted per table/sheet/parquet file.
    #[arg(long, default_value_t = 1_000)]
    pub max_rows: usize,

    /// Maximum columns extracted per sheet/table.
    #[arg(long, default_value_t = 128)]
    pub max_cols: usize,

    /// Maximum canonical text bytes emitted in textconv mode.
    #[arg(long, default_value_t = 524_288)]
    pub max_bytes: usize,

    /// Maximum entries inspected inside ZIP/TAR archives.
    #[arg(long, default_value_t = 10_000)]
    pub max_entries: usize,

    /// Maximum pages extracted from PDF documents.
    #[arg(long, default_value_t = 200)]
    pub max_pages: usize,

    /// Include volatile timestamps (e.g., archive mtimes) in canonical output.
    #[arg(long, default_value_t = false)]
    pub include_timestamps: bool,

    /// Include spreadsheet formulas alongside evaluated cell values.
    #[arg(long, default_value_t = false)]
    pub include_formulas: bool,
}

impl CommonLimitsArgs {
    #[must_use]
    pub fn to_limits(&self) -> ExtractLimits {
        ExtractLimits {
            max_rows: self.max_rows,
            max_cols: self.max_cols,
            max_bytes: self.max_bytes,
            max_entries: self.max_entries,
            max_pages: self.max_pages,
            ..ExtractLimits::default()
        }
    }

    #[must_use]
    pub fn to_diff_options(&self) -> DiffOptions {
        DiffOptions {
            include_timestamps: self.include_timestamps,
            include_formulas: self.include_formulas,
        }
    }
}

#[derive(Debug, Args)]
pub struct TextconvArgs {
    /// File path passed by Git `textconv` (or manually).
    pub file: PathBuf,

    /// Schema version token used by Git to invalidate stale textconv caches on upgrades.
    #[arg(long, default_value_t = 1)]
    pub schema: u32,

    /// Exit with non-zero status on parse failures instead of graceful fallback output.
    #[arg(long, default_value_t = false)]
    pub strict: bool,

    #[command(flatten)]
    pub limits: CommonLimitsArgs,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliOutputFormat {
    Terminal,
    Markdown,
    Json,
}

impl From<CliOutputFormat> for OutputFormat {
    fn from(value: CliOutputFormat) -> Self {
        match value {
            CliOutputFormat::Terminal => Self::Terminal,
            CliOutputFormat::Markdown => Self::Markdown,
            CliOutputFormat::Json => Self::Json,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ColorChoice {
    Auto,
    Always,
    Never,
}

#[derive(Debug, Args)]
pub struct DiffArgs {
    /// Old file path (use `/dev/null` or `NUL` for added files).
    pub old: PathBuf,

    /// New file path (use `/dev/null` or `NUL` for deleted files).
    pub new: PathBuf,

    /// Output format (`terminal`, `markdown`, or `json`).
    #[arg(short, long, value_enum, default_value_t = CliOutputFormat::Terminal)]
    pub format: CliOutputFormat,

    /// Color output mode for terminal rendering.
    #[arg(long, value_enum, default_value_t = ColorChoice::Auto)]
    pub color: ColorChoice,

    /// Exit with status code 1 when files differ (matches `git diff --exit-code`).
    #[arg(long, default_value_t = false)]
    pub exit_code: bool,

    /// Maximum character budget for Markdown PR comment rendering.
    #[arg(long, default_value_t = 60_000)]
    pub max_markdown_chars: usize,

    #[command(flatten)]
    pub limits: CommonLimitsArgs,
}

#[derive(Debug, Args)]
pub struct InstallArgs {
    /// Install globally into ~/.gitconfig and global attributes file.
    #[arg(long, conflicts_with = "private")]
    pub global: bool,

    /// Install locally into .git/info/attributes instead of tracked .gitattributes.
    #[arg(long)]
    pub private: bool,

    /// Preview planned changes without modifying any files.
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Debug, Args)]
pub struct UninstallArgs {
    /// Remove global Git configuration instead of local repo configuration.
    #[arg(long)]
    pub global: bool,

    /// Remove from .git/info/attributes instead of .gitattributes.
    #[arg(long)]
    pub private: bool,
}
