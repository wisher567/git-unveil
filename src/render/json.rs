use std::io::Write;

use crate::diff::report::DiffReport;
use crate::error::UnveilError;

pub fn render(report: &DiffReport, out: &mut dyn Write) -> Result<(), UnveilError> {
    let json = serde_json::to_string_pretty(report)
        .map_err(|e| UnveilError::Config(format!("failed to serialize JSON report: {e}")))?;
    writeln!(out, "{json}")?;
    Ok(())
}
