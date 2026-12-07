//! The Aeron schemas the tool carries, so the Archive's and Cluster's own
//! messages show by name with no `--schema` and no JDK.
//!
//! The files in `schemas/` are Aeron's (Apache-2.0,
//! <https://github.com/aeron-io/aeron>), copied unchanged: the Cluster
//! schemas of Aeron 1.54.3 and the Archive schema of the same release, as
//! `rusteron-archive` bundles it. A test compares each with its source.

use ergo_sbe_inspect::{Catalogue, CatalogueError};

const SOURCES: [(&str, &str); 3] = [
    (
        "aeron-archive-codecs.xml",
        include_str!("../schemas/aeron-archive-codecs.xml"),
    ),
    (
        "aeron-cluster-codecs.xml",
        include_str!("../schemas/aeron-cluster-codecs.xml"),
    ),
    (
        "aeron-cluster-mark-codecs.xml",
        include_str!("../schemas/aeron-cluster-mark-codecs.xml"),
    ),
];

/// The built-in schemas, parsed: load once at start.
///
/// # Errors
///
/// [`CatalogueError`] when a carried schema does not parse.
pub fn catalogue() -> Result<Catalogue, CatalogueError> {
    SOURCES
        .iter()
        .try_fold(Catalogue::builder(), |builder, (name, xml)| {
            builder.xml(name, xml)
        })?
        .build()
}
