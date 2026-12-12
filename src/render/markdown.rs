use std::io::Write;

use crate::diff::report::{ChangeKind, DiffReport, SectionBody};
use crate::error::UnveilError;
use crate::sanitize::{
    escape_markdown_inline, markdown_code_span, markdown_fenced_block, truncate_chars,
};

pub fn render(
    report: &DiffReport,
    max_chars: usize,
    out: &mut dyn Write,
) -> Result<(), UnveilError> {
    let mut buf = String::new();
    let fmt_badge = report
        .format
        .map_or_else(|| "binary".to_string(), |f| f.as_str().to_string());

    buf.push_str(&format!(
        "### {} {} → {}\n\n",
        markdown_code_span(&fmt_badge),
        markdown_code_span(&report.old_label),
        markdown_code_span(&report.new_label),
    ));
    buf.push_str(&format!(
        "**Status:** {} — {}\n\n",
        markdown_code_span(&format!("{:?}", report.status)),
        escape_markdown_inline(&report.summary)
    ));

    for warning in &report.warnings {
        buf.push_str(&format!(
            "> **Warning ({}):** {}\n\n",
            markdown_code_span(&warning.code),
            escape_markdown_inline(&warning.message)
        ));
    }

    const TRUNCATION_NOTICE: &str =
        "\n> _Additional sections omitted to stay within GitHub PR comment size budget._\n";

    for section in &report.sections {
        let section_md = render_section(section);
        // Enforce budget at clean section boundaries so <details> and code fences never break
        if buf.len() + section_md.len() + TRUNCATION_NOTICE.len() > max_chars {
            buf.push_str(TRUNCATION_NOTICE);
            break;
        }
        buf.push_str(&section_md);
    }

    out.write_all(buf.as_bytes())?;
    Ok(())
}

fn render_section(section: &crate::diff::report::DiffSection) -> String {
    let mut s = String::new();
    s.push_str(&format!(
        "<details>\n<summary><strong>{}</strong> — {}</summary>\n\n",
        escape_markdown_inline(&section.title),
        escape_markdown_inline(&section.summary),
    ));

    match &section.body {
        SectionBody::KeyValues { changes } => {
            s.push_str("| Change | Key | Old | New |\n| :---: | :--- | :--- | :--- |\n");
            for kv in changes {
                let sym = change_symbol(kv.kind);
                let old_val = kv
                    .old
                    .as_deref()
                    .map(|v| escape_markdown_inline(&truncate_chars(v, 120)))
                    .unwrap_or_default();
                let new_val = kv
                    .new
                    .as_deref()
                    .map(|v| escape_markdown_inline(&truncate_chars(v, 120)))
                    .unwrap_or_default();
                s.push_str(&format!(
                    "| {sym} | {} | {old_val} | {new_val} |\n",
                    markdown_code_span(&truncate_chars(&kv.key, 80)),
                ));
            }
            s.push('\n');
        }
        SectionBody::Table { headers, changes } => {
            s.push_str("| Δ |");
            for h in headers {
                s.push_str(&format!(
                    " {} |",
                    escape_markdown_inline(&truncate_chars(h, 60))
                ));
            }
            s.push_str("\n| :---: |");
            for _ in headers {
                s.push_str(" :--- |");
            }
            s.push('\n');

            for row in changes {
                s.push_str(&format!("| {} |", change_symbol(row.kind)));
                for cell in &row.cells {
                    let truncated = truncate_chars(cell, 100);
                    s.push_str(&format!(" {} |", escape_markdown_inline(&truncated)));
                }
                s.push('\n');
            }
            s.push('\n');
        }
        SectionBody::TextDiff { unified } => {
            s.push_str(&markdown_fenced_block("diff", unified));
            s.push('\n');
        }
        SectionBody::Note { text } => {
            s.push_str(&format!("{}\n\n", escape_markdown_inline(text)));
        }
    }

    s.push_str("</details>\n\n");
    s
}

fn change_symbol(kind: ChangeKind) -> &'static str {
    match kind {
        ChangeKind::Added => "`+`",
        ChangeKind::Removed => "`-`",
        ChangeKind::Modified => "`~`",
    }
}
