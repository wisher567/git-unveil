pub mod json;
pub mod markdown;
pub mod terminal;

use std::io::Write;

use crate::diff::report::DiffReport;
use crate::error::UnveilError;

/// Output rendering format for `git-unveil diff`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Terminal,
    Markdown,
    Json,
}

/// Options controlling rendered diff output.
#[derive(Debug, Clone, Copy)]
pub struct RenderOptions {
    pub use_color: bool,
    pub max_markdown_chars: usize,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            use_color: std::env::var_os("NO_COLOR").is_none(),
            max_markdown_chars: 60_000,
        }
    }
}

pub fn render_report(
    report: &DiffReport,
    format: OutputFormat,
    opts: &RenderOptions,
    out: &mut dyn Write,
) -> Result<(), UnveilError> {
    match format {
        OutputFormat::Terminal => terminal::render(report, opts.use_color, out),
        OutputFormat::Markdown => markdown::render(report, opts.max_markdown_chars, out),
        OutputFormat::Json => json::render(report, out),
    }
}
