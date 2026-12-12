use serde::Serialize;
use thiserror::Error;

/// Structured library error for `git-unveil`.
#[derive(Debug, Error)]
pub enum UnveilError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("unsupported or unrecognized binary format")]
    UnsupportedFormat,

    #[error("encrypted file cannot be unpacked: {detail}")]
    Encrypted { detail: String },

    #[error("malformed or corrupt file ({format}): {detail}")]
    Corrupt {
        format: &'static str,
        detail: String,
    },

    #[error("resource limit exceeded ({limit}): {detail}")]
    LimitExceeded { limit: &'static str, detail: String },

    #[error("parser panicked while reading {format}: {detail}")]
    ParserPanic {
        format: &'static str,
        detail: String,
    },

    #[error("git operation failed: {0}")]
    Git(String),

    #[error("invalid configuration: {0}")]
    Config(String),
}

/// Non-fatal diagnostic note emitted alongside extracted models or diffs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiagnosticWarning {
    pub code: String,
    pub message: String,
}

impl DiagnosticWarning {
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}
