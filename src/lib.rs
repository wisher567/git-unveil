pub mod cli;
pub mod diff;
pub mod error;
pub mod formats;
pub mod git;
pub mod limits;
pub mod probe;
pub mod render;
pub mod sanitize;
pub mod traits;

pub use error::{DiagnosticWarning, UnveilError};
pub use formats::default_registry;
pub use limits::ExtractLimits;
pub use traits::{DiffOptions, FormatId, FormatRegistry};
