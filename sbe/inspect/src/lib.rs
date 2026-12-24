//! Decode SBE bytes at run time, with no compile step.
//!
//! Load any number of schemas into a [`Catalogue`]; give an [`Inspector`]
//! bytes; get back a [`Reading`]: which message of which schema the bytes
//! most likely hold, how sure that is ([`MatchClass`] and the [`Evidence`]),
//! and every candidate when it cannot choose. Text, zero padding and unknown
//! bytes are readings too, so [`Inspector::inspect`] never fails.
//!
//! The walker interprets ergo-sbe's token IR ([`ergo_sbe::Ir`]); it adds no
//! generated code and no decoder lane.
//!
//! # Features
//!
//! | Feature | Default | Adds |
//! |---|---|---|
//! | `cli` | yes | the `sbe-inspect` pipe filter binary; library users set `default-features = false` |
//! | `http` | no | schemas from HTTPS URLs (`CatalogueBuilder::url`), with the platform's TLS and certificate store (OpenSSL headers on Linux) |
//!
//! The [`filter`] module is the binary's own logic over any reader and writer.
//!
//! # Example
//!
//! ```rust
//! # fn main() -> Result<(), ergo_sbe_inspect::CatalogueError> {
//! use ergo_sbe_inspect::{Catalogue, Inspector, Reading};
//!
//! let xml = r#"<messageSchema package="demo" id="9" version="0">
//!   <types><composite name="messageHeader">
//!     <type name="blockLength" primitiveType="uint16"/>
//!     <type name="templateId" primitiveType="uint16"/>
//!     <type name="schemaId" primitiveType="uint16"/>
//!     <type name="version" primitiveType="uint16"/>
//!   </composite></types>
//!   <message name="Ping" id="1"><field name="seq" id="1" type="uint32"/></message>
//! </messageSchema>"#;
//! let catalogue = Catalogue::builder().xml("demo", xml)?.build()?;
//! let mut inspector = Inspector::new(&catalogue);
//! // Header (blockLength 4, template 1, schema 9, version 0), then seq = 7.
//! let bytes = [4, 0, 1, 0, 9, 0, 0, 0, 7, 0, 0, 0];
//! let reading = inspector.inspect(&bytes);
//! assert!(matches!(reading, Reading::Message(_)));
//! assert_eq!(reading.compact().to_string(), "Exact Ping { seq: 7 }");
//! # Ok(())
//! # }
//! ```

mod catalogue;
mod detect;
mod directory;
mod error;
#[cfg(feature = "http")]
mod fetch;
pub mod filter;
mod framing;
mod inspector;
mod lenient;
mod plan;
mod reading;
mod render;
mod schema_xml;
mod walk;

pub use catalogue::{Catalogue, CatalogueBuilder, Skipped};
pub use error::CatalogueError;
#[cfg(feature = "http")]
pub use fetch::{Fetch, FetchError};
pub use inspector::Inspector;
pub use reading::{
    Ambiguous, Data, ENTRIES_PER_UNIT, Evidence, EvidenceKind, Field, FieldSchema, Framed, Framing,
    Group, HardRule, Header, LengthPrefix, Limit, Limits, MatchClass, Message, PrefixWidth,
    Reading, Record, SchemaRef, Stop, Truncation, Unknown, Value, Work,
};
pub use render::{Compact, Json, Pretty, PrettyWith};
