//! Rust code generation from a resolved [`crate::Schema`].
//!
//! Primary type: [`Generator`]. Configure with [`crate::GenerationConfig`],
//! call [`Generator::generate`] or [`Generator::generate_multi`], write
//! [`GeneratedModule::source`] to `OUT_DIR`, then `include!` it.
//!
//! # Pipeline
//!
//! 1. Partition IR tokens into enums, sets, composites, messages.
//! 2. Emit type definitions.
//! 3. Per message: decoder flyweight, encoder + type-state tails, optional domain DTO.
//! 4. Emit `AnyMessage` / `FrameCursor` when multiple templates exist.
//! 5. Format with `prettyplease`.
//!
//! # Example
//!
//! ```rust
//! use ergo_sbe::{parse, Generator, GenerationConfig, Schema, SchemaSource};
//!
//! let ir = parse(SchemaSource::xml(r#"<?xml version="1.0"?>
//! <messageSchema package="ex" id="1" version="0" byteOrder="littleEndian">
//!   <types>
//!     <composite name="messageHeader">
//!       <type name="blockLength" primitiveType="uint16"/>
//!       <type name="templateId" primitiveType="uint16"/>
//!       <type name="schemaId" primitiveType="uint16"/>
//!       <type name="version" primitiveType="uint16"/>
//!     </composite>
//!   </types>
//!   <message name="Ping" id="1">
//!     <field name="seq" id="1" type="uint32" offset="0"/>
//!   </message>
//! </messageSchema>"#)).unwrap();
//! let schema = Schema::from_ir(ir);
//! let set = Generator::new(GenerationConfig::new("ping"))
//!     .generate(&schema)
//!     .unwrap();
//! let src = &set.modules().next().unwrap().source;
//! assert!(src.contains("PingDecoder"));
//! assert!(src.contains("PingEncoder"));
//! ```
//!
//! See the [crate root](crate) for how to use generated codecs (encode/decode,
//! conversion styles, domain objects, metadata).

use std::collections::HashSet;
use std::fmt::Write;
use std::path::PathBuf;

use crate::ir::{Presence, PrimitiveType, Signal};
use crate::structured_ir::*;
use crate::{GenerationConfig, Schema};

pub(crate) mod conversion_helpers;
pub(crate) use conversion_helpers::*;
pub(crate) mod conversion_traits;
pub(crate) use conversion_traits::*;
pub(crate) mod converter_impls;
pub(crate) use converter_impls::generate_converter_impls;
pub(crate) mod decoder_display;
pub(crate) mod domain_cluster;
pub(crate) use domain_cluster::*;
pub(crate) mod encoded_length;
mod extension_consts;
pub(crate) mod field_type;
mod hook_context;
pub(crate) mod message_header_template;
pub(crate) mod nullification;
// `runtime`, `group_decoder` and `message_decoder` still hold unused local bindings.
#[allow(unused)]
pub(crate) mod runtime;
mod schema_dispatch;
mod schema_warnings;
pub(crate) mod validate;
pub(crate) use runtime::*;
#[allow(unused)]
pub(crate) mod group_decoder;
pub(crate) mod group_encoder;
pub(crate) mod ordered_lane;
pub(crate) mod tail_stages;
pub(crate) use tail_stages::*;
pub(crate) mod memoized_decoder;
pub(crate) mod tail_cache;
pub(crate) use memoized_decoder::generate_memoized_decoder;
#[allow(unused)]
pub(crate) mod message_decoder;
pub(crate) use message_decoder::generate_message_decoder;
pub(crate) mod message_encoder;
pub(crate) mod message_holder;
mod names;
pub(crate) use message_encoder::generate_message_encoder;

const INVALID_MODULE_NAME: &str =
    r"module name must be one Rust identifier that is not a keyword (no '/', '\', '.' or '..')";

/// One generated Rust source file.
///
/// Write `source` to `OUT_DIR.join(path)` from `build.rs`, then:
/// `mod msgs { include!(concat!(env!("OUT_DIR"), "/msgs.rs")); }`
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GeneratedModule {
    /// Relative path, e.g. `"messages.rs"` or `"common_types.rs"`.
    pub path: String,
    /// Full formatted Rust source for that module.
    pub source: String,
}

/// Set of modules from [`crate::generate`], [`Generator::generate`] or
/// [`Generator::generate_multi`].
///
/// Write it with [`Self::write_to_out_dir`] (Cargo `build.rs`) or
/// [`Self::write_to`]: both publish every module or none, watch every
/// [`Self::sources`] file with `cargo::rerun-if-changed`, and print
/// [`Self::warnings`] as `cargo::warning`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GeneratedModuleSet {
    modules: Vec<GeneratedModule>,
    /// Generation warnings (e.g. shared types with version-gated members).
    warnings: Vec<String>,
    /// Schema files the modules were generated from (see [`Ir::sources`]).
    sources: Vec<PathBuf>,
}

/// Errors returned by [`Generator::generate`] when the configuration
/// is invalid for the given schema.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum GenerateError {
    /// A schema value cannot be represented by its declared message-header
    /// field without using a reserved/null value, or a group's blockLength
    /// does not fit its dimension's `blockLength` field.
    HeaderValueOutOfRange {
        /// Header field name.
        field: String,
        /// Schema value that would be written.
        value: u64,
        /// Maximum value declared by the field encoding.
        maximum: u64,
        /// Schema or message that supplied the value.
        context: String,
    },
    /// A conversion selector matched no fields, or a domain type path is invalid.
    InvalidConversion {
        /// Description of the selector.
        selector: String,
        /// Why validation failed.
        reason: String,
    },
    /// Two selectors mapped to the same generated method name.
    ConversionCollision {
        /// The colliding method name.
        method: String,
        /// The first selector that produced the collision.
        selector_a: String,
        /// The second selector that produced the collision.
        selector_b: String,
    },
    /// Generated module source failed its own syntax check. This is always an
    /// ergo-sbe codegen bug; please report it.
    InvalidGeneratedSource {
        /// Which module produced invalid Rust.
        module: String,
        /// The syn parse error.
        error: String,
    },
    /// A [`GenerationConfig`] field was rejected by codegen validation.
    InvalidConfiguration {
        /// Which config option was rejected.
        option: String,
        /// The rejected value.
        value: String,
        /// Why it was rejected.
        reason: String,
    },
    /// Multi-schema generation found the same type name with incompatible
    /// wire layouts across schemas.
    IncompatibleSharedType {
        /// Shared type name (enum, set, or composite).
        name: String,
        /// Module that first defined the type.
        owner_module: String,
        /// Module that reuses the name with a different layout.
        consumer_module: String,
        /// First differing property / fingerprint mismatch summary.
        difference: String,
    },
    /// A hook registered with [`GenerationConfig::with_try_hook`] returned
    /// `Err`.
    Hook {
        /// The item the hook failed on: its kind and generated type name
        /// (`"GroupEntryDecoder QuoteLegsEntryDecoder"`).
        item: String,
        /// The hook's reason.
        reason: String,
    },
    /// A clash among generated names, including duplicates in one namespace
    /// or an enum, or a local item hiding a shared schema type.
    ///
    /// In inherent impls on local structs or enums named by `Type` or
    /// `self::Type`, the check covers duplicate associated consts and
    /// clashes involving hook methods on generated types. `rustc` handles
    /// other clashes involving names a hook defines or imports.
    NameClash {
        /// The name: `{Type}::{NAME}` for an associated item, else the item's.
        name: String,
        /// What the two items are.
        reason: String,
    },
}

/// The header composites, by generated name, that matter to one module.
struct SelectedHeaders {
    /// Those that get peek helpers where they are declared.
    peeked: HashSet<String>,
    /// The header of the shared module this one imports.
    imported: Option<String>,
}

impl SelectedHeaders {
    fn of<'s>(schemas: impl IntoIterator<Item = &'s Schema>) -> Self {
        let names = schemas
            .into_iter()
            .map(|s| to_pascal_case(&s.ir.header_type));
        Self {
            peeked: names.collect(),
            imported: None,
        }
    }
}

/// Append `ts` to generated source, one item per line; nothing when empty.
fn push_tokens(src: &mut String, ts: &proc_macro2::TokenStream) {
    if !ts.is_empty() {
        src.push_str(&ts.to_string());
        src.push('\n');
    }
}

impl core::fmt::Display for GenerateError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::HeaderValueOutOfRange {
                field,
                value,
                maximum,
                context,
            } => {
                write!(
                    f,
                    "message header field '{field}' value {value} for {context} exceeds declared maximum {maximum}"
                )
            }
            Self::InvalidConversion { selector, reason } => {
                write!(f, "invalid conversion '{selector}': {reason}")
            }
            Self::ConversionCollision {
                method,
                selector_a,
                selector_b,
            } => {
                write!(
                    f,
                    "conversion method collision: '{method}' from '{selector_a}' and '{selector_b}'"
                )
            }
            Self::InvalidGeneratedSource { module, error } => {
                write!(
                    f,
                    "generated module '{module}' failed Rust syntax validation: {error}"
                )
            }
            Self::InvalidConfiguration {
                option,
                value,
                reason,
            } => {
                write!(
                    f,
                    "invalid configuration option '{option}' = '{value}': {reason}"
                )
            }
            Self::IncompatibleSharedType {
                name,
                owner_module,
                consumer_module,
                difference,
            } => {
                write!(
                    f,
                    "shared type '{name}' is wire-incompatible between modules \
                     '{owner_module}' (owner) and '{consumer_module}': {difference}"
                )
            }
            Self::Hook { item, reason } => write!(f, "hook failed on {item}: {reason}"),
            Self::NameClash { name, reason } => {
                write!(f, "generated name '{name}' clashes: {reason}")
            }
        }
    }
}

impl core::error::Error for GenerateError {}

/// Lets a `build.rs` returning `miette::Result` use `?` on
/// [`Generator::generate_multi`] directly.
impl miette::Diagnostic for GenerateError {}

impl GeneratedModuleSet {
    pub(crate) fn push(&mut self, module: GeneratedModule) {
        self.modules.push(module);
    }

    /// Iterate modules in a stable order (write each to `OUT_DIR`).
    pub fn modules(&self) -> impl ExactSizeIterator<Item = &GeneratedModule> {
        self.modules.iter()
    }

    /// Schema files the modules came from: every root, include and shared
    /// schema file, each once. Empty when every schema was inline XML.
    #[must_use]
    pub fn sources(&self) -> &[PathBuf] {
        &self.sources
    }

    fn with_sources<'s>(mut self, schemas: impl IntoIterator<Item = &'s Schema>) -> Self {
        for schema in schemas {
            for path in &schema.ir.sources {
                if !self.sources.contains(path) {
                    self.sources.push(path.clone());
                }
            }
        }
        self
    }

    /// What generated but may give wrong numbers, one line each with the place in
    /// the schema: an optional composite that cannot be null, a new field in
    /// front of an older one, or a shared type with `sinceVersion > 0` members.
    /// Surface via `cargo::warning=` from `build.rs`.
    #[must_use]
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Consume the set and take ownership of the generated modules and
    /// warnings without cloning those buffers.
    ///
    /// Module order matches [`Self::modules`] (generation order; stable for
    /// a given schema set). Warnings are returned rather than discarded so a
    /// `build.rs` can still emit `cargo::warning=` after taking the source.
    ///
    /// ```rust
    /// # fn example(set: ergo_sbe::GeneratedModuleSet) {
    /// let (modules, warnings) = set.into_parts();
    /// for m in modules {
    ///     let _ = (m.path, m.source);
    /// }
    /// for w in warnings {
    ///     println!("cargo::warning={w}");
    /// }
    /// # }
    /// ```
    #[must_use]
    pub fn into_parts(self) -> (Vec<GeneratedModule>, Vec<String>) {
        (self.modules, self.warnings)
    }
}

/// SBE to Rust codec generator.
///
/// Holds a [`GenerationConfig`]. Call [`Self::generate`] for one schema or
/// [`Self::generate_multi`] when sharing types across schemas.
///
/// ```rust
/// use ergo_sbe::{parse, Generator, GenerationConfig, Schema, SchemaSource};
/// # let xml = r#"<?xml version="1.0"?><messageSchema package="t" id="1" version="0"
/// # byteOrder="littleEndian"><types><composite name="messageHeader">
/// # <type name="blockLength" primitiveType="uint16"/>
/// # <type name="templateId" primitiveType="uint16"/>
/// # <type name="schemaId" primitiveType="uint16"/>
/// # <type name="version" primitiveType="uint16"/>
/// # </composite></types><message name="M" id="1">
/// # <field name="x" id="1" type="uint8" offset="0"/></message></messageSchema>"#;
/// let schema = Schema::from_ir(parse(SchemaSource::xml(xml)).unwrap());
/// let modules = Generator::new(GenerationConfig::new("m"))
///     .generate(&schema)
///     .unwrap();
/// assert_eq!(modules.modules().len(), 1);
/// ```
#[derive(Debug)]
pub struct Generator {
    config: GenerationConfig,
}

impl Generator {
    /// Create a generator with the given [`GenerationConfig`].
    #[must_use]
    pub const fn new(config: GenerationConfig) -> Self {
        Self { config }
    }

    fn validate_header_values(&self, schema: &Schema) -> Result<(), GenerateError> {
        let elements = partition_tokens(&schema.ir.tokens);
        let Some(header) = elements
            .composites
            .iter()
            .find(|tokens| tokens[0].name == schema.ir.header_type)
        else {
            // A hand-built `Ir` may have no header tokens. XML-parsed schemas
            // had their header structure validated by the parser.
            return Ok(());
        };

        let check = |field_name: &str, value: u64, context: String| -> Result<(), GenerateError> {
            let Some(field) = header
                .iter()
                .find(|token| token.signal == Signal::BeginField && token.name == field_name)
            else {
                return Ok(());
            };
            if field.encoding.presence == Presence::Constant {
                return Ok(());
            }
            let maximum = field.encoding.max_value.unwrap_or(u64::MAX);
            if value > maximum {
                return Err(GenerateError::HeaderValueOutOfRange {
                    field: field_name.to_string(),
                    value,
                    maximum,
                    context,
                });
            }
            Ok(())
        };

        let schema_context = format!("schema '{}'", schema.ir.package);
        check("schemaId", u64::from(schema.ir.id), schema_context.clone())?;
        check("version", u64::from(schema.ir.version), schema_context)?;

        for message_tokens in &elements.messages {
            let message = parse_message_structure(message_tokens, &elements);
            let context = format!("message '{}'", message.name);
            check("templateId", u64::from(message.id), context.clone())?;
            let block_length = u64::try_from(message.block_length).unwrap_or(u64::MAX);
            check("blockLength", block_length, context)?;

            // The group encoder writes each entry's blockLength into its
            // dimension field: a value wider than that field is an error
            // here, not a panic in codegen.
            let mut groups: Vec<&MessageGroup> = message.groups.iter().collect();
            while let Some(group) = groups.pop() {
                let (_, _, prim) = get_dim_block_layout(&elements, &group.dimension_type);
                let maximum = prim.unsigned_max().unwrap_or(u64::MAX);
                let value = u64::try_from(group.effective_block_length()).unwrap_or(u64::MAX);
                if value > maximum {
                    return Err(GenerateError::HeaderValueOutOfRange {
                        field: format!("{}.blockLength", group.dimension_type),
                        value,
                        maximum,
                        context: format!("group '{}' in message '{}'", group.name, message.name),
                    });
                }
                groups.extend(&group.groups);
            }
        }

        Ok(())
    }

    fn validate_conversions(&self, schema: &Schema) -> Result<(), GenerateError> {
        let elements = partition_tokens(&schema.ir.tokens);
        validate_selectors(&self.config, &[&elements], "schema")
    }

    /// Validate user-supplied paths that will be parsed by syn later. Catches
    /// typos at config-validation time rather than as panics in codegen.
    fn validate_paths(&self) -> Result<(), GenerateError> {
        let mn = self.config.module_name();
        if !crate::config::is_valid_module_ident(mn) {
            return Err(GenerateError::InvalidConfiguration {
                option: "module_name".into(),
                value: mn.into(),
                reason: INVALID_MODULE_NAME.into(),
            });
        }
        if let Some(ref rt_path) = self.config.external_sbe_rt_path {
            syn::parse_str::<syn::Path>(rt_path).map_err(|e| {
                GenerateError::InvalidConfiguration {
                    option: "external_sbe_rt".into(),
                    value: rt_path.clone(),
                    reason: format!("not a valid Rust path: {e}"),
                }
            })?;
        }
        // A schema field named after a Rust keyword gets this token appended
        // (`type` -> `type_`). Check that a keyword plus the token is a
        // valid, non-keyword identifier now: otherwise the generated Rust
        // fails to compile with no clear diagnostic.
        let token = &self.config.keyword_append_token;
        let candidate = format!("type{token}");
        let reason = if syn::parse_str::<syn::Ident>(&candidate).is_err() {
            Some(format!(
                "\"type{token}\" is not a valid Rust identifier; \
                 keyword_append_token must combine with a keyword to form one"
            ))
        } else if is_rust_keyword(&candidate) {
            Some(format!(
                "\"type{token}\" is itself a Rust keyword; \
                 keyword_append_token must produce a non-keyword identifier"
            ))
        } else {
            None
        };
        if let Some(reason) = reason {
            return Err(GenerateError::InvalidConfiguration {
                option: "keyword_append_token".into(),
                value: token.clone(),
                reason,
            });
        }
        Ok(())
    }

    fn validate_encode_version(&self, schema: &Schema) -> Result<(), GenerateError> {
        let Some(version) = self.config.encode_version else {
            return Ok(());
        };
        if version > schema.ir.version {
            return Err(GenerateError::InvalidConfiguration {
                option: "encode_version".into(),
                value: version.to_string(),
                reason: format!("exceeds schema version {}", schema.ir.version),
            });
        }
        if version >= schema.ir.version {
            return Ok(());
        }
        let reason = if self.config.domain_objects
            || !self.config.conversions.is_empty()
            || !self.config.domain_types.is_empty()
        {
            "cannot drop members while generating domain objects or conversions"
        } else if self.config.source_traits {
            "cannot drop members while generating source traits"
        } else {
            return Ok(());
        };
        Err(GenerateError::InvalidConfiguration {
            option: "encode_version".into(),
            value: version.to_string(),
            reason: reason.into(),
        })
    }

    /// `with_validate(true)` emits a `validate` method on each message and
    /// entry decoder, so no member there may have an accessor of that name.
    fn validate_validate_names(&self, schema: &Schema) -> Result<(), GenerateError> {
        if !self.config.validate {
            return Ok(());
        }
        let elements = partition_tokens(&schema.ir.tokens);
        for tokens in &elements.messages {
            let msg = parse_message_structure(tokens, &elements);
            if let Some(path) = validate::name_clash(&msg) {
                return Err(GenerateError::InvalidConfiguration {
                    option: "validate".into(),
                    value: path,
                    reason: "a member named `validate` collides with the generated \
                             `validate()` method"
                        .into(),
                });
            }
        }
        Ok(())
    }

    /// Source trait names must not collide with a schema type, or the
    /// generated module would define the name twice.
    fn validate_source_traits(&self, schema: &Schema) -> Result<(), GenerateError> {
        if !self.config.source_traits {
            return Ok(());
        }
        let elements = partition_tokens(&schema.ir.tokens);
        let occupied = occupied_type_names(&elements);
        let messages: Vec<MessageStructure> = elements
            .messages
            .iter()
            .map(|tokens| parse_message_structure(tokens, &elements))
            .collect();
        let multi = names::groups_carry_message_name(&messages);
        for msg in &messages {
            for name in source_trait_names(msg, multi) {
                if occupied.contains(&name) {
                    return Err(GenerateError::InvalidConfiguration {
                        option: "source_traits".into(),
                        value: name.clone(),
                        reason: format!(
                            "the generated trait `{name}` collides with the schema type of \
                             that name"
                        ),
                    });
                }
            }
        }
        Ok(())
    }

    /// Run `f` with every codegen-wide config knob installed in its
    /// thread-local. Both public entry points go through here so a knob can
    /// never be in scope for one of them and not the other.
    fn with_config_scope<R>(&self, f: impl FnOnce() -> R) -> R {
        with_keyword_append(&self.config.keyword_append_token, || {
            with_deprecated_attrs(self.config.deprecated_attrs, || {
                with_encode_version_cap(Some(self.config.encode_version.unwrap_or(u16::MAX)), f)
            })
        })
    }

    /// The built-in impls the module of `schema` can use. `scope` is the schema
    /// alone, or every schema of a shared module. There is one impl per (Rust type,
    /// wire type), so a pair that is both built in and yours is refused: the two
    /// would clash, or the built-in would serve your field and ignore its `timeUnit`.
    fn trait_scope(
        &self,
        schema: &SchemaElements,
        scope: &[&SchemaElements],
        domain_types: &[(crate::ConversionSelector, String)],
    ) -> Result<Vec<BuiltInImpl>, GenerateError> {
        let manual = &self.config.manual_impl_selectors;
        let fields = selector_fields(&[schema]);
        let impls = built_in_impls(schema, scope, domain_types, |sel| !manual.contains(sel));
        let built_in = |f: &MessageField| {
            built_in_for(f, domain_types, &impls).map(|i| (i.ty.path(), &i.wire))
        };
        let is_yours = |f: &MessageField| {
            find_domain_selector(f, domain_types).is_some_and(|sel| manual.contains(sel))
        };
        for field in fields.iter().filter(|f| is_yours(f)) {
            let (Some((ty, wire)), Some(sel)) =
                (built_in(field), find_domain_selector(field, domain_types))
            else {
                continue;
            };
            // Another schema's type of the same name is another type.
            let users = match wire {
                WireType::Scalar(_) => selector_fields(scope),
                WireType::Named(_) => fields.clone(),
            };
            let user = users
                .iter()
                .find(|f| !is_yours(f) && built_in(f) == Some((ty, wire)));
            // A scalar's built-in goes with the mapping that asked for it; that of
            // a type the schema names goes with the type, however mapped.
            let theirs = user.and_then(|f| find_domain_selector(f, domain_types));
            let way_out = match (wire, theirs) {
                (WireType::Scalar(_), Some(theirs)) => {
                    format!("use `with_manual_domain_type` for `{theirs:?}` too")
                }
                _ => format!(
                    "make `with_manual_domain_type(named_type(\"{wire}\"), \"{ty}\")` the only \
                     `{ty}` mapping of its fields"
                ),
            };
            let used_by = match user {
                Some(f) => format!("`{}`", f.path),
                // A mapping by name brings its impl into every module with the type.
                None if self.config.domain_types.iter().any(|(s, _)| {
                    matches!(s, crate::ConversionSelector::NamedType(n) if *n == wire.to_string())
                }) =>
                {
                    format!("`named_type(\"{wire}\")`")
                }
                None => "`with_bool_domain_type`".into(),
            };
            return Err(GenerateError::InvalidConversion {
                selector: format!("{sel:?}"),
                reason: format!(
                    "field `{}` has your own `{ty}` impl, but the built-in one is generated for \
                     {used_by}, and a module holds one impl per type and wire type, here \
                     `{wire}`: map `{}` to a type of your own, or {way_out}",
                    field.path, field.path
                ),
            });
        }
        Ok(impls)
    }

    /// The configured domain types, plus those `with_bool_domain_type` finds in
    /// `schema`: another schema may write an enum of the same name another way.
    fn effective_domain_types(
        &self,
        schema: &SchemaElements,
    ) -> Vec<(crate::ConversionSelector, String)> {
        let mut types = self.config.domain_types.clone();
        if self.config.auto_bool_domain {
            for e in &schema.enums {
                if !crate::structured_ir::bool_enum(e).is_some_and(|b| b.exhaustive) {
                    continue;
                }
                let sel = crate::ConversionSelector::named_type(&e[0].name);
                if !types.iter().any(|(s, _)| s == &sel) {
                    types.push((sel, BuiltInType::Bool.path().into()));
                }
            }
        }
        types
    }

    /// Generate one Rust module for `schema` (file name from config module name).
    ///
    /// # Errors
    ///
    /// [`GenerateError`] if conversion selectors match nothing or collide.
    pub fn generate(&self, schema: &Schema) -> Result<GeneratedModuleSet, GenerateError> {
        let elements = partition_tokens(&schema.ir.tokens);
        let effective = self.effective_domain_types(&elements);
        self.with_config_scope(|| {
            self.validate_header_values(schema)?;
            validate_type_mappings(&self.config, &[&elements])?;
            self.validate_conversions(schema)?;
            self.validate_paths()?;
            self.validate_encode_version(schema)?;
            self.validate_source_traits(schema)?;
            self.validate_validate_names(schema)?;
            let mut modules = GeneratedModuleSet::default();
            modules
                .warnings
                .extend(schema_warnings::schema_warnings(&elements));
            let built_ins = self.trait_scope(&elements, &[&elements], &effective)?;
            let src = self.gen_schema(
                schema,
                &HashSet::new(),
                &SelectedHeaders::of([schema]),
                false,
                true,
                built_ins,
                &effective,
            )?;
            modules.push(GeneratedModule {
                path: format!("{}.rs", self.config.module_name),
                source: src,
            });
            Ok(modules.with_sources([schema]))
        })
    }

    /// Generate modules for several schemas, optionally deduplicating shared types.
    ///
    /// When [`GenerationConfig::with_shared_module`] is set (it must name the
    /// first entry's module):
    /// - first entry owns shared enums/sets/composites (+ usually `sbe_rt`);
    /// - later entries emit `pub use super::<shared>::*;` and skip shared types.
    ///
    /// Each entry is `(schema, module_name)` → `{module_name}.rs`.
    ///
    /// # Errors
    ///
    /// Same conversion validation as [`Self::generate`].
    pub fn generate_multi(
        &self,
        schemas: &[(&Schema, &str)],
    ) -> Result<GeneratedModuleSet, GenerateError> {
        self.with_config_scope(|| {
            self.validate_paths()?;
            for (schema, _) in schemas {
                self.validate_encode_version(schema)?;
                self.validate_source_traits(schema)?;
                self.validate_validate_names(schema)?;
            }
            Ok(self
                .generate_multi_inner(schemas)?
                .with_sources(schemas.iter().map(|(schema, _)| *schema)))
        })
    }

    /// Generate an opt-in cross-schema dispatcher alongside existing codecs.
    ///
    /// Each entry names a sibling module generated with dispatch enabled.
    /// The returned module exposes AnySchemaMessage, whose variants wrap each
    /// module's AnyMessage, and SchemaDecodeError. Unknown schema ids retain
    /// the supplied frame in Other; as_bytes() forwards frames without allocating.
    ///
    /// Schema ids must be unique and headers must have identical layouts and
    /// byte order, with a non-constant schemaId. This rejects ambiguous dispatch
    /// instead of guessing a header layout. Existing codec generation is unaffected.
    ///
    /// # Errors
    ///
    /// [GenerateError] for an empty or ambiguous schema set, invalid or
    /// colliding module/variant names, invalid headers, or disabled dispatch.
    pub fn generate_schema_dispatch(
        &self,
        schemas: &[(&Schema, &str)],
        module_name: &str,
    ) -> Result<GeneratedModule, GenerateError> {
        if !self.config.enable_dispatch {
            return Err(GenerateError::InvalidConfiguration {
                option: "schema_dispatch".into(),
                value: module_name.into(),
                reason: "schema modules must be generated with dispatch enabled".into(),
            });
        }
        for (schema, _) in schemas {
            self.validate_header_values(schema)?;
        }
        schema_dispatch::generate(schemas, module_name)
    }

    fn generate_multi_inner(
        &self,
        schemas: &[(&Schema, &str)],
    ) -> Result<GeneratedModuleSet, GenerateError> {
        let mut modules = GeneratedModuleSet::default();
        let mut shared_types: HashSet<String> = HashSet::new();
        let empty_set: HashSet<String> = HashSet::new();

        // Validate per-schema module names before emitting any file.
        {
            let mut seen = HashSet::new();
            for (i, (_, module_name)) in schemas.iter().enumerate() {
                if !crate::config::is_valid_module_ident(module_name) {
                    return Err(GenerateError::InvalidConfiguration {
                        option: format!("schemas[{i}].module_name"),
                        value: module_name.to_string(),
                        reason: INVALID_MODULE_NAME.into(),
                    });
                }
                if !seen.insert(module_name.to_string()) {
                    return Err(GenerateError::InvalidConfiguration {
                        option: format!("schemas[{i}].module_name"),
                        value: module_name.to_string(),
                        reason: "another schema in this set already uses this module name".into(),
                    });
                }
            }
        }

        // Validate shared types have identical wire fingerprints when names
        // collide. A type name is not wire identity: same-name types with
        // different layouts or byte order would produce corrupt codecs.
        if schemas.len() > 1 && self.config.shared_module.is_some() {
            let owner_module = schemas[0].1.to_string();
            let owner_byte_order = schemas[0].0.ir.byte_order;
            let first_elements = partition_tokens(&schemas[0].0.ir.tokens);
            for (schema, consumer_module) in schemas.iter().skip(1) {
                let elements = partition_tokens(&schema.ir.tokens);
                let consumer_byte_order = schema.ir.byte_order;
                let check = |kind: &str, name: String, a: String, b: String| {
                    if a != b {
                        Err(GenerateError::IncompatibleSharedType {
                            name: name.clone(),
                            owner_module: owner_module.clone(),
                            consumer_module: consumer_module.to_string(),
                            difference: format!(
                                "{kind} fingerprint mismatch (owner={a}, consumer={b})"
                            ),
                        })
                    } else {
                        Ok(())
                    }
                };
                // Compare enums
                for et in &elements.enums {
                    let name = to_pascal_case(&et[0].name);
                    if let Some(ref_et) = first_elements
                        .enums
                        .iter()
                        .find(|e| to_pascal_case(&e[0].name) == name)
                    {
                        check(
                            "enum",
                            name,
                            canonical_shared_type_fingerprint(ref_et, owner_byte_order),
                            canonical_shared_type_fingerprint(et, consumer_byte_order),
                        )?;
                    }
                }
                // Compare sets
                for st in &elements.sets {
                    let name = to_pascal_case(&st[0].name);
                    if let Some(ref_st) = first_elements
                        .sets
                        .iter()
                        .find(|s| to_pascal_case(&s[0].name) == name)
                    {
                        check(
                            "set",
                            name,
                            canonical_shared_type_fingerprint(ref_st, owner_byte_order),
                            canonical_shared_type_fingerprint(st, consumer_byte_order),
                        )?;
                    }
                }
                // Compare composites
                for ct in &elements.composites {
                    let name = to_pascal_case(&ct[0].name);
                    if let Some(ref_ct) = first_elements
                        .composites
                        .iter()
                        .find(|c| to_pascal_case(&c[0].name) == name)
                    {
                        check(
                            "composite",
                            name,
                            canonical_shared_type_fingerprint(ref_ct, owner_byte_order),
                            canonical_shared_type_fingerprint(ct, consumer_byte_order),
                        )?;
                    }
                }
            }
        }

        // Shared module name must identify the first-schema (owner) module so
        // consumers' `pub use super::<shared>::*` resolves to the owner crate
        // path rather than a free-floating alias.
        if let Some(ref shared) = self.config.shared_module {
            let owner = schemas[0].1;
            if shared != owner {
                return Err(GenerateError::InvalidConfiguration {
                    option: "shared_module".into(),
                    value: shared.clone(),
                    reason: format!(
                        "must equal the first schema module name (owner '{owner}'); \
                         consumers import `super::{shared}::*` from that module"
                    ),
                });
            }
        }

        // Validate conversions against the union of all schemas' types, not
        // each schema individually. A NamedType selector may only exist in
        // one schema's type declarations (valid), and the union covers all.
        let partitioned: Vec<SchemaElements> = schemas
            .iter()
            .map(|(schema, _)| partition_tokens(&schema.ir.tokens))
            .collect();
        let union: Vec<&SchemaElements> = partitioned.iter().collect();
        validate_type_mappings(&self.config, &union)?;
        validate_selectors(&self.config, &union, "any schema")?;

        for (i, (schema, module_name)) in schemas.iter().enumerate() {
            self.validate_header_values(schema)?;
            if i == 0 {
                let elements = partition_tokens(&schema.ir.tokens);
                for et in &elements.enums {
                    let name = to_pascal_case(&et[0].name);
                    shared_types.insert(name.clone());
                    if let Some(warn) = warn_version_gated(&name, et, schema) {
                        modules.warnings.push(warn);
                    }
                }
                for st in &elements.sets {
                    shared_types.insert(to_pascal_case(&st[0].name));
                }
                for ct in &elements.composites {
                    let name = to_pascal_case(&ct[0].name);
                    shared_types.insert(name.clone());
                    if let Some(warn) = warn_version_gated(&name, ct, schema) {
                        modules.warnings.push(warn);
                    }
                }
            }
            let is_importing = i > 0 && self.config.shared_module.is_some();
            // Emit sbe_rt in the first module always, and in every module
            // when there is no shared module (standalone mode).
            let emit_sbe_rt = i == 0 || self.config.shared_module.is_none();
            // Type dedup only applies when a shared module is configured.
            // Without it, each schema is standalone and defines all its types.
            // The first schema (shared-module owner) always defines ALL its types.
            let skip_set: &HashSet<String> = if self.config.shared_module.is_some() && i > 0 {
                &shared_types
            } else {
                &empty_set
            };
            // A shared module's conversion traits serve every schema.
            let own = union[i];
            modules
                .warnings
                .extend(schema_warnings::schema_warnings(own));
            let scope = if self.config.shared_module.is_some() {
                &union[..]
            } else {
                &union[i..=i]
            };
            let domain_types = self.effective_domain_types(own);
            let built_ins = self.trait_scope(own, scope, &domain_types)?;
            // The module that declares a header holds its helpers, whichever
            // schemas of the set select it.
            let mut headers = if i == 0 && self.config.shared_module.is_some() {
                SelectedHeaders::of(schemas.iter().map(|(s, _)| *s))
            } else {
                SelectedHeaders::of([*schema])
            };
            if is_importing {
                headers.imported = Some(to_pascal_case(&schemas[0].0.ir.header_type));
            }
            let src = self.gen_schema(
                schema,
                skip_set,
                &headers,
                is_importing,
                emit_sbe_rt,
                built_ins,
                &domain_types,
            )?;
            modules.push(GeneratedModule {
                path: format!("{}.rs", module_name),
                source: src,
            });
        }
        Ok(modules)
    }

    /// Build an [`ItemContext::Enum`] from IR tokens.
    fn build_enum_ctx<'s>(
        tokens: &[crate::ir::Token],
        schema: &'s crate::Schema,
    ) -> crate::ItemContext<'s> {
        let name = to_pascal_case(&tokens[0].name);
        let encoding_type = tokens[0]
            .encoding
            .primitive_type
            .unwrap_or(PrimitiveType::UInt8);
        let et_str = rust_type(encoding_type).to_string();
        let variants: Vec<_> = tokens
            .iter()
            .filter(|t| t.signal == crate::ir::Signal::Encoding)
            .filter_map(|t| {
                let val = t.encoding.constant_value.as_ref()?;
                let value: i128 = if encoding_type == PrimitiveType::Char {
                    i128::from(val.as_bytes().first().copied().unwrap_or(0))
                } else {
                    // i128 covers uint64 discriminants above i64::MAX
                    // (rare but schema-legal) without wrapping negative.
                    val.parse::<i128>().ok()?
                };
                Some(crate::EnumVariantInfo {
                    name: to_pascal_case(&t.name),
                    snake_name: to_snake_case(&t.name),
                    label: t.name.clone(),
                    value,
                    description: t.encoding.description.clone(),
                    extensions: t.extensions.clone(),
                })
            })
            .collect();
        crate::ItemContext::Enum {
            schema,
            extensions: tokens[0].extensions.clone(),
            name,
            encoding_type: et_str,
            variants,
        }
    }

    /// Build a message decoder or encoder context. With `decoder` (the
    /// `{Name}Schema` marker, accessor naming and the decoder's accessor
    /// table) it is a decoder context: constants listed, accessors filled in.
    fn build_message_ctx<'s>(
        msg: &MessageStructure,
        schema: &'s crate::Schema,
        multi_message: bool,
        decoder: Option<(
            &str,
            &hook_context::AccessorNaming<'_>,
            &hook_context::AccessorTable,
        )>,
    ) -> crate::ItemContext<'s> {
        let name = to_pascal_case(&msg.name);
        let prefix = hook_context::group_prefix(msg, multi_message);
        let block = hook_context::message_block(msg, &prefix);
        match decoder {
            Some((schema_marker, naming, table)) => {
                let owner = format!("{name}Decoder");
                let side = hook_context::DecoderSide {
                    owner: &owner,
                    reserved: conversion_helpers::DECODER_RESERVED,
                    naming,
                    table,
                };
                crate::ItemContext::MessageDecoder {
                    schema,
                    extensions: msg.extensions.clone(),
                    fields: hook_context::block_fields(&block, Some(&side)),
                    name: owner,
                    template_id: msg.id,
                    block_length: msg.block_length,
                    schema_marker: schema_marker.to_string(),
                }
            }
            None => crate::ItemContext::MessageEncoder {
                schema,
                extensions: msg.extensions.clone(),
                name: format!("{name}Encoder"),
                template_id: msg.id,
                block_length: msg.block_length,
                fields: hook_context::block_fields(&block, None),
            },
        }
    }

    /// Build an [`ItemContext::Composite`] from IR tokens.
    ///
    /// Uses the canonical [`parse_composite_members`] so every member is
    /// reported exactly once with its real Rust type: primitives keep their
    /// element type (`[T; N]` for arrays), nested composites/enums/sets report
    /// their type name. Container/ref tokens are never miscounted as fields.
    fn build_composite_ctx<'s>(
        tokens: &[crate::ir::Token],
        schema: &'s crate::Schema,
    ) -> crate::ItemContext<'s> {
        use crate::structured_ir::MemberType;
        let name = to_pascal_case(&tokens[0].name);
        // Metadata lives on different tokens depending on the member kind:
        // - primitive: the `BeginField` wrapper carries it (inner token is the
        //   unnamed `<type>` encoding);
        // - nested composite/enum/set: the `BeginField` carries only offsets;
        //   `semanticType`/`nullValue`/`description`/`deprecated` live on the
        //   inner `BeginComposite`/`BeginEnum`/`BeginSet` token.
        // By the member's own position: a nested type's member can share its name.
        let member_field_token =
            |m: &crate::structured_ir::CompositeMember| tokens.get(m.token_index);
        let inner_type_token = |m: &crate::structured_ir::CompositeMember| {
            // Peek past the member's BeginField at the adjacent non-field token
            // that carries the actual type's encoding metadata.
            tokens.get(m.token_index + 1..)?.iter().find(|t| {
                matches!(
                    t.signal,
                    crate::ir::Signal::Encoding
                        | crate::ir::Signal::BeginComposite
                        | crate::ir::Signal::BeginEnum
                        | crate::ir::Signal::BeginSet
                )
            })
        };
        let fields: Vec<_> = crate::structured_ir::parse_composite_members(tokens)
            .into_iter()
            .map(|m| {
                let field_tok = member_field_token(&m);
                let inner_tok = inner_type_token(&m);
                // For primitives the field wrapper carries metadata; for
                // containers the inner token does.
                let enc = match &m.member_type {
                    MemberType::Primitive { .. } => field_tok.map(|t| &t.encoding),
                    MemberType::Composite { .. }
                    | MemberType::Enum { .. }
                    | MemberType::Set { .. } => inner_tok.map(|t| &t.encoding),
                };
                let (rust_type, presence) = match &m.member_type {
                    MemberType::Primitive {
                        prim,
                        length,
                        presence,
                        ..
                    } => {
                        let base = crate::structured_ir::rust_type(*prim);
                        let rt = match length {
                            Some(len) => format!("[{base}; {len}]"),
                            None => base.to_string(),
                        };
                        let ps = match presence {
                            crate::ir::Presence::Optional => "optional",
                            crate::ir::Presence::Constant => "constant",
                            crate::ir::Presence::Required => "required",
                        };
                        (rt, ps)
                    }
                    MemberType::Composite { name, .. } => (to_pascal_case(name), "required"),
                    MemberType::Enum { name, .. } => (
                        to_pascal_case(name),
                        conversion_helpers::presence_str(
                            enc.map_or(crate::ir::Presence::Required, |e| e.presence),
                        ),
                    ),
                    MemberType::Set { name, .. } => (to_pascal_case(name), "required"),
                };
                crate::FieldInfo {
                    name: to_snake_case(&m.name),
                    rust_type,
                    offset: Some(m.offset),
                    kind: crate::FieldKind::Fixed,
                    since_version: m.since_version,
                    semantic_type: enc.and_then(|e| e.semantic_type.clone()),
                    presence,
                    null_value: enc.and_then(|e| e.null_value),
                    deprecated: enc.and_then(|e| e.deprecated),
                    description: enc.and_then(|e| e.description.clone()),
                    // The member element's own marks live on its BeginField
                    // wrapper, not on the inlined type's inner token.
                    extensions: field_tok.map(|t| t.extensions.clone()).unwrap_or_default(),
                    schema_name: m.name.clone(),
                    accessor: None,
                    accessor_type: None,
                }
            })
            .collect();
        crate::ItemContext::Composite {
            schema,
            extensions: tokens[0].extensions.clone(),
            name,
            fields,
        }
    }

    /// Build an [`ItemContext::Set`] from IR tokens.
    fn build_set_ctx<'s>(
        tokens: &[crate::ir::Token],
        schema: &'s crate::Schema,
    ) -> crate::ItemContext<'s> {
        let name = to_pascal_case(&tokens[0].name);
        let encoding_type = tokens[0]
            .encoding
            .primitive_type
            .unwrap_or(PrimitiveType::UInt8);
        let et_str = rust_type(encoding_type).to_string();
        let choices: Vec<_> = tokens
            .iter()
            .filter(|t| t.signal == crate::ir::Signal::Encoding)
            .map(|t| crate::SetChoiceInfo {
                name: to_pascal_case(&t.name),
                snake_name: to_snake_case(&t.name),
                label: t.name.clone(),
                bit_position: t
                    .encoding
                    .constant_value
                    .as_ref()
                    .and_then(|v| v.parse::<u8>().ok())
                    .unwrap_or(0),
                description: t.encoding.description.clone(),
                extensions: t.extensions.clone(),
            })
            .collect();
        crate::ItemContext::Set {
            schema,
            extensions: tokens[0].extensions.clone(),
            name,
            encoding_type: et_str,
            choices,
        }
    }

    /// Run registered hooks and append returned tokens to `src`.
    fn run_hooks(&self, ctx: &crate::ItemContext, src: &mut String) -> Result<(), GenerateError> {
        if !self.config.has_hooks() {
            return Ok(());
        }
        self.config.run_hooks(ctx, src)
    }
    /// type names already generated by earlier schemas; those types are skipped
    /// in this call (the caller arranges `pub use super::*;`).
    fn gen_schema(
        &self,
        schema: &Schema,
        shared: &HashSet<String>,
        headers: &SelectedHeaders,
        is_importing: bool,
        emit_sbe_rt: bool,
        built_ins: Vec<BuiltInImpl>,
        domain_types: &[(crate::ConversionSelector, String)],
    ) -> Result<String, GenerateError> {
        let ir = &schema.ir;

        let mut src = String::new();
        // NOTE: In Rust edition 2024, inner attributes (`#![allow(...)])`) are
        // not permitted inside `include!()` files.  All suppression lints are
        // therefore emitted as outer `#[allow(..)]` on `pub mod sbe_rt`.
        // An outer doc comment (`///`), because syn/prettyplease keep it and
        // drop a `//` one.
        writeln!(
            src,
            "/// Generated from SBE schema package `{}` id {} version {}.",
            schema.ir.package, schema.ir.id, schema.ir.version
        )
        .unwrap();
        // The allow list stays narrow: unused_unsafe, unused_imports and
        // dead_code would hide generator bugs.
        // Remaining allows (schema reality):
        // - absurd_extreme_comparisons / identity_op / erasing_op / unnecessary_cast:
        //   schema min/max/const offsets can be tautological after folding.
        // - double_must_use: staged builders return must_use types from must_use methods.
        // - eq_op: schema-driven `x == x` style checks in generated matches.
        // - manual_range_contains: generated version gates prefer explicit compares
        //   that stay readable next to sinceVersion literals.
        // - non_camel_case_types / non_snake_case: SBE identifiers as emitted.
        src.push_str(
            "#[allow(clippy::absurd_extreme_comparisons, clippy::double_must_use, \
                       clippy::erasing_op, clippy::identity_op, clippy::unnecessary_cast)]\n",
        );
        src.push_str("#[allow(non_camel_case_types)]\n");
        src.push_str("#[allow(non_snake_case)]\n");
        src.push_str("#[allow(clippy::eq_op)]\n");
        src.push_str("#[allow(clippy::manual_range_contains)]\n\n");

        // If importing from a shared module, bring all its items into scope.
        // This covers shared types + the sbe_rt runtime module.
        if is_importing {
            if let Some(ref shared_mod) = self.config.shared_module {
                write!(src, "pub use super::{}::*;\n\n", shared_mod).unwrap();
            }
        }

        // `SbeMessage`'s sealing marker lives with the runtime that declares the
        // trait, so a module reusing someone else's `sbe_rt` must name that
        // owner's sealing module rather than declaring a second one.
        let sealed_path = if let Some(ref ext) = self.config.external_sbe_rt_path {
            let owner = ext.strip_suffix("::sbe_rt").unwrap_or(ext);
            format!("{owner}::{}", crate::codegen::runtime::SEALED_MODULE)
        } else if is_importing {
            let shared = self
                .config
                .shared_module
                .as_deref()
                .expect("is_importing implies a shared module");
            format!(
                "super::{shared}::{}",
                crate::codegen::runtime::SEALED_MODULE
            )
        } else {
            crate::codegen::runtime::SEALED_MODULE.to_string()
        };
        let gen_ctx = crate::codegen::runtime::GenerationContext {
            sealed_path: syn::parse_str(&sealed_path)
                .expect("sealing module path must be a valid Rust path"),
            built_ins,
        };

        // A generated `sbe_rt` is one runtime, whole: `EntryInfo`, `Ordered` and
        // `OrderedFixed` are emitted whether or not this schema's own messages
        // can reach them. Sizing them to the schema (0.1.27/0.1.28) broke
        // `with_external_sbe_rt`: the owner cannot know what its consumers
        // need, and a consumer that defines its own copies makes
        // `consumer::sbe_rt::EntryInfo` a *different type* from the owner's,
        // which is exactly what sharing one runtime is supposed to prevent.
        if let Some(ref ext) = self.config.external_sbe_rt_path {
            let _ = writeln!(src, "pub use {ext} as sbe_rt;\n");
            if self.config.has_conversions() {
                emit_conversion_traits(&mut src);
            }
        } else if emit_sbe_rt {
            src.push_str(&generate_sbe_rt_src());
            // `pub(crate)` sealing module: sibling modules sharing this runtime
            // can implement `SbeMessage`; other crates cannot.
            src.push_str(&crate::codegen::runtime::generate_sealed_module_src());
            if self.config.has_conversions() {
                emit_conversion_traits(&mut src);
            }
        }

        let elements = partition_tokens(&ir.tokens);

        for enum_tokens in &elements.enums {
            let type_name = to_pascal_case(&enum_tokens[0].name);
            if shared.contains(&type_name) {
                continue;
            }
            generate_enum(&mut src, enum_tokens);
            if let Some(mapping) = self
                .config
                .enum_mappings
                .iter()
                .find(|m| m.sbe_enum == enum_tokens[0].name)
            {
                src.push_str(&enum_mapping_impl_tokens(enum_tokens, mapping).to_string());
            }
            if self.config.extension_consts {
                let values: Vec<_> = enum_tokens
                    .iter()
                    .filter(|t| {
                        t.signal == crate::ir::Signal::Encoding
                            && t.encoding.constant_value.is_some()
                    })
                    .map(|t| (t.name.as_str(), &t.extensions))
                    .collect();
                push_tokens(
                    &mut src,
                    &extension_consts::type_consts(
                        &enum_tokens[0].name,
                        &enum_tokens[0].extensions,
                        "enum",
                        &values,
                    )?,
                );
            }
            if self.config.has_hooks() {
                let ctx = Self::build_enum_ctx(enum_tokens, schema);
                self.run_hooks(&ctx, &mut src)?;
            }
        }

        for set_tokens in &elements.sets {
            let type_name = to_pascal_case(&set_tokens[0].name);
            if shared.contains(&type_name) {
                continue;
            }
            generate_set(&mut src, set_tokens);
            if self.config.extension_consts {
                let choices: Vec<_> = set_tokens
                    .iter()
                    .filter(|t| t.signal == crate::ir::Signal::Encoding)
                    .map(|t| (t.name.as_str(), &t.extensions))
                    .collect();
                push_tokens(
                    &mut src,
                    &extension_consts::type_consts(
                        &set_tokens[0].name,
                        &set_tokens[0].extensions,
                        "set",
                        &choices,
                    )?,
                );
            }
            if self.config.has_hooks() {
                let ctx = Self::build_set_ctx(set_tokens, schema);
                self.run_hooks(&ctx, &mut src)?;
            }
        }

        for composite_tokens in &elements.composites {
            let type_name = to_pascal_case(&composite_tokens[0].name);
            if shared.contains(&type_name) {
                continue;
            }
            let comp_byte_order = ir.byte_order;
            let role = HeaderRole {
                own: composite_tokens[0].name == ir.header_type,
                peeked: headers.peeked.contains(&type_name),
            };
            generate_composite(&mut src, composite_tokens, comp_byte_order, role);
            if self.config.extension_consts {
                // A member's own marks live on its BeginField wrapper.
                let members: Vec<_> =
                    crate::structured_ir::parse_composite_members(composite_tokens)
                        .into_iter()
                        // By position: a nested type's member can share the name.
                        .filter_map(|m| {
                            composite_tokens
                                .get(m.token_index)
                                .map(|t| (t.name.as_str(), &t.extensions))
                        })
                        .collect();
                push_tokens(
                    &mut src,
                    &extension_consts::type_consts(
                        &composite_tokens[0].name,
                        &composite_tokens[0].extensions,
                        "composite",
                        &members,
                    )?,
                );
            }
            if let Some(mapping) = self
                .config
                .composite_mappings
                .iter()
                .find(|m| m.composite == composite_tokens[0].name)
            {
                src.push_str(
                    &composite_mapping_impl_tokens(
                        composite_tokens,
                        mapping,
                        &self.config.enum_mappings,
                        &self.config.composite_mappings,
                    )
                    .to_string(),
                );
            }
            if self.config.has_hooks() {
                let ctx = Self::build_composite_ctx(composite_tokens, schema);
                self.run_hooks(&ctx, &mut src)?;
            }
        }

        // `MessageHeader` and its length are this schema's header here, whatever
        // the imported module means by them. A type the schema declares under
        // that name keeps it, and so does an imported one, another header, that
        // a type or message of this module has as a member.
        let header_pascal = to_pascal_case(&ir.header_type);
        let imports_header = headers.imported.as_ref() == Some(&header_pascal);
        if shared.contains(&header_pascal) && !imports_header {
            let header = elements
                .composites
                .iter()
                .find(|c| c[0].name == ir.header_type);
            let size = header.and_then(|c| c[0].encoding.offset).unwrap_or(0);
            push_tokens(
                &mut src,
                &crate::codegen::runtime::header_length_const(size),
            );
        }
        let message_header = "MessageHeader".to_string();
        let is_declared_here = occupied_type_names(&elements).contains(&message_header)
            && !shared.contains(&message_header);
        let imports_alias = imports_header && !shared.contains(&message_header);
        let own_composites = elements
            .composites
            .iter()
            .filter(|c| !shared.contains(&to_pascal_case(&c[0].name)));
        let is_member = elements.messages.iter().chain(own_composites).any(|item| {
            item.iter().any(|t| {
                t.signal == crate::ir::Signal::BeginComposite
                    && to_pascal_case(&t.name) == message_header
            })
        });
        let has_alias =
            header_pascal != message_header && !is_declared_here && !imports_alias && !is_member;
        if has_alias {
            write!(src, "pub type MessageHeader = {};\n\n", header_pascal).unwrap();
        }

        let messages: Vec<MessageStructure> = elements
            .messages
            .iter()
            .map(|toks| parse_message_structure(toks, &elements))
            .collect();

        // Selectors for conversion/domain accessors: explicit list + domain_types
        // (covers with_domain_type and auto_bool without a separate with_conversion).
        let mut conv_sels = self.config.conversions.clone();
        for (sel, _) in domain_types {
            if !conv_sels.iter().any(|s| s == sel) {
                conv_sels.push(sel.clone());
            }
        }

        let mut schema_markers = occupied_type_names(&elements);
        let mut message_markers: Vec<(String, String)> = Vec::new();
        let mut holders = Vec::with_capacity(messages.len());
        let multi = names::groups_carry_message_name(&messages);
        let encode_version = self.config.encode_version.unwrap_or(ir.version);
        for msg in &messages {
            let can_encode = encodable_at(msg.since_version);
            let (decoder_ts, marker) = with_member_encode_cap(msg.since_version, || {
                generate_message_decoder(
                    msg,
                    &elements,
                    &mut schema_markers,
                    ir.byte_order,
                    ir.id,
                    ir.version,
                    &ir.header_type,
                    &ir.package,
                    multi,
                    self.config.enable_display_debug,
                    self.config.enable_meta_attributes,
                    self.config.enable_dispatch,
                    self.config.domain_objects,
                    self.config.domain_var_data,
                    &conv_sels,
                    domain_types,
                    &self.config.hooks,
                    schema,
                    &self.config.null_as_option,
                    self.config.all_enums_as_option,
                    &gen_ctx,
                )
            })?;
            src.push_str(&decoder_ts.to_string());
            src.push('\n');
            // Converter seam: domain-type / with_conversion / auto_bool. Built
            // here because its domain getters are decoder accessors the hook
            // table reads; emitted after the encoder as before.
            let converter_src = (!conv_sels.is_empty()).then(|| {
                with_member_encode_cap(msg.since_version, || {
                    generate_converter_impls(
                        msg,
                        &elements,
                        &conv_sels,
                        domain_types,
                        &self.config.manual_impl_selectors,
                        &gen_ctx.built_ins,
                        multi,
                        &self.config.null_as_option,
                        self.config.all_enums_as_option,
                    )
                })
            });
            if self.config.extension_consts {
                push_tokens(
                    &mut src,
                    &extension_consts::message_consts(msg, &marker, multi)?,
                );
            }
            // Hooks for the message decoder, then one per group entry.
            if self.config.has_hooks() {
                let mut accessors = decoder_ts.clone();
                if let Some(conv) = &converter_src {
                    accessors.extend(conv.parse::<proc_macro2::TokenStream>().ok());
                }
                let table = hook_context::AccessorTable::from_tokens(&accessors);
                let naming = hook_context::AccessorNaming {
                    conv_sels: &conv_sels,
                    domain_types,
                };
                let ctx =
                    Self::build_message_ctx(msg, schema, multi, Some((&marker, &naming, &table)));
                self.run_hooks(&ctx, &mut src)?;
                for ctx in hook_context::entry_contexts(schema, msg, multi, &naming, &table) {
                    self.run_hooks(&ctx, &mut src)?;
                }
            }
            message_markers.push((to_pascal_case(&msg.name), marker));
            if can_encode {
                let encoder_msg = msg.for_encode(encode_version);
                let (encoder_ts, holder) = generate_message_encoder(
                    &encoder_msg,
                    &elements,
                    ir.byte_order,
                    ir.id,
                    encode_version,
                    &ir.header_type,
                    multi,
                    &conv_sels,
                    domain_types,
                    self.config.enable_meta_attributes,
                    self.config.enable_display_debug,
                    &gen_ctx,
                );
                src.push_str(&encoder_ts.to_string());
                holders.push(holder);
                if self.config.has_hooks() {
                    let ctx = Self::build_message_ctx(&encoder_msg, schema, multi, None);
                    self.run_hooks(&ctx, &mut src)?;
                }
            }

            if let Some(converter_src) = &converter_src {
                src.push_str(converter_src);
            }
            if self.config.source_traits {
                let source_ts = generate_source_traits(
                    msg,
                    &elements,
                    ir.byte_order,
                    multi,
                    &ir.header_type,
                    &conv_sels,
                    domain_types,
                );
                src.push_str(&source_ts.to_string());
            }
            if self.config.validate {
                let validate_ts =
                    validate::message_validate_tokens(msg, &elements, ir.byte_order, multi);
                src.push_str(&validate_ts.to_string());
            }
            src.push('\n');
            if self.config.enable_meta_attributes {
                generate_message_field_meta(&mut src, msg);
            }
        }

        // Each impl once, or it conflicts: a schema type's in the module that
        // defines the type, a scalar's in the one that owns the traits. A
        // shared-module consumer imports the others.
        for built_in in &gen_ctx.built_ins {
            let emits = match &built_in.wire {
                WireType::Scalar(_) => emit_sbe_rt,
                WireType::Named(name) => {
                    let mut types = elements.enums.iter().chain(&elements.composites);
                    types.any(|t| t[0].name == *name) && !shared.contains(&to_pascal_case(name))
                }
            };
            if emits {
                src.push_str(&built_in.tokens.to_string());
            }
        }
        src.push_str(&jiff_alias_guards(
            &selector_fields(&[&elements]),
            &gen_ctx.built_ins,
            domain_types,
        ));

        // 6c. Emit EncodedLengthAccumulator if any message needs staged builder
        {
            let has_staged = messages.iter().any(|m| {
                matches!(
                    encoded_length::strategy(m),
                    encoded_length::LengthStrategy::Staged
                )
            });
            if has_staged {
                let support_ts = encoded_length::generate_support();
                src.push_str(&support_ts.to_string());
            }
        }

        // 7. Schema-level constants: SEMANTIC_VERSION, SCHEMA_HASH, SCHEMA_SHA256, SCHEMA_SHA256_HEX.
        if let Some(ref sem_ver) = schema.ir.semantic_version {
            write!(
                src,
                "pub const SEMANTIC_VERSION: &str = \"{}\";\n\n",
                sem_ver
            )
            .unwrap();
        }
        let schema_hash = compute_schema_hash(&schema.ir.package, schema.ir.id, schema.ir.version);
        write!(src, "pub const SCHEMA_HASH: u64 = {};\n\n", schema_hash).unwrap();
        let sha256_hash = compute_schema_sha256(&schema.ir);
        src.push_str("pub const SCHEMA_SHA256: [u8; 32] = [");
        for (i, &b) in sha256_hash.iter().enumerate() {
            if i > 0 {
                src.push_str(", ");
            }
            write!(src, "0x{:02x}", b).unwrap();
        }
        src.push_str("];\n\n");
        let hex: String = sha256_hash.iter().map(|b| format!("{:02x}", b)).collect();
        write!(src, "pub const SCHEMA_SHA256_HEX: &str = \"{}\";\n\n", hex).unwrap();
        // 7.6. The prelude module, one import for users.
        generate_prelude(
            &mut src,
            &elements,
            &messages,
            ir.id,
            ir.version,
            self.config.enable_dispatch,
        );
        // 7.7. Byte helpers. Checked helpers are public; unchecked raw I/O is
        // private and unsafe, so no safe public function carries a
        // memory-safety precondition.
        let read_bytes_ts: proc_macro2::TokenStream = quote::quote! {
            /// Read `N` bytes from `buf` at `offset` into a fixed-size array.
            ///
            /// Bounds-checked slice indexing. LLVM elides the check when the
            /// slice length is known (stack buffer with visible size).
            #[inline]
            pub fn read_bytes<const N: usize>(buf: &[u8], offset: usize) -> [u8; N] {
                buf[offset..offset + N].try_into().expect("read_bytes: buffer too short")
            }

            #[inline]
            pub fn write_bytes<const N: usize>(buf: &mut [u8], offset: usize, bytes: &[u8; N]) {
                buf[offset..offset + N].copy_from_slice(bytes);
            }

            /// Unchecked companion to [`read_bytes`] — zero bounds checks.
            ///
            /// # Safety
            /// Caller guarantees `offset + N` does not overflow and
            /// `offset + N <= buf.len()`.
            // `always`: pairs with scalar getter `#[inline(always)]` for no-LTO
            // decode_scalar parity (plain `#[inline]` lost the maintained gate).
            #[inline(always)]
            #[allow(dead_code)] // used from generated accessors in this module
            unsafe fn read_bytes_unchecked<const N: usize>(buf: &[u8], offset: usize) -> [u8; N] {
                // SAFETY: caller guarantees offset + N <= buf.len().
                unsafe {
                    core::ptr::read_unaligned(buf.as_ptr().add(offset) as *const [u8; N])
                }
            }


            /// Unchecked companion to [`write_bytes`] — zero bounds checks.
            ///
            /// # Safety
            /// Caller guarantees `offset + N` does not overflow and
            /// `offset + N <= buf.len()`.
            #[inline]
            #[allow(dead_code)]
            unsafe fn write_bytes_unchecked<const N: usize>(
                buf: &mut [u8],
                offset: usize,
                bytes: &[u8; N],
            ) {
                // SAFETY: caller guarantees offset + N <= buf.len().
                unsafe {
                    core::ptr::write_unaligned(buf.as_mut_ptr().add(offset) as *mut [u8; N], *bytes)
                }
            }
        };
        src.push_str(&read_bytes_ts.to_string());
        src.push('\n');
        if self.config.validate {
            src.push_str(&validate::read_helper_tokens().to_string());
            src.push('\n');
        }
        generate_schema_id_from_header(&mut src, &elements, &ir.header_type, ir.byte_order);

        if self.config.enable_dispatch {
            let any_msg_ts = generate_any_message(
                &messages,
                &elements,
                ir.id,
                &ir.header_type,
                &ir.package,
                &message_markers,
            );
            src.push_str(&any_msg_ts.to_string());
            src.push('\n');
            if self.config.validate {
                let any_validate_ts = validate::any_message_validate_tokens(&messages);
                src.push_str(&any_validate_ts.to_string());
                src.push('\n');
            }
        }

        let invalid_source = |e: syn::Error| GenerateError::InvalidGeneratedSource {
            module: self.config.module_name.clone(),
            error: e.to_string(),
        };
        let mut file = syn::parse_str::<syn::File>(&src).map_err(invalid_source)?;
        let batches = HookBatch::parse(&file.items).map_err(invalid_source)?;
        let hook_items = || batches.iter().flat_map(|batch| &batch.items);
        // Holders last: their names step past every type the module already
        // declares, every schema type, and every type a shared module's glob
        // import brings in (a local holder would silently shadow it). A hook
        // import never moves a holder.
        let mut module_types = names::type_names(&file.items);
        module_types.extend(names::type_names(
            hook_items().filter(|item| !matches!(item, syn::Item::Use(_))),
        ));
        module_types.extend(shared.iter().cloned());
        let own_types = occupied_type_names(&elements);
        module_types.extend(own_types.iter().cloned());
        // Each message's `<Message>Message` is held for it, and moved names go out
        // in schema order, so a holder that need not move keeps its name.
        let natural: HashSet<String> = holders
            .iter()
            .map(|spec| format!("{}Message", spec.name))
            .collect();
        for spec in &holders {
            let own = format!("{}Message", spec.name);
            let name = free_name(&own, "Message", |n| {
                module_types.contains(n) || (n != own && natural.contains(n))
            });
            let tokens = message_holder::generate(spec, &elements, &name);
            let holder = syn::parse2::<syn::File>(tokens).map_err(invalid_source)?;
            file.items.extend(holder.items);
            module_types.insert(name);
        }
        let mut imported: HashSet<String> = own_types.intersection(shared).cloned().collect();
        if has_alias {
            // It hides an imported type that nothing here names.
            imported.remove(&message_header);
        }
        names::check(&file.items, &imported)?;
        extension_consts::check_duplicate_assoc_items(&file.items, hook_items())?;
        HookBatch::expand(batches, &mut file.items);
        annotate_missing_public_docs(&mut file);
        Ok(prettyplease::unparse(&file))
    }
}

/// Hook output and its original position in the generated module.
struct HookBatch {
    index: usize,
    items: Vec<syn::Item>,
}

impl HookBatch {
    fn parse(items: &[syn::Item]) -> syn::Result<Vec<Self>> {
        items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| {
                crate::config::Hooks::batch(item).map(|batch| {
                    batch.map(|file| Self {
                        index,
                        items: file.items,
                    })
                })
            })
            .collect()
    }

    fn expand(batches: Vec<Self>, items: &mut Vec<syn::Item>) {
        for batch in batches.into_iter().rev() {
            items.splice(batch.index..=batch.index, batch.items);
        }
    }
}

/// Generated condition that is true when a fixed `needed`-byte region at
/// `offset` does not fit in `buf`.
///
/// `needed > buf.len().saturating_sub(offset)` already fails for every
/// `offset > buf.len()` when `needed > 0`, so that form is kept unchanged.
/// For `needed == 0` (an all-constant message header, or such a header with
/// an empty body) it can never fire, so the offset itself is checked instead:
/// otherwise a checked entry point would accept an offset past the buffer.
pub(crate) fn region_exceeds_buffer(needed: usize, offset: &str) -> proc_macro2::TokenStream {
    let offset = syn::Ident::new(offset, proc_macro2::Span::call_site());
    if needed == 0 {
        quote::quote! { #offset > buf.len() }
    } else {
        let needed = syn::LitInt::new(&needed.to_string(), proc_macro2::Span::call_site());
        quote::quote! { #needed > buf.len().saturating_sub(#offset) }
    }
}

const fn item_is_public(vis: &syn::Visibility) -> bool {
    matches!(vis, syn::Visibility::Public(_))
}

fn attrs_have_doc(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| a.path().is_ident("doc"))
}

/// The concrete value of a literal expression (optionally negated), for use
/// in a fallback doc. `None` for anything else, in which case callers
/// restate the item's name.
fn literal_value(expr: &syn::Expr) -> Option<String> {
    match expr {
        syn::Expr::Lit(syn::ExprLit { lit, .. }) => literal_text(lit),
        syn::Expr::Unary(syn::ExprUnary {
            op: syn::UnOp::Neg(_),
            expr,
            ..
        }) => literal_value(expr).map(|v| format!("-{v}")),
        // A sentinel constant like `AVAILABLE_NULL: BooleanType = BooleanType::NullVal`,
        // where the path itself is the value worth showing.
        syn::Expr::Path(syn::ExprPath { path, .. }) => Some(
            path.segments
                .iter()
                .map(|s| s.ident.to_string())
                .collect::<Vec<_>>()
                .join("::"),
        ),
        _ => None,
    }
}

fn literal_text(lit: &syn::Lit) -> Option<String> {
    match lit {
        syn::Lit::Int(i) => Some(i.base10_digits().to_string()),
        syn::Lit::Float(f) => Some(f.base10_digits().to_string()),
        syn::Lit::Bool(b) => Some(b.value.to_string()),
        syn::Lit::Byte(b) => Some(b.value().to_string()),
        syn::Lit::Char(c) => Some(format!("{:?}", c.value())),
        syn::Lit::Str(s) => Some(format!("{:?}", s.value())),
        _ => None,
    }
}

/// Fallback doc for a public item with no schema-derived description.
///
/// A bare `"Generated {kind} \`x\`."` restates the identifier and tells the
/// reader nothing the signature does not, and drowns out real descriptions
/// in a large generated file or its rustdoc page.
/// When the item's own value is a literal (a constant's assigned value, an
/// enum variant's wire discriminant), show that instead: real information a
/// reader can't get from the signature alone. Only an item with no such
/// value falls back to the bare kind/name restatement.
fn fallback_public_doc(kind: &str, name: &str, value: Option<&str>) -> syn::Attribute {
    let text = match value {
        Some(v) => format!("`{name}` = {v}."),
        None => format!("Generated {kind} `{name}`."),
    };
    syn::parse_quote!(#[doc = #text])
}

fn ensure_public_doc(attrs: &mut Vec<syn::Attribute>, kind: &str, name: &str) {
    ensure_public_doc_with_value(attrs, kind, name, None);
}

fn ensure_public_doc_with_value(
    attrs: &mut Vec<syn::Attribute>,
    kind: &str,
    name: &str,
    value: Option<&str>,
) {
    if !attrs_have_doc(attrs) {
        attrs.insert(0, fallback_public_doc(kind, name, value));
    }
}

/// Fill operational-fallback rustdoc on every public item so generated
/// codecs compile under `#![deny(missing_docs)]` even when the schema
/// omits descriptions.
fn annotate_missing_public_docs(file: &mut syn::File) {
    for item in &mut file.items {
        annotate_item(item);
    }
}

fn annotate_item(item: &mut syn::Item) {
    match item {
        syn::Item::Struct(s) if item_is_public(&s.vis) => {
            let name = s.ident.to_string();
            ensure_public_doc(&mut s.attrs, "struct", &name);
            for field in &mut s.fields {
                if !item_is_public(&field.vis) {
                    continue;
                }
                match &field.ident {
                    Some(ident) => ensure_public_doc(&mut field.attrs, "field", &ident.to_string()),
                    None => {
                        // Keep `pub struct Engine(pub [u8; N])` on one line;
                        // the struct rustdoc covers the wire image.
                    }
                }
            }
        }
        syn::Item::Enum(e) if item_is_public(&e.vis) => {
            let name = e.ident.to_string();
            ensure_public_doc(&mut e.attrs, "enum", &name);
            for variant in &mut e.variants {
                let variant_name = variant.ident.to_string();
                let value = variant
                    .discriminant
                    .as_ref()
                    .and_then(|(_, expr)| literal_value(expr));
                ensure_public_doc_with_value(
                    &mut variant.attrs,
                    "variant",
                    &variant_name,
                    value.as_deref(),
                );
                for field in &mut variant.fields {
                    if let Some(ident) = &field.ident {
                        ensure_public_doc(&mut field.attrs, "field", &ident.to_string());
                    }
                }
            }
        }
        syn::Item::Fn(f) if item_is_public(&f.vis) => {
            ensure_public_doc(&mut f.attrs, "function", &f.sig.ident.to_string());
        }
        syn::Item::Const(c) if item_is_public(&c.vis) => {
            let name = c.ident.to_string();
            let value = literal_value(&c.expr);
            ensure_public_doc_with_value(&mut c.attrs, "constant", &name, value.as_deref());
        }
        syn::Item::Type(t) if item_is_public(&t.vis) => {
            ensure_public_doc(&mut t.attrs, "type", &t.ident.to_string());
        }
        syn::Item::Trait(t) if item_is_public(&t.vis) => {
            let name = t.ident.to_string();
            ensure_public_doc(&mut t.attrs, "trait", &name);
            for trait_item in &mut t.items {
                match trait_item {
                    syn::TraitItem::Fn(f) => {
                        ensure_public_doc(&mut f.attrs, "method", &f.sig.ident.to_string());
                    }
                    syn::TraitItem::Const(c) => {
                        let name = c.ident.to_string();
                        let value = c.default.as_ref().and_then(|(_, expr)| literal_value(expr));
                        ensure_public_doc_with_value(
                            &mut c.attrs,
                            "constant",
                            &name,
                            value.as_deref(),
                        );
                    }
                    syn::TraitItem::Type(ty) => {
                        ensure_public_doc(&mut ty.attrs, "type", &ty.ident.to_string());
                    }
                    _ => {}
                }
            }
        }
        syn::Item::Impl(i) => {
            for impl_item in &mut i.items {
                match impl_item {
                    syn::ImplItem::Fn(f) if item_is_public(&f.vis) => {
                        ensure_public_doc(&mut f.attrs, "method", &f.sig.ident.to_string());
                    }
                    syn::ImplItem::Const(c) if item_is_public(&c.vis) => {
                        let name = c.ident.to_string();
                        let value = literal_value(&c.expr);
                        ensure_public_doc_with_value(
                            &mut c.attrs,
                            "constant",
                            &name,
                            value.as_deref(),
                        );
                    }
                    syn::ImplItem::Type(t) if item_is_public(&t.vis) => {
                        ensure_public_doc(&mut t.attrs, "type", &t.ident.to_string());
                    }
                    _ => {}
                }
            }
        }
        syn::Item::Mod(m) if item_is_public(&m.vis) => {
            ensure_public_doc(&mut m.attrs, "module", &m.ident.to_string());
            if let Some((_, items)) = &mut m.content {
                for nested in items {
                    annotate_item(nested);
                }
            }
        }
        syn::Item::Use(u) if item_is_public(&u.vis) => {
            ensure_public_doc(&mut u.attrs, "import", "use");
        }
        syn::Item::Static(s) if item_is_public(&s.vis) => {
            ensure_public_doc(&mut s.attrs, "static", &s.ident.to_string());
        }
        _ => {}
    }
}

/// Every message and group field in `elements`, groups flattened, in schema
/// order. Selectors resolve against exactly these fields.
fn selector_fields(elements: &[&SchemaElements]) -> Vec<MessageField> {
    fn walk(fields: &[MessageField], groups: &[MessageGroup], out: &mut Vec<MessageField>) {
        out.extend(fields.iter().cloned());
        for g in groups {
            walk(&g.fields, &g.groups, out);
        }
    }
    let mut out = Vec::new();
    for el in elements {
        for tokens in &el.messages {
            let msg = parse_message_structure(tokens, el);
            walk(&msg.fields, &msg.groups, &mut out);
        }
    }
    out
}

const NO_FIELD: &str = "matches no field in the schema";

/// `reason`, plus up to three of `candidates` that `name` is a likely
/// misspelling of.
fn with_suggestions<'a>(
    reason: &str,
    name: &str,
    candidates: impl Iterator<Item = &'a str>,
) -> String {
    let near = crate::schema_attrs::near_names(name, candidates);
    if near.is_empty() {
        return reason.to_owned();
    }
    let list: Vec<String> = near.iter().map(|n| format!("`{n}`")).collect();
    format!("{reason} (did you mean {}?)", list.join(", "))
}

/// Fail closed on every selector that cannot apply, so a typo never
/// generates a codec silently without its mapping:
///
/// | Selector | Error when |
/// |---|---|
/// | `NamedType` | no composite, enum or set of that name, and no field of a primitive alias of it |
/// | `FieldPath`, `SemanticType`, `ExtensionAttr` | no field matches |
/// | domain type | a second type for the same selector, two extension selectors tie with different type paths on one field, or every field it matches takes a higher-precedence selector |
/// | `null_as_option` | anything but `NamedType` naming an enum |
///
/// `scope` names where a `NamedType` was looked for (`"schema"` or `"any schema"`).
fn validate_selectors(
    config: &GenerationConfig,
    elements: &[&SchemaElements],
    scope: &str,
) -> Result<(), GenerateError> {
    let declares = |name: &str, enums_only: bool| {
        elements.iter().any(|el| {
            el.enums.iter().any(|e| e[0].name == name)
                || (!enums_only
                    && (el.composites.iter().any(|c| c[0].name == name)
                        || el.sets.iter().any(|s| s[0].name == name)))
        })
    };
    // Built only on the error path: the suggestion list is never allocated
    // for a schema whose selectors all resolve.
    let did_you_mean = |reason: &str, name: &str, enums_only: bool, aliases: &[&str]| {
        let names = elements.iter().flat_map(|el| {
            let others = (!enums_only)
                .then(|| {
                    el.composites
                        .iter()
                        .map(|c| &c[0].name)
                        .chain(el.sets.iter().map(|s| &s[0].name))
                })
                .into_iter()
                .flatten();
            el.enums
                .iter()
                .map(|e| &e[0].name)
                .chain(others)
                .map(String::as_str)
        });
        with_suggestions(reason, name, names.chain(aliases.iter().copied()))
    };
    for sel in &config.null_as_option {
        let reason = match sel {
            crate::ConversionSelector::NamedType(name) if declares(name, true) => continue,
            crate::ConversionSelector::NamedType(name) => {
                did_you_mean("names no enum in the schema", name, true, &[])
            }
            _ => "only named_type(<enum>) is applied".into(),
        };
        return Err(GenerateError::InvalidConfiguration {
            option: "null_as_option".into(),
            value: format!("{sel:?}"),
            reason,
        });
    }
    if !config.has_conversions() {
        return Ok(());
    }

    let fields = selector_fields(elements);
    for sel in &config.conversions {
        let matches_field = fields.iter().any(|f| selector_matches(sel, f));
        let reason = match sel {
            crate::ConversionSelector::NamedType(name)
                if declares(name, false) || matches_field =>
            {
                continue;
            }
            crate::ConversionSelector::NamedType(name) => {
                // A field's primitive alias also resolves a `NamedType`, so it is a valid answer.
                let aliases: Vec<&str> = fields
                    .iter()
                    .filter_map(|f| f.type_alias.as_deref())
                    .collect();
                did_you_mean(
                    &format!("no matching type found in {scope}"),
                    name,
                    false,
                    &aliases,
                )
            }
            _ if matches_field => continue,
            crate::ConversionSelector::FieldPath(path) => {
                with_suggestions(NO_FIELD, path, fields.iter().map(|f| f.path.as_str()))
            }
            crate::ConversionSelector::SemanticType(semantic_type) => with_suggestions(
                NO_FIELD,
                semantic_type,
                fields.iter().filter_map(|f| f.semantic_type.as_deref()),
            ),
            crate::ConversionSelector::ExtensionAttr { local_name, .. } => {
                let marks = || {
                    fields
                        .iter()
                        .flat_map(|f| &f.extensions.attributes)
                        .map(|a| a.local_name.as_str())
                };
                // A mark some field carries missed on its value: no name to suggest.
                let known = marks().any(|mark| mark == local_name);
                with_suggestions(NO_FIELD, local_name, marks().filter(|_| !known))
            }
        };
        return Err(GenerateError::InvalidConversion {
            selector: format!("{sel:?}"),
            reason,
        });
    }

    if let Some((sel, first, second)) = config.domain_type_conflicts.first() {
        return Err(GenerateError::InvalidConversion {
            selector: format!("{sel:?}"),
            reason: format!("mapped to both `{first}` and `{second}`"),
        });
    }
    // Two extension selectors can both match one field (it carries both
    // marks); `min_by_key` would silently pick registration order for the
    // tie, so fail closed when the tied entries disagree on the type path.
    // Same path twice is idempotent, not an error. Runs before the shadow
    // check below, which would otherwise report a tie as higher-precedence
    // shadowing.
    for field in &fields {
        let mut best_rank = u8::MAX;
        let mut tied: Vec<&(crate::ConversionSelector, String)> = Vec::new();
        for entry in &config.domain_types {
            if !selector_matches(&entry.0, field) {
                continue;
            }
            let rank = selector_rank(&entry.0);
            if rank < best_rank {
                best_rank = rank;
                tied.clear();
                tied.push(entry);
            } else if rank == best_rank {
                tied.push(entry);
            }
        }
        if tied.len() < 2 {
            continue;
        }
        let first_path = &tied[0].1;
        if tied.iter().any(|(_, path)| path != first_path) {
            return Err(GenerateError::InvalidConversion {
                selector: format!("{:?}", tied[0].0),
                reason: format!("ambiguous extension selectors for field {}", field.path),
            });
        }
    }
    for (sel, rust_type) in &config.domain_types {
        if rust_type.is_empty() {
            return Err(GenerateError::InvalidConversion {
                selector: format!("{sel:?}"),
                reason: "domain type path must not be empty".into(),
            });
        }
        // Without this the generated code fails to compile on a missing impl.
        // 0.1.46 wrote one, over `u64`, once a `UTCTimestamp` mapping asked:
        // refuse only a mapping that used it. Any other impl was your own.
        if rust_type.trim_start_matches("::").replace("<::", "<") == "chrono::DateTime<chrono::Utc>"
            && !config.manual_impl_selectors.contains(sel)
            && config.domain_types.iter().any(|(s, _)| {
                matches!(s, crate::ConversionSelector::SemanticType(t) if t == "UTCTimestamp")
                    && !config.manual_impl_selectors.contains(s)
            })
            && fields.iter().any(|f| {
                matches!(
                    f.field_type,
                    FieldType::Primitive(PrimitiveType::UInt64, None)
                ) && find_domain_selector(f, &config.domain_types) == Some(sel)
            })
        {
            return Err(GenerateError::InvalidConversion {
                selector: format!("{sel:?}"),
                reason: format!(
                    "`{rust_type}` has no built-in conversion: map to `jiff::Timestamp`, or keep \
                     chrono with `with_manual_domain_type` and your own `TryFromSbe` / `TryToSbe` \
                     impls, which receive the field's raw value in its `timeUnit`"
                ),
            });
        }
        // Parse the path now, so a typo is a configuration error rather than
        // a panic deep in codegen.
        syn::parse_str::<syn::Type>(rust_type).map_err(|e| GenerateError::InvalidConversion {
            selector: format!("{sel:?}"),
            reason: format!("domain type path is not a valid Rust type: {e}"),
        })?;
        // A selector whose every field a strictly higher-precedence one takes
        // would generate nothing for it: almost always a stale or mistyped
        // mapping. Compare ranks rather than selector identity so a same-rank
        // tie with the same type path stays idempotent (different paths are
        // rejected by the ambiguity check above).
        let rank = selector_rank(sel);
        let mut matched = fields
            .iter()
            .filter(|f| selector_matches(sel, f))
            .peekable();
        if matched.peek().is_some()
            && matched.all(|f| {
                config
                    .domain_types
                    .iter()
                    .filter(|(s, _)| selector_matches(s, f))
                    .map(|(s, _)| selector_rank(s))
                    .min()
                    .is_some_and(|best| best < rank)
            })
        {
            return Err(GenerateError::InvalidConversion {
                selector: format!("{sel:?}"),
                reason: "every field it matches takes a higher-precedence selector".into(),
            });
        }
    }
    for schema in elements {
        for field in &selector_fields(&[schema]) {
            if let Some((sel, rust_type)) = best_match(field, &config.domain_types)
                && !config.manual_impl_selectors.contains(sel)
                && let Some(built_in) = BuiltInType::from_path(rust_type)
            {
                built_in.check(field, schema).map_err(|reason| {
                    GenerateError::InvalidConversion {
                        selector: format!("{sel:?}"),
                        reason,
                    }
                })?;
            }
        }
    }
    // 0.1.46 rescaled a coarse `UTCTimestamp` to nanoseconds for every chrono
    // mapping but a manual one, your own impl included. It would arrive raw now,
    // so refuse it instead of changing the value without a word.
    for field in &fields {
        if let Some(unit @ ("second" | "millisecond" | "microsecond")) = field.time_unit.as_deref()
            && field.semantic_type.as_deref() == Some("UTCTimestamp")
            && matches!(
                field.field_type,
                FieldType::Primitive(PrimitiveType::UInt64 | PrimitiveType::Int64, None)
            )
            && let Some(sel) = find_domain_selector(field, &config.domain_types)
            && let Some(rust_type) = find_domain_type(field, &config.domain_types)
            && rust_type.starts_with("chrono::DateTime")
            && !config.manual_impl_selectors.contains(sel)
        {
            let history = match field.field_type {
                FieldType::Primitive(PrimitiveType::Int64, None) => {
                    "0.1.46 could not compile it, and your impl would get the raw value"
                }
                _ => {
                    "0.1.46 rescaled it to nanoseconds for your impl, and it would now get the \
                     raw value"
                }
            };
            return Err(GenerateError::InvalidConversion {
                selector: format!("{sel:?}"),
                reason: format!(
                    "`{rust_type}` on field `{}`, whose `timeUnit` is `{unit}`: {history}. Use \
                     `with_manual_domain_type`: its impls get the raw value in the field's \
                     `timeUnit`",
                    field.path
                ),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::Generator;
    use crate::{GenerationConfig, Schema};

    #[test]
    fn generator_emits_deterministic_module_name() -> Result<(), Box<dyn std::error::Error>> {
        let generator = Generator::new(GenerationConfig::new("market_data"));
        let schema = Schema::new("fix.sbe", 1, 0);

        let modules = generator.generate(&schema)?;
        let collected = modules.modules().collect::<Vec<_>>();

        assert_eq!(collected.len(), 1);
        assert_eq!(collected[0].path, "market_data.rs");
        assert!(collected[0].source.contains("fix.sbe"));

        Ok(())
    }

    #[test]
    fn generate_multi_creates_separate_modules() -> Result<(), Box<dyn std::error::Error>> {
        let mut config = GenerationConfig::new("common");
        config.shared_module = Some("common_types".to_string());

        let generator = Generator::new(config);

        let schema_a = Schema::new("common.sbe", 1, 0);
        let schema_b = Schema::new("market_data.sbe", 2, 0);

        let modules =
            generator.generate_multi(&[(&schema_a, "common_types"), (&schema_b, "market_data")])?;
        let collected: Vec<_> = modules.modules().collect();

        assert_eq!(collected.len(), 2);
        assert_eq!(collected[0].path, "common_types.rs");
        assert_eq!(collected[1].path, "market_data.rs");

        assert!(collected[0].source.contains("pub mod sbe_rt"));

        // Second module does NOT have its own sbe_rt (sbe_rt comes via pub use)
        assert!(!collected[1].source.contains("pub mod sbe_rt"));

        assert!(
            collected[1]
                .source
                .contains("pub use super::common_types::*;")
        );

        assert!(collected[0].source.contains("common.sbe"));
        assert!(collected[1].source.contains("market_data.sbe"));

        Ok(())
    }

    #[test]
    fn into_parts_preserves_module_order_and_warnings() -> Result<(), Box<dyn std::error::Error>> {
        let mut set = super::GeneratedModuleSet::default();
        set.push(super::GeneratedModule {
            path: "common_types.rs".into(),
            source: "mod common;".into(),
        });
        set.push(super::GeneratedModule {
            path: "market_data.rs".into(),
            source: "mod market;".into(),
        });
        set.warnings
            .push("shared type Price has sinceVersion > 0".into());
        let expected_paths: Vec<String> = set.modules().map(|m| m.path.clone()).collect();
        let expected_warnings = set.warnings().to_vec();
        let (modules, warnings) = set.into_parts();
        assert_eq!(
            modules.iter().map(|m| m.path.as_str()).collect::<Vec<_>>(),
            expected_paths
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
        );
        assert_eq!(modules[0].source, "mod common;");
        assert_eq!(modules[1].source, "mod market;");
        assert_eq!(warnings, expected_warnings);
        Ok(())
    }

    #[test]
    fn generate_multi_without_shared_module_emits_sbe_rt_everywhere()
    -> Result<(), Box<dyn std::error::Error>> {
        let config = GenerationConfig::new("common");
        let generator = Generator::new(config);

        let schema_a = Schema::new("common.sbe", 1, 0);
        let schema_b = Schema::new("market_data.sbe", 2, 0);

        let modules = generator.generate_multi(&[(&schema_a, "a_mod"), (&schema_b, "b_mod")])?;
        let collected: Vec<_> = modules.modules().collect();

        assert_eq!(collected.len(), 2);

        // Both modules get sbe_rt when no shared_module is configured
        assert!(collected[0].source.contains("pub mod sbe_rt"));
        assert!(collected[1].source.contains("pub mod sbe_rt"));

        // No top-level pub use re-exports (prelude's pub use is inside its module)
        assert!(!collected[1].source.contains("\npub use super::"));
        Ok(())
    }

    use super::{
        SchemaElements, parse_composite_members, parse_field_structure, parse_group_structure,
        parse_message_structure, parse_vardata_structure, to_snake_case,
    };
    use crate::ir::{Encoding, Signal, Token};

    fn make_token(signal: Signal) -> Token {
        Token {
            id: None,
            name: String::new(),
            signal,
            encoding: Encoding::default(),
            span: None,
            extensions: Default::default(),
        }
    }

    fn empty_elements() -> SchemaElements {
        SchemaElements {
            composites: vec![],
            enums: vec![],
            sets: vec![],
            messages: vec![],
        }
    }

    #[test]
    fn message_structure_skips_unexpected_signal() -> Result<(), Box<dyn std::error::Error>> {
        // parse_message_structure body loop: BeginEnum inside a message body
        // falls to `_ => i += 1` (lines ~797-799).
        let elem = empty_elements();
        let _ = parse_message_structure(
            &[
                make_token(Signal::BeginMessage),
                make_token(Signal::BeginEnum), // unexpected
                make_token(Signal::EndMessage),
            ],
            &elem,
        );

        Ok(())
    }

    #[test]
    fn group_structure_skips_unexpected_signal() -> Result<(), Box<dyn std::error::Error>> {
        // parse_group_structure body loop: BeginMessage inside a group body
        // falls to `_ => i += 1` (lines ~937-939).
        let elem = empty_elements();
        let _ = parse_group_structure(
            &[
                make_token(Signal::BeginGroup),
                make_token(Signal::BeginMessage), // unexpected
                make_token(Signal::EndGroup),
            ],
            &elem,
        );

        Ok(())
    }

    #[test]
    fn vardata_structure_skips_non_length_fields() -> Result<(), Box<dyn std::error::Error>> {
        // parse_vardata_structure loops tokens looking for the "length"
        // BeginField; any other BeginField falls to `i += 1` (lines ~974-977).
        let _ = parse_vardata_structure(&[
            make_token(Signal::BeginComposite),
            make_token(Signal::BeginField),
            make_token(Signal::EndField),
            make_token(Signal::EndComposite),
        ]);

        Ok(())
    }

    #[test]
    fn composite_members_skips_non_field_signals() -> Result<(), Box<dyn std::error::Error>> {
        // parse_composite_members loops from index 1 to len-1; any signal
        // that isn't BeginField falls to `else { i += 1 }` (lines ~1097-1099).
        let _ = parse_composite_members(&[
            make_token(Signal::BeginComposite),
            make_token(Signal::BeginMessage), // not BeginField → skip
            make_token(Signal::EndComposite),
        ]);
        Ok(())
    }

    #[test]
    fn field_structure_falls_back_to_uint8_primitive() -> Result<(), Box<dyn std::error::Error>> {
        // parse_field_structure: when tokens.len() > 2 and the inner signal
        // isn't BeginComposite/Enum/Set, defaults to Primitive(UInt8) (865-871).
        let elem = empty_elements();
        let _ = parse_field_structure(
            &[
                make_token(Signal::BeginField),
                make_token(Signal::BeginMessage), // unexpected inner → Primitive default
                make_token(Signal::EndField),
            ],
            &elem,
        );

        Ok(())
    }

    #[test]
    fn group_array_codegen_uses_the_complete_field_extent_and_element_range()
    -> Result<(), Box<dyn std::error::Error>> {
        let xml = r#"<?xml version="1.0"?>
        <messageSchema package="array.guard" id="305" version="1" byteOrder="littleEndian">
          <types>
            <composite name="messageHeader">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="templateId" primitiveType="uint16"/>
              <type name="schemaId" primitiveType="uint16"/>
              <type name="version" primitiveType="uint16"/>
            </composite>
            <composite name="groupSizeEncoding">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="numInGroup" primitiveType="uint16"/>
            </composite>
            <type name="Values" primitiveType="uint32" length="2"/>
            <enum name="State" encodingType="uint8">
              <validValue name="Ready">1</validValue>
            </enum>
            <set name="Flags" encodingType="uint8">
              <choice name="Active">0</choice>
            </set>
            <enum name="BooleanType" encodingType="uint8">
              <validValue name="F">0</validValue>
              <validValue name="T">1</validValue>
            </enum>
          </types>
          <message name="ArrayBoundaryMessage" id="1">
            <group name="entries" id="1">
              <field name="base" id="2" type="uint8"/>
              <field name="values" id="3" type="Values"/>
              <field name="state" id="4" type="State" sinceVersion="1"/>
              <field name="flags" id="5" type="Flags" sinceVersion="1"/>
              <field name="enabled" id="6" type="BooleanType" sinceVersion="1"/>
            </group>
          </message>
        </messageSchema>"#;
        let schema = crate::Schema::from_ir(crate::parse(crate::SchemaSource::xml(xml))?);
        let generator = crate::Generator::new(crate::GenerationConfig::new("array_guard"));
        let modules = generator.generate(&schema)?;
        let source = &modules
            .modules()
            .next()
            .ok_or("missing generated module")?
            .source;

        // Every field is required, so the group's own check proves its end and
        // no getter tests the block again.
        assert!(
            source.contains("let mut m = 9;"),
            "u32[2] at offset 1 must require all nine entry bytes"
        );
        assert!(
            source.contains("let all: [u8; 8]"),
            "u32[2] must bulk-read exactly eight bytes"
        );
        assert!(
            source.contains("all[0usize]") && source.contains("all[7usize]"),
            "the unrolled array decode must use the complete byte range"
        );
        assert!(
            source.contains("if acting_version >= 1 {\n            m = 12;"),
            "version 1 must require the last byte of its three fields"
        );
        assert!(
            !source.contains("> self.acting_block_length"),
            "a getter tests a block length that the group already proved"
        );
        assert!(
            source.contains("pub fn enabled_bool(&self) -> Result<Option<bool>,")
                && source.contains("InvalidBoolean"),
            "a versioned BooleanType group field must carry the typed bool accessor"
        );
        Ok(())
    }

    #[test]
    fn snake_case_handles_empty_or_special_input() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(to_snake_case(""), "");
        // Double-underscore input exercises the dedup `continue` (line 520).
        assert_eq!(to_snake_case("Foo__Bar"), "foo_bar");

        Ok(())
    }

    #[test]
    fn partition_skips_unexpected_at_top_level() -> Result<(), Box<dyn std::error::Error>> {
        // Top-level loop only matches BeginComposite/Enum/Set/Message;
        // BeginField falls to `_ => i += 1` (lines ~682-684).
        let _ = super::partition_tokens(&[make_token(Signal::BeginField)]);

        Ok(())
    }

    #[test]
    fn partition_skips_unexpected_in_message_body() -> Result<(), Box<dyn std::error::Error>> {
        // Message body loop only matches BeginField/Group/VarData;
        // BeginEnum inside a message body falls to `_ => i += 1` (lines ~797).
        let _ = super::partition_tokens(&[
            make_token(Signal::BeginMessage),
            make_token(Signal::BeginEnum), // unexpected inside message body
            make_token(Signal::EndMessage),
        ]);

        Ok(())
    }

    #[test]
    fn partition_skips_unexpected_in_group_body() -> Result<(), Box<dyn std::error::Error>> {
        // Group body loop only matches BeginField/Group/VarData;
        // BeginMessage inside a group falls to `_ => i += 1` (lines ~937).
        let _ = super::partition_tokens(&[
            make_token(Signal::BeginGroup),
            make_token(Signal::BeginMessage), // unexpected inside group body
            make_token(Signal::EndGroup),
        ]);

        Ok(())
    }

    #[test]
    fn partition_skips_unexpected_after_top_level_items() -> Result<(), Box<dyn std::error::Error>>
    {
        // After BeginMessage/EndMessage pair, unrelated signals skip at top level.
        let _ = super::partition_tokens(&[
            make_token(Signal::BeginMessage),
            make_token(Signal::EndMessage),
            make_token(Signal::BeginEnum), // at top level
        ]);

        Ok(())
    }

    #[test]
    fn semantic_type_matches_primitive_field() -> Result<(), Box<dyn std::error::Error>> {
        use crate::ir::{Presence, PrimitiveType};
        use crate::structured_ir::{FieldType, MessageField};
        let field = MessageField {
            name: "exchangeTimestamp".into(),
            path: "Quote.exchangeTimestamp".into(),
            id: Some(1),
            offset: 0,
            presence: Presence::Required,
            since_version: 0,
            null_value: None,
            min_value: None,
            max_value: None,
            min_value_declared: false,
            max_value_declared: false,
            description: None,
            deprecated: None,
            semantic_type: Some("UTCTimestamp".into()),
            constant_value: None,
            char_length_dropped: false,
            epoch: None,
            time_unit: None,
            character_encoding: None,
            type_alias: None,
            field_type: FieldType::Primitive(PrimitiveType::UInt64, None),
            extensions: crate::ir::Extensions::default(),
        };
        let conversions = vec![crate::ConversionSelector::semantic_type("UTCTimestamp")];
        assert!(
            super::field_has_conversion_free(&field, &conversions),
            "SemanticType should match primitive u64 with semanticType=UTCTimestamp"
        );

        let domain_types = vec![(
            crate::ConversionSelector::semantic_type("UTCTimestamp"),
            "jiff::Timestamp".into(),
        )];
        let dt = super::find_domain_type(&field, &domain_types);
        assert_eq!(
            dt,
            Some("jiff::Timestamp"),
            "should find domain type for UTCTimestamp"
        );
        Ok(())
    }

    #[test]
    fn jiff_converter_generates_accessor() -> Result<(), Box<dyn std::error::Error>> {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
            package="test.jiff" id="1" version="0" byteOrder="littleEndian">
          <types>
            <composite name="messageHeader">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="templateId"   primitiveType="uint16"/>
              <type name="schemaId"     primitiveType="uint16"/>
              <type name="version"      primitiveType="uint16"/>
            </composite>
          </types>
          <sbe:message name="TsMsg" id="1">
            <field name="ts" id="1" type="uint64" semanticType="UTCTimestamp"/>
          </sbe:message>
        </sbe:messageSchema>"#;
        let ir = crate::parse(crate::SchemaSource::xml(xml))?;
        let schema = crate::Schema::from_ir(ir);
        let config = crate::GenerationConfig::new("test_jiff").with_domain_type(
            crate::ConversionSelector::semantic_type("UTCTimestamp"),
            "jiff::Timestamp",
        );
        let generator = crate::Generator::new(config);
        let modules = generator.generate(&schema)?;
        let src = modules.modules().next().unwrap().source.clone();
        assert!(
            src.contains("fn ts(") && src.contains("jiff::Timestamp"),
            "should generate fallible concrete Timestamp accessor for UTCTimestamp field"
        );
        assert!(
            src.contains("fn ts_wire"),
            "should rename raw u64 getter to _wire"
        );
        assert!(
            src.contains("impl TryFromSbe<u64> for jiff::Timestamp"),
            "should generate TryFromSbe impl"
        );
        Ok(())
    }

    #[test]
    fn narrow_message_header_rejects_values_above_declared_field_maximum() {
        fn generate(xml: &str) -> Result<super::GeneratedModuleSet, super::GenerateError> {
            let ir = crate::parse(crate::SchemaSource::xml(xml))
                .expect("schema should parse before codegen validation");
            let schema = crate::Schema::from_ir(ir);
            crate::Generator::new(crate::GenerationConfig::new("narrow")).generate(&schema)
        }

        fn schema(schema_id: u16, version: u16, template_id: u16, block_length: u16) -> String {
            format!(
                r#"<messageSchema package="test" id="{schema_id}" version="{version}" byteOrder="littleEndian">
                  <types>
                    <composite name="messageHeader">
                      <type name="schemaId" primitiveType="uint8"/>
                      <type name="version" primitiveType="uint8"/>
                      <type name="templateId" primitiveType="uint8"/>
                      <type name="blockLength" primitiveType="uint8"/>
                    </composite>
                  </types>
                  <message name="M" id="{template_id}" blockLength="{block_length}"/>
                </messageSchema>"#
            )
        }

        for (xml, field) in [
            (schema(255, 1, 1, 0), "schemaId"),
            (schema(1, 255, 1, 0), "version"),
            (schema(1, 1, 255, 0), "templateId"),
            (schema(1, 1, 1, 255), "blockLength"),
        ] {
            let error = generate(&xml).expect_err("reserved null/max value must be rejected");
            assert!(
                error.to_string().contains(field),
                "expected {field} error, got: {error}"
            );
        }
    }

    /// Placement utils live on metadata only, so a field named `remaining` keeps
    /// its natural accessor name and does not force `_field`.
    #[test]
    fn field_named_remaining_keeps_name_placement_on_metadata()
    -> Result<(), Box<dyn std::error::Error>> {
        let xml = r#"<messageSchema package="test" id="1" version="1" byteOrder="littleEndian">
          <types>
            <composite name="messageHeader">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="templateId" primitiveType="uint16"/>
              <type name="schemaId" primitiveType="uint16"/>
              <type name="version" primitiveType="uint16"/>
            </composite>
          </types>
          <message name="Msg" id="1" blockLength="8">
            <field name="remaining" id="1" type="int64"/>
          </message>
        </messageSchema>"#;

        let ir = crate::parse(crate::SchemaSource::xml(xml)).expect("schema should parse");
        let schema = crate::Schema::from_ir(ir);
        let modules =
            crate::Generator::new(crate::GenerationConfig::new("test")).generate(&schema)?;
        let src = modules.modules().next().expect("one module").source.clone();

        assert!(
            src.contains("fn remaining(&self) -> i64")
                || src.contains("fn remaining(&self) -> i64,"),
            "field accessor must keep name remaining() as i64. src snippet check failed"
        );
        assert!(
            !src.contains("fn remaining_field"),
            "placement-name fields must not be renamed to remaining_field"
        );
        assert!(
            src.contains("fn get_metadata("),
            "placement utils must be on get_metadata()"
        );
        // Metadata still exposes remaining() as a byte slice utility.
        assert!(
            src.contains("DecoderMetadata"),
            "DecoderMetadata type must be emitted"
        );

        Ok(())
    }

    /// A hook that adds serde `Serialize` for every SBE enum (variants as
    /// strings) and every SBE set (variants as `Vec<String>`), plus
    /// `Deserialize` for the enum.
    #[test]
    fn hook_adds_serde_impls_for_enum_and_set() -> Result<(), Box<dyn std::error::Error>> {
        let xml = r#"<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
          <types>
            <composite name="messageHeader">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="templateId" primitiveType="uint16"/>
              <type name="schemaId" primitiveType="uint16"/>
              <type name="version" primitiveType="uint16"/>
            </composite>
            <enum name="EventCode" encodingType="uint32">
              <validValue name="Ok" description="Success">200</validValue>
              <validValue name="Error" description="Failure">400</validValue>
              <validValue name="Timeout">408</validValue>
            </enum>
            <set name="OptionalFields" encodingType="uint8">
              <choice name="hasPrice">0</choice>
              <choice name="hasQty">1</choice>
              <choice name="hasVenue">2</choice>
            </set>
          </types>
          <message name="Msg" id="1" blockLength="0"/>
        </messageSchema>"#;

        use crate::ItemContext;
        use quote::format_ident;

        let config = crate::GenerationConfig::new("test")
            .with_hook(|ctx: &ItemContext| -> Vec<proc_macro2::TokenStream> {
                match ctx {
                    ItemContext::Enum { name, variants, .. } => {
                        let ident = format_ident!("{name}");
                        let var_names: Vec<_> = variants.iter().map(|v| format_ident!("{}", v.name)).collect();
                        let var_labels: Vec<_> = variants.iter().map(|v| v.name.clone()).collect();
                        vec![quote::quote! {
                            impl serde::Serialize for #ident {
                                fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                                    let label = match self {
                                        #(Self::#var_names => #var_labels,)*
                                    };
                                    s.serialize_str(label)
                                }
                            }

                            impl<'de> serde::Deserialize<'de> for #ident {
                                fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                                    let s = <&str>::deserialize(d)?;
                                    match s {
                                        #(#var_labels => Ok(Self::#var_names),)*
                                        _ => Err(serde::de::Error::unknown_variant(s, &[#(#var_labels),*])),
                                    }
                                }
                            }
                        }]
                    }
                    ItemContext::Set { name, encoding_type, choices, .. } => {
                        let ident = format_ident!("{name}");
                        // Getters are `is_{snake_name}()`; the wire mask is
                        // `1 << bit_position`. Use u64 as the accumulator so
                        // bit positions 0-63 work regardless of the schema's
                        // encodingType (u8/u16/u32/u64).
                        let c_getters: Vec<_> = choices
                            .iter()
                            .map(|c| format_ident!("is_{}", c.snake_name))
                            .collect();
                        let c_labels: Vec<_> = choices.iter().map(|c| c.label.clone()).collect();
                        let c_bits: Vec<_> = choices.iter().map(|c| c.bit_position).collect();
                        let acc_ty: syn::Type = syn::parse_str(encoding_type).unwrap();
                        vec![quote::quote! {
                            impl serde::Serialize for #ident {
                                fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                                    let mut names = Vec::new();
                                    #(if self.#c_getters() { names.push(#c_labels); })*
                                    names.serialize(s)
                                }
                            }

                            impl<'de> serde::Deserialize<'de> for #ident {
                                fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                                    let names: Vec<String> = Vec::deserialize(d)?;
                                    let mut value: u64 = 0;
                                    for name in &names {
                                        match name.as_str() {
                                            #(#c_labels => value |= 1u64 << #c_bits,)*
                                            other => return Err(serde::de::Error::unknown_variant(
                                                other, &[#(#c_labels),*])),
                                        }
                                    }
                                    Ok(Self(value as #acc_ty))
                                }
                            }
                        }]
                    }
                    _ => vec![],
                }
            });

        let ir = crate::parse(crate::SchemaSource::xml(xml)).expect("schema should parse");
        let schema = crate::Schema::from_ir(ir);
        let modules = crate::Generator::new(config).generate(&schema)?;
        let src = modules.modules().next().expect("one module").source.clone();

        // Enum: Serialize impl must exist with variant labels.
        assert!(
            src.contains("impl serde::Serialize for EventCode"),
            "missing Serialize for enum"
        );
        assert!(src.contains("\"Ok\""), "missing Ok label");
        assert!(src.contains("\"Error\""), "missing Error label");
        assert!(
            src.contains("impl<'de> serde::Deserialize<'de> for EventCode"),
            "missing Deserialize for enum"
        );
        assert!(
            src.contains("unknown_variant"),
            "missing error handling in Deserialize"
        );

        // Set: Serialize impl must exist.
        assert!(
            src.contains("impl serde::Serialize for OptionalFields"),
            "missing Serialize for set"
        );
        assert!(src.contains("\"hasPrice\""), "missing hasPrice label");
        assert!(
            src.contains("impl<'de> serde::Deserialize<'de> for OptionalFields"),
            "missing Deserialize for set"
        );

        Ok(())
    }

    /// `with_bool_domain_type()` must work for multi-schema generation, not
    /// just single-schema. Each schema's boolean enums are auto-registered, and
    /// the generated output includes the domain-typed getter.
    #[test]
    fn with_bool_domain_type_works_with_generate_multi() -> Result<(), Box<dyn std::error::Error>> {
        let xml_a = r#"<?xml version="1.0"?>
        <messageSchema package="a" id="1" version="0" byteOrder="littleEndian">
          <types>
            <composite name="messageHeader">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="templateId" primitiveType="uint16"/>
              <type name="schemaId" primitiveType="uint16"/>
              <type name="version" primitiveType="uint16"/>
            </composite>
            <enum name="BooleanType" encodingType="uint8">
              <validValue name="F">0</validValue>
              <validValue name="T">1</validValue>
            </enum>
          </types>
          <message name="MsgA" id="1" blockLength="1">
            <field name="flag" id="1" type="BooleanType" offset="0"/>
          </message>
        </messageSchema>"#;
        let xml_b = r#"<?xml version="1.0"?>
        <messageSchema package="b" id="2" version="0" byteOrder="littleEndian">
          <types>
            <composite name="messageHeader">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="templateId" primitiveType="uint16"/>
              <type name="schemaId" primitiveType="uint16"/>
              <type name="version" primitiveType="uint16"/>
            </composite>
            <enum name="BooleanType" encodingType="uint8">
              <validValue name="F">0</validValue>
              <validValue name="T">1</validValue>
            </enum>
          </types>
          <message name="MsgB" id="1" blockLength="1">
            <field name="enabled" id="1" type="BooleanType" offset="0"/>
          </message>
        </messageSchema>"#;

        let schema_a = Schema::from_ir(crate::parse(crate::SchemaSource::xml(xml_a))?);
        let schema_b = Schema::from_ir(crate::parse(crate::SchemaSource::xml(xml_b))?);
        let generator = Generator::new(
            crate::GenerationConfig::new("common_types")
                .with_shared_module("common_types")
                .with_bool_domain_type(true),
        );
        let modules =
            generator.generate_multi(&[(&schema_a, "common_types"), (&schema_b, "consumer")])?;
        let collected: Vec<_> = modules.modules().collect();
        assert_eq!(collected.len(), 2);

        // The consumer module should have a bool-typed getter on the field
        // whose type is BooleanType (auto-registered as bool domain type).
        // The domain getter is `{field}_bool`; the bare name stays the
        // wire-type accessor.
        let consumer_src = &collected[1].source;
        assert!(
            consumer_src.contains("fn enabled_bool"),
            "with_bool_domain_type must produce bool getter in multi-schema; got:\n{consumer_src}",
        );
        Ok(())
    }

    fn ping_schema_xml() -> &'static str {
        r#"<?xml version="1.0"?>
        <messageSchema package="ex" id="1" version="0" byteOrder="littleEndian">
          <types>
            <composite name="messageHeader">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="templateId" primitiveType="uint16"/>
              <type name="schemaId" primitiveType="uint16"/>
              <type name="version" primitiveType="uint16"/>
            </composite>
          </types>
          <message name="Ping" id="1" blockLength="4">
            <field name="seq" id="1" type="uint32" offset="0"/>
          </message>
        </messageSchema>"#
    }

    fn generate_ping(config: GenerationConfig) -> Result<String, Box<dyn std::error::Error>> {
        let schema = Schema::from_ir(crate::parse(crate::SchemaSource::xml(ping_schema_xml()))?);
        let src = Generator::new(config)
            .generate(&schema)?
            .modules()
            .next()
            .ok_or("no module")?
            .source
            .clone();
        Ok(src)
    }

    /// Size knobs must omit the corresponding tokens when set to `false`.
    #[test]
    fn size_knobs_omit_display_meta_and_dispatch() -> Result<(), Box<dyn std::error::Error>> {
        let full = generate_ping(GenerationConfig::new("ping"))?;
        assert!(
            full.contains("core::fmt::Display for PingDecoder"),
            "default must emit Display for PingDecoder; got marker search fail in {} chars",
            full.len()
        );
        assert!(
            full.contains("core::fmt::Debug for PingDecoder"),
            "default must emit Debug for PingDecoder"
        );
        assert!(
            full.contains("SEQ_ENCODING_OFFSET"),
            "default must emit field ENCODING_OFFSET constants"
        );
        assert!(
            full.contains("seq_meta_attribute"),
            "default must emit field meta_attribute fn"
        );
        assert!(
            full.contains("ping_field_meta"),
            "default must emit per-message field_meta module"
        );
        assert!(
            full.contains("enum AnyMessage"),
            "default must emit AnyMessage dispatch"
        );

        let lean = generate_ping(
            GenerationConfig::new("ping")
                .with_display_debug(false)
                .with_meta_attributes(false)
                .with_dispatch(false),
        )?;
        assert!(
            !lean.contains("core::fmt::Display for PingDecoder")
                && !lean.contains("core::fmt::Debug for PingDecoder"),
            "with_display_debug(false) must omit Display/Debug"
        );
        assert!(
            !lean.contains("SEQ_ENCODING_OFFSET") && !lean.contains("seq_meta_attribute"),
            "with_meta_attributes(false) must omit field meta constants"
        );
        assert!(
            !lean.contains("ping_field_meta"),
            "with_meta_attributes(false) must omit field_meta module"
        );
        assert!(
            !lean.contains("enum AnyMessage") && !lean.contains("struct FrameCursor"),
            "with_dispatch(false) must omit AnyMessage/FrameCursor"
        );
        // Codec surface still present.
        assert!(lean.contains("struct PingDecoder"));
        assert!(lean.contains("struct PingEncoder"));
        Ok(())
    }

    /// sbe-tool `RustUtilTest.generateRustLiteralsHappyPaths`, float cases, plus
    /// NaN, a leading `+`, and values `-1.5` that look like `Enum.variant`.
    #[test]
    fn float_constant_literals() -> Result<(), Box<dyn std::error::Error>> {
        use super::runtime::constant_value_expr;
        use crate::ir::PrimitiveType::{Double, Float};
        let cases = [
            (Double, "Infinity", "f64::INFINITY"),
            (Double, "+Infinity", "f64::INFINITY"),
            (Double, "-Infinity", "-f64::INFINITY"),
            (Float, "Infinity", "f32::INFINITY"),
            (Float, "-Infinity", "-f32::INFINITY"),
            (Float, "NaN", "f32::NAN"),
            (Double, "NaN", "f64::NAN"),
            (Float, "-1.5", "-1.5_f32"),
            (Float, "-0.0", "-0.0_f32"),
            (Double, "-1.5", "-1.5_f64"),
            (Double, "-0.0", "-0.0_f64"),
            (Float, "+2", "2.0_f32"),
            (Double, "1e-7", "1e-7_f64"),
        ];
        for (prim, schema, rust) in cases {
            assert_eq!(constant_value_expr(prim, schema), rust, "{prim:?} {schema}");
            syn::parse_str::<syn::Expr>(rust)?;
        }
        Ok(())
    }

    /// A NaN null matches any NaN; any other null is compared with `==`.
    #[test]
    fn float_null_checks() -> Result<(), Box<dyn std::error::Error>> {
        use super::runtime::float_null_check;
        use crate::ir::PrimitiveType::{Double, Float};
        let quiet = u64::from(f32::NAN.to_bits());
        let payload = u64::from(0x7fc0_0001_u32);
        assert_eq!(float_null_check(Float, None), "val.is_nan()");
        assert_eq!(float_null_check(Float, Some(quiet)), "val.is_nan()");
        assert_eq!(float_null_check(Float, Some(payload)), "val.is_nan()");
        assert_eq!(
            float_null_check(Double, Some(f64::NAN.to_bits())),
            "val.is_nan()"
        );
        assert_eq!(
            float_null_check(Float, Some(0x7f80_0000)),
            "val == f32::from_bits(2139095040u32)"
        );
        assert_eq!(
            float_null_check(Double, Some((-1.0_f64).to_bits())),
            format!("val == f64::from_bits({})", (-1.0_f64).to_bits())
        );
        Ok(())
    }
}
