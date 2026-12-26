//! Every loaded schema, compiled to walk plans and indexed by template id.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use ergo_sbe::{SchemaSource, parse};

use crate::directory;
use crate::error::CatalogueError;
use crate::lenient;
use crate::plan::{BlockPlan, SchemaPlan, compile};
use crate::reading::SchemaRef;
use crate::schema_xml;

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
    warnings: Vec<String>,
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

    /// One warning for each declaration skipped by lenient schema loading.
    #[must_use]
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }
}

/// Loads schemas into a [`Catalogue`].
#[derive(Debug, Default)]
pub struct CatalogueBuilder {
    schemas: Vec<SchemaPlan>,
    skipped: Vec<Skipped>,
    warnings: Vec<String>,
    lenient: bool,
    path_files: usize,
    path_bytes: u64,
    local_sources: Vec<PathBuf>,
    expansion_bytes: usize,
}

impl CatalogueBuilder {
    /// Enable recovery of compatible duplicates in self-contained schemas.
    #[must_use]
    pub const fn lenient(mut self, enabled: bool) -> Self {
        self.lenient = enabled;
        self
    }

    /// Load a local file or recursively scan a directory. File symlinks are
    /// followed to regular files. Local includes share the input, XML and
    /// expansion limits with their root. Count candidates and input bytes
    /// across all calls on this builder.
    ///
    /// # Errors
    ///
    /// The source cannot be read, a named file is invalid, or a limit is exceeded.
    pub fn bounded_path(mut self, path: impl AsRef<Path>) -> Result<Self, CatalogueError> {
        let path = path.as_ref();
        let meta = std::fs::metadata(path).map_err(|source| CatalogueError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let (scan_root, files) = if meta.is_dir() {
            let root = path.canonicalize().map_err(|source| CatalogueError::Io {
                path: path.to_path_buf(),
                source,
            })?;
            (Some(root), directory::candidates(path, true, None)?)
        } else {
            (None, vec![path.to_path_buf()])
        };
        self.path_files += files.len();
        if self.path_files > directory::MAX_SCHEMAS {
            return Err(CatalogueError::Unsupported {
                name: path.display().to_string(),
                reason: format!("{} schema candidate limit exceeded", directory::MAX_SCHEMAS),
            });
        }
        let mut room = directory::MAX_SCHEMA_BYTES - self.path_bytes;
        for file in files {
            match self.load_local(&file, &mut room, scan_root.as_deref()) {
                Ok(true) => self.local_sources.push(file),
                Ok(false) => {}
                Err(error)
                    if scan_root.is_some()
                        && !matches!(&error, CatalogueError::Unsupported { .. }) =>
                {
                    self.skipped.push(Skipped {
                        path: file,
                        reason: error.to_string(),
                    });
                }
                Err(error) => return Err(error),
            }
        }
        self.path_bytes = directory::MAX_SCHEMA_BYTES - room;
        Ok(self)
    }

    /// Paths that loaded successfully through [`Self::bounded_path`].
    #[must_use]
    pub fn local_sources(&self) -> &[PathBuf] {
        &self.local_sources
    }

    fn load_local(
        &mut self,
        path: &Path,
        remaining_bytes: &mut u64,
        scan_root: Option<&Path>,
    ) -> Result<bool, CatalogueError> {
        let resolved = path.canonicalize().map_err(|source| CatalogueError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let text = directory::read(&resolved, remaining_bytes, true)?;
        let name = path.display().to_string();
        let doc = schema_xml::document(&name, &text)?;
        let root = doc.root_element();
        if scan_root.is_some() && !root.has_tag_name("messageSchema") {
            return Ok(false);
        }
        let files = schema_xml::includes(&resolved, scan_root, &doc, remaining_bytes)?;
        if files.is_empty() {
            self.add_document(&name, &text, doc)?;
        } else {
            let mut seen = HashSet::new();
            let documents = files
                .values()
                .filter(|(path, _)| seen.insert(path.as_path()))
                .map(|(path, text)| schema_xml::document(&path.display().to_string(), text))
                .collect::<Result<Vec<_>, _>>()?;
            let imports: Vec<_> = documents
                .iter()
                .flat_map(|doc| {
                    let root = doc.root_element();
                    std::iter::once(root)
                        .filter(|node| node.has_tag_name("types"))
                        .chain(root.children().filter(move |node| {
                            !root.has_tag_name("types") && node.has_tag_name("types")
                        }))
                })
                .collect();
            let cost = schema_xml::preflight(&name, root, Some(&imports))?;
            self.check_expansion(&name, cost)?;
            let ir =
                parse(SchemaSource::local_xml(&resolved, &text, &files)).map_err(|source| {
                    CatalogueError::Schema {
                        name: name.clone(),
                        source: Box::new(source),
                    }
                })?;
            self.push(&name, &ir, &HashSet::new())?;
            self.expansion_bytes += cost;
        }
        Ok(true)
    }

    /// Scan for self-contained SBE schemas in path order within the directory,
    /// file and parse budgets. The optional basename pattern supports `*`
    /// and `?`; the default matches the `.xml` extension case-insensitively.
    /// Report loaded files and rejected candidates. XML with another root
    /// element is skipped quietly.
    ///
    /// # Errors
    ///
    /// A traversal limit failed or a candidate was rejected in strict mode.
    /// Lenient mode reports rejected candidates and continues up to the schema
    /// count limit. The builder retains files loaded so far.
    pub fn add_directory(
        &mut self,
        dir: impl AsRef<Path>,
        recursive: bool,
        pattern: Option<&str>,
        mut report: impl FnMut(&Path, Result<(), &CatalogueError>),
    ) -> Result<(), CatalogueError> {
        let dir = dir.as_ref();
        let files = directory::candidates(dir, recursive, pattern)?;
        let root = directory::Root::open(dir)?;
        let mut discovery_room = directory::MAX_DISCOVERY_BYTES;
        let mut schema_room = directory::MAX_SCHEMA_BYTES;
        let mut schema_count = 0;
        for file in files {
            let loaded = root.read(&file, &mut discovery_room).and_then(|text| {
                let name = file.display().to_string();
                let doc = schema_xml::document(&name, &text)?;
                if !doc.root_element().has_tag_name("messageSchema") {
                    return Ok(false);
                }
                schema_count += 1;
                if schema_count > directory::MAX_SCHEMAS {
                    return Err(CatalogueError::Unsupported {
                        name,
                        reason: format!(
                            "{} schema candidate limit exceeded (use --glob to narrow the scan)",
                            directory::MAX_SCHEMAS,
                        ),
                    });
                }
                let bytes = u64::try_from(text.len()).unwrap_or(u64::MAX);
                schema_room =
                    schema_room
                        .checked_sub(bytes)
                        .ok_or_else(|| CatalogueError::Unsupported {
                            name: name.clone(),
                            reason: "8 MiB total schema byte limit exceeded".into(),
                        })?;
                self.add_document(&name, &text, doc)?;
                Ok(true)
            });
            match loaded {
                Ok(true) => report(&file, Ok(())),
                Ok(false) => {}
                Err(error) if self.lenient => {
                    report(&file, Err(&error));
                    if schema_count > directory::MAX_SCHEMAS {
                        break;
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Load a schema file, or every `*.xml` under a directory (walked in
    /// sorted order, at most 16 levels deep, without the `..*` entries of a
    /// Kubernetes volume). In a directory, a file that is not an SBE schema is
    /// skipped and listed; a file named directly must load.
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
                let loaded = if self.lenient {
                    self.load_bounded_file(&file)
                } else {
                    self.load_file(&file)
                };
                if let Err(e) = loaded {
                    self.skipped.push(Skipped {
                        path: file,
                        reason: e.to_string(),
                    });
                }
            }
        } else {
            let loaded = self.load_file(path);
            if self.lenient && loaded.is_err() {
                self.load_bounded_file(path)?;
            } else {
                loaded?;
            }
        }
        Ok(self)
    }

    /// Load a schema from inline XML; `name` appears in errors and output.
    ///
    /// # Errors
    ///
    /// [`CatalogueError::Schema`] or [`CatalogueError::Unsupported`]; under
    /// [`Self::lenient`] also [`CatalogueError::Xml`], for text that is not XML.
    pub fn xml(mut self, name: &str, xml: &str) -> Result<Self, CatalogueError> {
        self.add_xml(name, xml)?;
        Ok(self)
    }

    /// [`Self::xml`] that keeps the builder when the schema does not load, so
    /// the caller can skip it and go on with the schemas loaded so far.
    ///
    /// # Errors
    ///
    /// Those of [`Self::xml`]; nothing was added.
    pub fn add_xml(&mut self, name: &str, xml: &str) -> Result<(), CatalogueError> {
        let loaded = self.add_plan(name, xml, &HashSet::new());
        if self.lenient && loaded.is_err() {
            self.add_bounded_xml(name, xml)
        } else {
            loaded
        }
    }

    /// Add an inline schema with file size, XML node and type expansion
    /// limits. The schema must be self-contained.
    ///
    /// # Errors
    ///
    /// The size or expansion limit was exceeded or the schema was rejected.
    pub fn add_bounded_xml(&mut self, name: &str, xml: &str) -> Result<(), CatalogueError> {
        if u64::try_from(xml.len()).unwrap_or(u64::MAX) > directory::MAX_FILE_BYTES {
            return Err(CatalogueError::Unsupported {
                name: name.to_owned(),
                reason: "4 MiB per-file byte limit exceeded".into(),
            });
        }
        let doc = schema_xml::document(name, xml)?;
        self.add_document(name, xml, doc)
    }

    /// Drain the warnings from schemas loaded so far.
    pub fn take_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.warnings)
    }

    fn add_document(
        &mut self,
        name: &str,
        xml: &str,
        doc: roxmltree::Document<'_>,
    ) -> Result<(), CatalogueError> {
        let root = doc.root_element();
        let cost = schema_xml::preflight(name, root, None)?;
        self.check_expansion(name, cost)?;
        let strict_error = match self.add_plan(name, xml, &HashSet::new()) {
            Err(error) if self.lenient && root.has_tag_name("messageSchema") => error,
            result => {
                if result.is_ok() {
                    self.expansion_bytes += cost;
                }
                return result;
            }
        };
        let recovered =
            lenient::recover(root, xml).map_err(|reason| CatalogueError::Unsupported {
                name: name.to_owned(),
                reason,
            })?;
        if recovered.warnings.is_empty() {
            return Err(strict_error);
        }
        drop(strict_error);
        drop(doc);
        self.add_plan(name, &recovered.xml, &recovered.hidden)?;
        self.expansion_bytes += cost;
        self.warnings.extend(
            recovered
                .warnings
                .into_iter()
                .map(|why| format!("{name}: {why}")),
        );
        Ok(())
    }

    fn check_expansion(&self, name: &str, cost: usize) -> Result<(), CatalogueError> {
        if self.expansion_bytes + cost > 32 << 20 {
            return Err(CatalogueError::Unsupported {
                name: name.to_owned(),
                reason: "32 MiB total schema expansion limit exceeded".into(),
            });
        }
        Ok(())
    }

    fn add_plan(
        &mut self,
        name: &str,
        xml: &str,
        hidden: &HashSet<String>,
    ) -> Result<(), CatalogueError> {
        let ir = parse(SchemaSource::xml(xml)).map_err(|e| CatalogueError::Schema {
            name: name.to_string(),
            source: Box::new(e),
        })?;
        self.push(name, &ir, hidden)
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
            warnings: self.warnings,
        })
    }

    fn load_file(&mut self, path: &Path) -> Result<(), CatalogueError> {
        let name = path.display().to_string();
        let ir = parse(SchemaSource::file(path)).map_err(|e| CatalogueError::Schema {
            name: name.clone(),
            source: Box::new(e),
        })?;
        self.push(&name, &ir, &HashSet::new())
    }

    fn load_bounded_file(&mut self, path: &Path) -> Result<(), CatalogueError> {
        let xml = directory::read(path, &mut { directory::MAX_FILE_BYTES }, false)?;
        self.add_bounded_xml(&path.display().to_string(), &xml)
    }

    fn push(
        &mut self,
        name: &str,
        ir: &ergo_sbe::Ir,
        hidden: &HashSet<String>,
    ) -> Result<(), CatalogueError> {
        let mut plan = compile(ir).map_err(|reason| CatalogueError::Unsupported {
            name: name.to_string(),
            reason,
        })?;
        if !hidden.is_empty() {
            for message in &mut plan.messages {
                omit_fields(&mut message.body, hidden);
            }
        }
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
        let mut paths: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .filter(|e| !directory::is_volume_copy(&e.file_name()))
            .map(|e| e.path())
            .collect();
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

fn omit_fields(block: &mut BlockPlan, hidden: &HashSet<String>) {
    block.fields.retain(|field| !hidden.contains(&field.name));
    for group in &mut block.groups {
        omit_fields(&mut group.body, hidden);
    }
}
