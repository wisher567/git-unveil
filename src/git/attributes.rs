use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use tempfile::NamedTempFile;

use crate::error::UnveilError;
use crate::traits::FormatRegistry;

pub const START_MARKER: &str = "# >>> git-unveil managed block >>>";
pub const END_MARKER: &str = "# <<< git-unveil managed block <<<";

/// Render the `.gitattributes` block covering all compiled binary formats.
/// Uses `-text -merge diff=unveil` so `core.autocrlf` never corrupts binary blobs.
#[must_use]
pub fn render_managed_block(registry: &FormatRegistry) -> String {
    let mut lines = Vec::new();
    lines.push(START_MARKER.to_string());
    for fmt in registry.supported_formats() {
        for ext in fmt.extensions() {
            lines.push(format!("*.{ext} -text -merge diff=unveil"));
        }
    }
    lines.push(END_MARKER.to_string());
    lines.join("\n")
}

/// Insert or replace the managed block idempotently, rejecting symlinks and creating
/// a `.bak` backup before first edit.
pub fn upsert_managed_block(path: &Path, block: &str) -> Result<Option<PathBuf>, UnveilError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    reject_if_symlink(path)?;

    let existing = if path.exists() {
        fs::read_to_string(path)?
    } else {
        String::new()
    };

    let backup_path = if path.exists() && !existing.contains(START_MARKER) {
        let bak = PathBuf::from(format!("{}.bak", path.display()));
        reject_if_symlink(&bak)?;
        if !bak.exists() {
            fs::copy(path, &bak)?;
            Some(bak)
        } else {
            None
        }
    } else {
        None
    };

    if existing.contains(START_MARKER) && !existing.contains(END_MARKER) {
        return Err(UnveilError::Config(format!(
            "found unclosed `{START_MARKER}` without `{END_MARKER}` in {}",
            path.display()
        )));
    }

    let updated = replace_or_append_block(&existing, block);
    atomic_write(path, updated.as_bytes())?;
    Ok(backup_path)
}

/// Remove the managed block if present. Returns `true` if a block was removed.
pub fn remove_managed_block(path: &Path) -> Result<bool, UnveilError> {
    if !path.exists() {
        return Ok(false);
    }
    reject_if_symlink(path)?;
    let existing = fs::read_to_string(path)?;
    let Some(stripped) = strip_block(&existing) else {
        return Ok(false);
    };
    atomic_write(path, stripped.as_bytes())?;
    Ok(true)
}

#[must_use]
pub fn replace_or_append_block(existing: &str, block: &str) -> String {
    let base = strip_block(existing).unwrap_or_else(|| existing.to_string());
    let trimmed = base.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        format!("{block}\n")
    } else {
        format!("{trimmed}\n\n{block}\n")
    }
}

#[must_use]
fn strip_block(content: &str) -> Option<String> {
    let start = content.find(START_MARKER)?;
    let end_marker_start = content[start..].find(END_MARKER)? + start;
    let end = end_marker_start + END_MARKER.len();

    let before = content[..start].trim_end_matches(['\r', '\n']);
    let after = content[end..].trim_start_matches(['\r', '\n']);

    let out = match (before.is_empty(), after.is_empty()) {
        (true, true) => String::new(),
        (false, true) => format!("{before}\n"),
        (true, false) => {
            if after.ends_with('\n') {
                after.to_string()
            } else {
                format!("{after}\n")
            }
        }
        (false, false) => format!("{before}\n\n{after}"),
    };
    Some(out)
}

fn reject_if_symlink(path: &Path) -> Result<(), UnveilError> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(UnveilError::Config(format!(
                "refusing to modify symlinked path: {}",
                path.display()
            )));
        }
    }
    Ok(())
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), UnveilError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut tmp = NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| UnveilError::Io(e.error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upsert_and_remove_are_idempotent() {
        let block = format!("{START_MARKER}\n*.xlsx -text -merge diff=unveil\n{END_MARKER}");
        let initial = "*.png binary\n";
        let once = replace_or_append_block(initial, &block);
        let twice = replace_or_append_block(&once, &block);
        assert_eq!(once, twice);
        assert!(once.contains("*.png binary"));
        assert!(once.contains("*.xlsx -text -merge diff=unveil"));

        let stripped = strip_block(&twice).expect("block should be found");
        assert_eq!(stripped, "*.png binary\n");
    }
}
