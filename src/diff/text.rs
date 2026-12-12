use similar::{ChangeTag, TextDiff};

/// Compute a compact unified text diff between two canonical UTF-8 strings,
/// capping output lines to keep PR comments and terminal output readable.
#[must_use]
pub fn unified_text_diff(old: &str, new: &str, context_lines: usize, max_lines: usize) -> String {
    if old == new {
        return String::new();
    }

    let diff = TextDiff::from_lines(old, new);
    let mut out = String::new();
    let mut emitted = 0usize;
    let mut truncated = false;

    for group in diff.grouped_ops(context_lines) {
        // Reserve room for hunk header + at least 1 diff line
        if emitted + 1 >= max_lines {
            truncated = true;
            break;
        }
        if let (Some(first), Some(last)) = (group.first(), group.last()) {
            let old_start = first.old_range().start + 1;
            let old_len = last.old_range().end - first.old_range().start;
            let new_start = first.new_range().start + 1;
            let new_len = last.new_range().end - first.new_range().start;
            out.push_str(&format!(
                "@@ -{old_start},{old_len} +{new_start},{new_len} @@\n"
            ));
            emitted += 1;
        }

        for op in group {
            for change in diff.iter_changes(&op) {
                if emitted >= max_lines {
                    truncated = true;
                    break;
                }
                let sign = match change.tag() {
                    ChangeTag::Delete => '-',
                    ChangeTag::Insert => '+',
                    ChangeTag::Equal => ' ',
                };
                out.push(sign);
                out.push_str(change.value());
                if !change.value().ends_with('\n') {
                    out.push('\n');
                }
                emitted += 1;
            }
            if truncated {
                break;
            }
        }
    }

    if truncated {
        out.push_str("... [diff truncated]\n");
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_text_returns_empty_diff() {
        assert!(unified_text_diff("a\nb\n", "a\nb\n", 2, 100).is_empty());
    }

    #[test]
    fn produces_unified_hunks_with_changes() {
        let diff = unified_text_diff("line1\nold\nline3\n", "line1\nnew\nline3\n", 1, 100);
        assert!(diff.contains("-old"));
        assert!(diff.contains("+new"));
        assert!(diff.contains("@@"));
    }

    #[test]
    fn respects_max_lines_truncation() {
        let old: String = (0..50).map(|i| format!("a{i}\n")).collect();
        let new: String = (0..50).map(|i| format!("b{i}\n")).collect();
        let diff = unified_text_diff(&old, &new, 1, 10);
        assert!(diff.contains("[diff truncated]"));
    }
}
