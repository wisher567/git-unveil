use std::borrow::Cow;

/// Strip ANSI escape sequences (CSI, OSC, DCS, SOS, PM, APC), C0/C1 control characters
/// (preserving `\n` and `\t` when multiline), Unicode bidi overrides, tag characters,
/// and invisible line/paragraph separators to prevent terminal and spoofing attacks.
#[must_use]
pub fn sanitize_text(input: &str, preserve_newlines: bool) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        // Strip ECMA-48 escape sequences starting with ESC (0x1B) with bounded scan length
        // so an unclosed ESC cannot hide legitimate diff lines.
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    let mut consumed = 0usize;
                    while consumed < 64 {
                        match chars.next() {
                            Some(c) if ('@'..='~').contains(&c) => break,
                            Some(_) => consumed += 1,
                            None => break,
                        }
                    }
                }
                Some(']' | 'P' | 'X' | '^' | '_') => {
                    chars.next();
                    let mut consumed = 0usize;
                    while consumed < 256 {
                        match chars.next() {
                            Some('\x07') | None => break,
                            Some('\x1b') if chars.peek() == Some(&'\\') => {
                                chars.next();
                                break;
                            }
                            Some(_) => consumed += 1,
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
            continue;
        }

        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                continue;
            }
            if preserve_newlines {
                out.push('\n');
            } else {
                out.push(' ');
            }
            continue;
        }

        if ch == '\n' {
            if preserve_newlines {
                out.push('\n');
            } else {
                out.push(' ');
            }
            continue;
        }

        if ch == '\t' {
            out.push('\t');
            continue;
        }

        if ch.is_control() || is_unsafe_invisible(ch) {
            continue;
        }

        out.push(ch);
    }

    out
}

#[must_use]
fn is_unsafe_invisible(ch: char) -> bool {
    matches!(
        ch,
        '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{200B}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{061C}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{FEFF}'
            | '\u{E0000}'..='\u{E007F}'
    )
}

/// Normalize floating-point values deterministically (`-0.0` -> `0`, `NaN` -> `NaN`).
#[must_use]
pub fn format_float(v: f64) -> String {
    if v.is_nan() {
        return "NaN".to_string();
    }
    if v.is_infinite() {
        return if v.is_sign_positive() {
            "Infinity".to_string()
        } else {
            "-Infinity".to_string()
        };
    }
    let normalized = if v == 0.0 { 0.0 } else { v };
    if normalized.fract() == 0.0 && normalized.abs() < 1e15 {
        format!("{}", normalized as i64)
    } else {
        format!("{normalized}")
    }
}

/// Escape untrusted text for safe inline placement in GitHub-Flavored Markdown tables/headings.
/// Escapes `&` and `\` first to prevent HTML-entity bidi decoding and backslash escape bypasses.
#[must_use]
pub fn escape_markdown_inline(input: &str) -> String {
    let clean = sanitize_text(input, false);
    let mut out = String::with_capacity(clean.len());
    for ch in clean.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\\' => out.push_str("\\\\"),
            '|' => out.push_str("\\|"),
            '`' => out.push_str("\\`"),
            '[' => out.push_str("\\["),
            ']' => out.push_str("\\]"),
            '*' => out.push_str("\\*"),
            '_' => out.push_str("\\_"),
            '~' => out.push_str("\\~"),
            '!' => out.push_str("\\!"),
            _ => out.push(ch),
        }
    }
    out
}

/// Safely format untrusted text as a CommonMark/GFM inline code span using a backtick fence
/// strictly longer than any contiguous backtick run inside the sanitized content.
#[must_use]
pub fn markdown_code_span(input: &str) -> String {
    let clean = sanitize_text(input, false);
    let mut max_run = 0usize;
    let mut current = 0usize;
    for ch in clean.chars() {
        if ch == '`' {
            current += 1;
            max_run = max_run.max(current);
        } else {
            current = 0;
        }
    }
    let fence = "`".repeat(max_run + 1);
    let needs_pad = clean.starts_with('`')
        || clean.ends_with('`')
        || (clean.starts_with(' ') && clean.ends_with(' ') && !clean.trim().is_empty());
    if needs_pad {
        format!("{fence} {clean} {fence}")
    } else {
        format!("{fence}{clean}{fence}")
    }
}

/// Wrap untrusted text inside a Markdown fenced code block using a fence longer than
/// any backtick run inside the content.
#[must_use]
pub fn markdown_fenced_block(lang: &str, content: &str) -> String {
    let clean = sanitize_text(content, true);
    let mut max_run = 0usize;
    let mut current = 0usize;
    for ch in clean.chars() {
        if ch == '`' {
            current += 1;
            max_run = max_run.max(current);
        } else {
            current = 0;
        }
    }
    let fence_len = (max_run + 1).max(3);
    let fence = "`".repeat(fence_len);
    if clean.ends_with('\n') {
        format!("{fence}{lang}\n{clean}{fence}\n")
    } else {
        format!("{fence}{lang}\n{clean}\n{fence}\n")
    }
}

/// Truncate a string cleanly on a UTF-8 char boundary.
#[must_use]
pub fn truncate_chars(input: &str, max_chars: usize) -> Cow<'_, str> {
    if input.chars().count() <= max_chars {
        Cow::Borrowed(input)
    } else {
        let mut s: String = input.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        Cow::Owned(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_ansi_dcs_and_bidi_injection() {
        let malicious = "\x1b[31mred\x1b[0m\x1bPtmux;\x1b\\\u{202E}\u{200B}evil\r\nline2\x00";
        assert_eq!(sanitize_text(malicious, true), "redevil\nline2");
        assert_eq!(sanitize_text(malicious, false), "redevil line2");
    }

    #[test]
    fn normalizes_negative_zero_and_special_floats() {
        assert_eq!(format_float(-0.0), "0");
        assert_eq!(format_float(42.0), "42");
        assert_eq!(format_float(3.25), "3.25");
        assert_eq!(format_float(f64::NAN), "NaN");
        assert_eq!(format_float(f64::INFINITY), "Infinity");
    }

    #[test]
    fn dynamic_markdown_fence_escapes_embedded_backticks() {
        let block = markdown_fenced_block("diff", "```injected\nhello");
        assert!(block.starts_with("````diff\n"));
        assert!(block.ends_with("\n````\n"));
    }

    #[test]
    fn escapes_markdown_backslash_and_html_entities() {
        let escaped = escape_markdown_inline(r"\[click](https://x)&&#x202E;<script>");
        assert!(escaped.contains("\\\\\\[click\\]"));
        assert!(escaped.contains("&amp;&amp;#x202E;&lt;script&gt;"));
    }

    #[test]
    fn code_span_handles_backticks_safely() {
        assert_eq!(markdown_code_span("a`b"), "``a`b``");
        assert_eq!(markdown_code_span("`lead`"), "`` `lead` ``");
    }
}
