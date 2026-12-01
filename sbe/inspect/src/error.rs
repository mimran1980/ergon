//! Errors, which occur only while loading schemas.

use std::path::PathBuf;

/// Why a schema could not be loaded into a [`crate::Catalogue`].
///
/// Each variant names the file (or the name given to inline XML) and the
/// reason. Inside a directory, a file that fails is skipped and listed
/// ([`crate::Catalogue::skipped`]), never fatal; a file named directly fails
/// the build.
#[derive(Debug, thiserror::Error)]
pub enum CatalogueError {
    /// A file or directory could not be read.
    #[error("cannot read {}: {source}", path.display())]
    Io {
        /// The path.
        path: PathBuf,
        /// The I/O error.
        source: std::io::Error,
    },
    /// ergo-sbe rejected the schema.
    #[error("{name} is not a valid SBE schema: {source}")]
    Schema {
        /// The file, or the name given to inline XML.
        name: String,
        /// The parser's error.
        source: Box<ergo_sbe::ParseError>,
    },
    /// The schema parsed, but its shape is beyond what the inspector walks
    /// (for example, deeper nesting than it allows).
    #[error("{name} cannot be inspected: {reason}")]
    Unsupported {
        /// The file, or the name given to inline XML.
        name: String,
        /// Why.
        reason: String,
    },
    /// No schema was loaded.
    #[error("no SBE schema was loaded")]
    Empty,
    /// A schema URL could not be fetched (`http` feature).
    #[cfg(feature = "http")]
    #[error("cannot fetch {url}: {source}")]
    Fetch {
        /// The URL.
        url: String,
        /// Why.
        source: crate::FetchError,
    },
}
