use std::path::Path;

use crate::error::UnveilError;
use crate::git::run_git;

/// Build a cross-platform `textconv` command string safe for Git's `sh -c` / `sh.exe -c`.
/// Uses POSIX single-quote escaping (preventing `$()`, backtick, and `"` shell expansion)
/// and a trailing `--` so filenames starting with `-` cannot be parsed as CLI flags.
pub fn build_textconv_command() -> Result<String, UnveilError> {
    let exe = std::env::current_exe().map_err(|e| {
        UnveilError::Config(format!(
            "failed to determine git-unveil executable path: {e}"
        ))
    })?;
    let normalized = normalize_git_path(&exe);
    let quoted = posix_single_quote(&normalized);
    Ok(format!("{quoted} textconv --schema=1 --"))
}

/// Normalize executable paths for Git's shell invocation (`sh.exe -c` on Windows).
#[must_use]
pub fn normalize_git_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    {
        if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
            format!("//{}", unc.replace('\\', "/"))
        } else {
            let trimmed = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
            trimmed.replace('\\', "/")
        }
    }
    #[cfg(not(windows))]
    {
        raw.into_owned()
    }
}

/// Escape an arbitrary string as a single POSIX shell argument using single quotes.
#[must_use]
pub fn posix_single_quote(value: &str) -> String {
    let escaped = value.replace('\'', r"'\''");
    format!("'{escaped}'")
}

pub fn set_git_config(global: bool, key: &str, value: &str) -> Result<(), UnveilError> {
    if global {
        run_git(&["config", "--global", key, value])?;
    } else {
        run_git(&["config", "--local", key, value])?;
    }
    Ok(())
}

pub fn unset_git_config_if_present(global: bool, key: &str) -> Result<(), UnveilError> {
    let scope_flag = if global { "--global" } else { "--local" };
    let output = std::process::Command::new("git")
        .args(["config", scope_flag, "--unset", key])
        .output()
        .map_err(|e| UnveilError::Git(format!("failed to execute git config --unset: {e}")))?;
    // Exit code 5 means "key was not set" — treat that as idempotent success; propagate all other failures
    if output.status.success() || output.status.code() == Some(5) {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(UnveilError::Git(format!(
        "git config {scope_flag} --unset {key} failed ({}): {stderr}",
        output.status
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_quotes_neutralize_shell_metacharacters() {
        let q = posix_single_quote("/tmp/$(id)/it's/git-unveil");
        assert_eq!(q, r"'/tmp/$(id)/it'\''s/git-unveil'");
    }

    #[cfg(windows)]
    #[test]
    fn normalizes_windows_verbatim_and_unc_paths() {
        let p = Path::new(r"\\?\C:\Users\Dev\git-unveil.exe");
        assert_eq!(normalize_git_path(p), "C:/Users/Dev/git-unveil.exe");

        let unc = Path::new(r"\\?\UNC\server\share\git-unveil.exe");
        assert_eq!(normalize_git_path(unc), "//server/share/git-unveil.exe");
    }
}
