//! Typed error for the core library.
//!
//! Callers (the Tauri backend, tests) can match on failure kinds. [`CoreError`]
//! implements [`std::error::Error`], and `.to_string()` gives the human-facing
//! message.

use std::fmt;

/// The result type returned across the core public API.
pub type Result<T> = std::result::Result<T, CoreError>;

/// A failure reading an overlay file.
#[derive(Debug)]
pub enum CoreError {
    /// An input file could not be read.
    Io(std::io::Error),
    /// An external overlay format (`GeoJSON`, KML, shapefile) failed to parse.
    Parse {
        format: &'static str,
        detail: String,
    },
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Parse { format, detail } => write!(f, "{format} parse error: {detail}"),
        }
    }
}

impl std::error::Error for CoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Parse { .. } => None,
        }
    }
}

impl From<std::io::Error> for CoreError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
