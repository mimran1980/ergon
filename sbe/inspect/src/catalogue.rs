//! Every loaded schema, compiled to walk plans and indexed by template id.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use ergo_sbe::{SchemaSource, parse};

use crate::error::CatalogueError;
use crate::plan::{SchemaPlan, compile};
use crate::reading::SchemaRef;

/// Deepest directory level walked for `*.xml` files.
const MAX_DIR_DEPTH: usize = 16;

/// The loaded schemas.
///
/// Two schemas with the same id are both kept; a reading that cannot choose
/// between them is [`crate::Reading::Ambiguous`].
///
/// ```rust
/// # fn main() -> Result<(), ergo_sbe_inspect::CatalogueError> {
/// let xml = r#"<messageSchema package="demo" id="9" version="0">
///   <types><composite name="messageHeader">
///     <type name="blockLength" primitiveType="uint16"/>
///     <type name="templateId" primitiveType="uint16"/>
///     <type name="schemaId" primitiveType="uint16"/>
///     <type name="version" primitiveType="uint16"/>
///   </composite></types>
///   <message name="Ping" id="1"><field name="seq" id="1" type="uint32"/></message>
/// </messageSchema>"#;
/// let catalogue = ergo_sbe_inspect::Catalogue::builder().xml("demo", xml)?.build()?;
/// assert_eq!(catalogue.schemas().count(), 1);
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct Catalogue {
    pub(crate) schemas: Vec<SchemaPlan>,
    /// Template id to (schema index, message index), across every schema.
    pub(crate) by_template: HashMap<u16, Vec<(usize, usize)>>,
    skipped: Vec<Skipped>,
}

/// A file in a directory that was not loaded, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    /// The file.
    pub path: PathBuf,
    /// Why it was skipped.
    pub reason: String,
}

impl Catalogue {
    /// Start loading schemas.
    #[must_use]
    pub fn builder() -> CatalogueBuilder {
        CatalogueBuilder::default()
    }

    /// The loaded schemas, in load order.
    pub fn schemas(&self) -> impl Iterator<Item = &SchemaRef> {
        self.schemas.iter().map(|s| &s.schema)
    }

    /// Files under a directory that were skipped, with the reason.
    #[must_use]
    pub fn skipped(&self) -> &[Skipped] {
        &self.skipped
    }
}

/// Loads schemas into a [`Catalogue`].
#[derive(Debug, Default)]
pub struct CatalogueBuilder {
    schemas: Vec<SchemaPlan>,
    skipped: Vec<Skipped>,
}

impl CatalogueBuilder {
    /// Load a schema file, or every `*.xml` under a directory (walked in
    /// sorted order, at most 16 levels deep). In a directory, a file that is
    /// not an SBE schema is skipped and listed; a file named directly must load.
    ///
    /// # Errors
    ///
    /// [`CatalogueError::Io`] when `path` cannot be read;
    /// [`CatalogueError::Schema`] or [`CatalogueError::Unsupported`] when a
    /// file named directly does not load.
    pub fn path(mut self, path: impl AsRef<Path>) -> Result<Self, CatalogueError> {
        let path = path.as_ref();
        let meta = std::fs::metadata(path).map_err(|source| CatalogueError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if meta.is_dir() {
            let mut files = Vec::new();
            self.collect(path, 0, &mut files)?;
            for file in files {
                if let Err(e) = self.load_file(&file) {
                    self.skipped.push(Skipped {
                        path: file,
                        reason: e.to_string(),
                    });
                }
            }
        } else {
            self.load_file(path)?;
        }
        Ok(self)
    }

    /// Load a schema from inline XML; `name` appears in errors and output.
    ///
    /// # Errors
    ///
    /// [`CatalogueError::Schema`] or [`CatalogueError::Unsupported`].
    pub fn xml(mut self, name: &str, xml: &str) -> Result<Self, CatalogueError> {
        self.add_xml(name, xml)?;
        Ok(self)
    }

    /// [`Self::xml`] that keeps the builder when the schema does not load, so
    /// the caller can skip it and go on with the schemas loaded so far, each
    /// text parsed once.
    ///
    /// # Errors
    ///
    /// [`CatalogueError::Schema`] or [`CatalogueError::Unsupported`]; nothing
    /// was added.
    pub fn add_xml(&mut self, name: &str, xml: &str) -> Result<(), CatalogueError> {
        let ir = parse(SchemaSource::xml(xml)).map_err(|e| CatalogueError::Schema {
            name: name.to_string(),
            source: Box::new(e),
        })?;
        self.push(name, &ir)
    }

    /// Finish loading.
    ///
    /// # Errors
    ///
    /// [`CatalogueError::Empty`] when no schema was loaded.
    pub fn build(self) -> Result<Catalogue, CatalogueError> {
        if self.schemas.is_empty() {
            return Err(CatalogueError::Empty);
        }
        let mut by_template: HashMap<u16, Vec<(usize, usize)>> = HashMap::new();
        for (s, schema) in self.schemas.iter().enumerate() {
            for (m, message) in schema.messages.iter().enumerate() {
                by_template.entry(message.id).or_default().push((s, m));
            }
        }
        Ok(Catalogue {
            schemas: self.schemas,
            by_template,
            skipped: self.skipped,
        })
    }

    fn load_file(&mut self, path: &Path) -> Result<(), CatalogueError> {
        let name = path.display().to_string();
        let ir = parse(SchemaSource::file(path)).map_err(|e| CatalogueError::Schema {
            name: name.clone(),
            source: Box::new(e),
        })?;
        self.push(&name, &ir)
    }

    fn push(&mut self, name: &str, ir: &ergo_sbe::Ir) -> Result<(), CatalogueError> {
        let plan = compile(ir).map_err(|reason| CatalogueError::Unsupported {
            name: name.to_string(),
            reason,
        })?;
        self.schemas.push(plan);
        Ok(())
    }

    /// Every `*.xml` under `dir`, sorted; unreadable subdirectories are listed
    /// as skipped.
    fn collect(
        &mut self,
        dir: &Path,
        depth: usize,
        out: &mut Vec<PathBuf>,
    ) -> Result<(), CatalogueError> {
        let entries = std::fs::read_dir(dir).map_err(|source| CatalogueError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
        paths.sort();
        for path in paths {
            if path.is_dir() {
                if depth + 1 >= MAX_DIR_DEPTH {
                    self.skipped.push(Skipped {
                        path,
                        reason: format!("deeper than {MAX_DIR_DEPTH} levels"),
                    });
                } else if let Err(e) = self.collect(&path, depth + 1, out) {
                    self.skipped.push(Skipped {
                        path,
                        reason: e.to_string(),
                    });
                }
            } else if path
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("xml"))
            {
                out.push(path);
            }
        }
        Ok(())
    }
}
