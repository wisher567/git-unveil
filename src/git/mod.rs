pub mod attributes;
pub mod config;

use std::path::PathBuf;
use std::process::Command;

use crate::error::UnveilError;
use crate::traits::FormatRegistry;

/// Scope for `git-unveil install` / `uninstall`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallScope {
    LocalRepo,
    LocalPrivate,
    Global,
}

/// Wire Git config (`diff.unveil.textconv`, `cachetextconv = true`) and attributes file.
pub fn run_install(
    registry: &FormatRegistry,
    scope: InstallScope,
    dry_run: bool,
) -> Result<String, UnveilError> {
    let exe_cmd = config::build_textconv_command()?;
    let attr_path = resolve_attributes_path(scope)?;
    let block = attributes::render_managed_block(registry);

    if dry_run {
        return Ok(format!(
            "[dry-run] Would set git config ({scope:?}):\n  diff.unveil.textconv = {exe_cmd}\n  diff.unveil.cachetextconv = true\n[dry-run] Would update attributes file: {}\n\n{block}",
            attr_path.display()
        ));
    }

    let backup = attributes::upsert_managed_block(&attr_path, &block)?;

    let is_global = scope == InstallScope::Global;
    config::set_git_config(is_global, "diff.unveil.textconv", &exe_cmd)?;
    config::set_git_config(is_global, "diff.unveil.cachetextconv", "true")?;

    if is_global {
        let normalized = config::normalize_git_path(&attr_path);
        config::set_git_config(true, "core.attributesfile", &normalized)?;
    }

    let backup_msg = backup
        .map(|p| format!(" (backup saved to {})", p.display()))
        .unwrap_or_default();

    Ok(format!(
        "Installed git-unveil ({scope:?}):\n  textconv: {exe_cmd}\n  attributes: {}{backup_msg}",
        attr_path.display()
    ))
}

/// Remove `git-unveil` managed sections from Git config and attributes file.
pub fn run_uninstall(scope: InstallScope) -> Result<String, UnveilError> {
    let is_global = scope == InstallScope::Global;
    config::unset_git_config_if_present(is_global, "diff.unveil.textconv")?;
    config::unset_git_config_if_present(is_global, "diff.unveil.cachetextconv")?;

    let attr_path = resolve_attributes_path(scope)?;
    let removed = attributes::remove_managed_block(&attr_path)?;

    if removed {
        Ok(format!(
            "Uninstalled git-unveil ({scope:?}) and removed managed block from {}",
            attr_path.display()
        ))
    } else {
        Ok(format!(
            "Uninstalled git-unveil git config ({scope:?}); no managed block found in {}",
            attr_path.display()
        ))
    }
}

/// Diagnose active Git setup and compiled codecs.
pub fn run_doctor(registry: &FormatRegistry) -> Result<String, UnveilError> {
    let mut lines = Vec::new();
    let git_ver = run_git(&["--version"]).unwrap_or_else(|_| "git not found".to_string());
    lines.push(format!("git: {}", git_ver.trim()));

    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "unknown".to_string());
    lines.push(format!("binary: {exe}"));

    let textconv = run_git(&["config", "--get", "diff.unveil.textconv"])
        .unwrap_or_else(|_| "(not configured)".to_string());
    let cache = run_git(&["config", "--get", "diff.unveil.cachetextconv"])
        .unwrap_or_else(|_| "(not configured)".to_string());
    lines.push(format!("diff.unveil.textconv: {}", textconv.trim()));
    lines.push(format!("diff.unveil.cachetextconv: {}", cache.trim()));

    let sample_attr = run_git(&["check-attr", "diff", "--", "sample.xlsx"])
        .unwrap_or_else(|_| "(outside git repository)".to_string());
    lines.push(format!("check-attr sample.xlsx: {}", sample_attr.trim()));

    let formats = registry
        .supported_formats()
        .into_iter()
        .map(|f| f.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    lines.push(format!("compiled formats: {formats}"));

    Ok(lines.join("\n"))
}

pub(crate) fn run_git(args: &[&str]) -> Result<String, UnveilError> {
    let output = Command::new("git")
        .args(args)
        .output()
        .map_err(|e| UnveilError::Git(format!("failed to execute git {}: {e}", args.join(" "))))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(UnveilError::Git(format!(
            "git {} exited with {}: {stderr}",
            args.join(" "),
            output.status
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

fn resolve_attributes_path(scope: InstallScope) -> Result<PathBuf, UnveilError> {
    match scope {
        InstallScope::LocalRepo => {
            let root = run_git(&["rev-parse", "--show-toplevel"])?;
            Ok(PathBuf::from(root.trim()).join(".gitattributes"))
        }
        InstallScope::LocalPrivate => {
            let attr = run_git(&["rev-parse", "--git-path", "info/attributes"])?;
            Ok(PathBuf::from(attr.trim()))
        }
        InstallScope::Global => {
            if let Ok(existing) = run_git(&[
                "config",
                "--global",
                "--path",
                "--get",
                "core.attributesfile",
            ]) {
                let trimmed = existing.trim();
                if !trimmed.is_empty() {
                    return Ok(PathBuf::from(trimmed));
                }
            }
            let home = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .ok_or_else(|| {
                    UnveilError::Config("could not resolve home directory".to_string())
                })?;
            Ok(PathBuf::from(home)
                .join(".config")
                .join("git")
                .join("attributes"))
        }
    }
}
