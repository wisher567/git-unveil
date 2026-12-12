use std::io::Write;

use anstyle::{AnsiColor, Color, Style};

use crate::diff::report::{ChangeKind, DiffReport, DiffStatus, SectionBody};
use crate::error::UnveilError;
use crate::sanitize::sanitize_text;

pub fn render(
    report: &DiffReport,
    use_color: bool,
    out: &mut dyn Write,
) -> Result<(), UnveilError> {
    let bold = if use_color {
        Style::new().bold()
    } else {
        Style::new()
    };
    let green = fg(use_color, AnsiColor::Green);
    let red = fg(use_color, AnsiColor::Red);
    let yellow = fg(use_color, AnsiColor::Yellow);
    let cyan = fg(use_color, AnsiColor::Cyan);
    let dim = if use_color {
        Style::new().dimmed()
    } else {
        Style::new()
    };

    let status_style = match report.status {
        DiffStatus::Added => green,
        DiffStatus::Removed => red,
        DiffStatus::Modified | DiffStatus::FormatChanged => yellow,
        DiffStatus::Unchanged => dim,
    };

    let fmt_badge = report
        .format
        .map_or_else(|| "binary".to_string(), |f| f.as_str().to_string());

    writeln!(
        out,
        "{bold}[{fmt_badge}] {old} -> {new}{bold:#} ({status_style}{status:?}{status_style:#})",
        old = sanitize_text(&report.old_label, false),
        new = sanitize_text(&report.new_label, false),
        status = report.status,
    )?;
    writeln!(out, "{dim}{}{dim:#}", sanitize_text(&report.summary, false))?;

    for warning in &report.warnings {
        writeln!(
            out,
            "{yellow}warning [{}]: {}{yellow:#}",
            sanitize_text(&warning.code, false),
            sanitize_text(&warning.message, false)
        )?;
    }

    for section in &report.sections {
        writeln!(out)?;
        writeln!(
            out,
            "{cyan}## {}{cyan:#} {dim}({}){dim:#}",
            sanitize_text(&section.title, false),
            sanitize_text(&section.summary, false)
        )?;

        match &section.body {
            SectionBody::KeyValues { changes } => {
                for kv in changes {
                    let (prefix, style) = match kv.kind {
                        ChangeKind::Added => ("+", green),
                        ChangeKind::Removed => ("-", red),
                        ChangeKind::Modified => ("~", yellow),
                    };
                    let key = sanitize_text(&kv.key, false);
                    match (&kv.old, &kv.new) {
                        (Some(o), Some(n)) => writeln!(
                            out,
                            "  {style}{prefix} {key}: {o} -> {n}{style:#}",
                            o = sanitize_text(o, false),
                            n = sanitize_text(n, false)
                        )?,
                        (None, Some(n)) => writeln!(
                            out,
                            "  {style}{prefix} {key}: {n}{style:#}",
                            n = sanitize_text(n, false)
                        )?,
                        (Some(o), None) => writeln!(
                            out,
                            "  {style}{prefix} {key}: {o}{style:#}",
                            o = sanitize_text(o, false)
                        )?,
                        (None, None) => writeln!(out, "  {style}{prefix} {key}{style:#}")?,
                    }
                }
            }
            SectionBody::Table { headers, changes } => {
                if !headers.is_empty() {
                    let hdr = headers
                        .iter()
                        .map(|h| sanitize_text(h, false))
                        .collect::<Vec<_>>()
                        .join(" | ");
                    writeln!(out, "  {dim}  {hdr}{dim:#}")?;
                }
                for row in changes {
                    let (prefix, style) = match row.kind {
                        ChangeKind::Added => ("+", green),
                        ChangeKind::Removed => ("-", red),
                        ChangeKind::Modified => ("~", yellow),
                    };
                    let cols = row
                        .cells
                        .iter()
                        .map(|c| sanitize_text(c, false))
                        .collect::<Vec<_>>()
                        .join(" | ");
                    writeln!(out, "  {style}{prefix} {cols}{style:#}")?;
                }
            }
            SectionBody::TextDiff { unified } => {
                for line in sanitize_text(unified, true).lines() {
                    let style = if line.starts_with("@@") {
                        cyan
                    } else if line.starts_with('+') {
                        green
                    } else if line.starts_with('-') {
                        red
                    } else {
                        Style::new()
                    };
                    writeln!(out, "{style}{line}{style:#}")?;
                }
            }
            SectionBody::Note { text } => {
                writeln!(out, "  {}", sanitize_text(text, true))?;
            }
        }
    }

    Ok(())
}

fn fg(use_color: bool, color: AnsiColor) -> Style {
    if use_color {
        Style::new().fg_color(Some(Color::Ansi(color)))
    } else {
        Style::new()
    }
}
