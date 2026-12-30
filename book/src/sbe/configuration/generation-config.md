# GenerationConfig options

Start with `GenerationConfig::new("module_name")` in `build.rs`. Chain the
options you need. **Default** describes a fresh configuration. `true` turns a
feature on, `false` turns it off and *none* means no override or mapping.
A selector picks schema fields and a path names a Rust type or module.
`*` stands for the corresponding field or message name.

| Option | Default | Purpose |
|--------|---------|---------|
| `new("module")` / `lean("module")` | `Full` / `Lean` | `lean()` is `new().profile(Lean)`, with no Display/Debug, meta attrs, or dispatch |
| `with_module_name(name)` | from `new` | Override the output module when cloning a base config |
| `with_conversion(selector)` | none | Let each caller choose its own type `T` when reading (`*_as::<T>()`) or writing (`*_from(&t)`) |
| `with_domain_type(selector, path)` | none | One app type per field (implies conversion); the impl is generated for [some types](conversion-vs-domain.md#option-b-one-fixed-app-type), such as `rust_decimal::Decimal` |
| `with_manual_domain_type(selector, path)` | none | Fix one type but supply your own `TryFromSbe` (read) and `TryToSbe` (write), for example for custom rounding |
| `with_enum_mapping(EnumMapping)` | none | Generate `TryFromSbe`/`TryToSbe` between an SBE enum and your enum. Match every variant, with renames. Null and unknown values give an error by default or `Ok(None)` with [`with_null_as_option`](../recipes/app-types-composites.md#nullval-and-unknown-values) |
| `with_composite_mapping(CompositeMapping)` | none | Generated struct-literal mapping between a composite and your struct, member by member with renames; constants skipped, optional members `Option` |
| `with_source_traits(enable: bool)` | `false` | `{Message}Source` trait per message; `encode_from(&src)` encodes your own type, groups and var-data included, without allocating |
| `with_validate(enable: bool)` | `false` | Opt-in `validate()` on message decoders, group entries and `AnyMessage`: declared value ranges, enum discriminants, set bits (`sbe_rt::ValidateError`; [Trust Boundary](../core-concepts/trust-boundary.md#value-validation-opt-in)) |
| `with_domain_objects(var_data)` | off | Keep a message after releasing its buffer. Owned `*Domain` structs store variable-length data as `Vec<u8>` (`Bytes`), UTF-8 `String` (`Strings`) or a [feature type](feature-integrations.md). See [Domain DTOs](../recipes/domain-dtos.md) |
| `with_display_debug(enable: bool)` | `true` | Format values for people (`Display`) or for diagnostics (`Debug`) |
| `with_meta_attributes(enable: bool)` | `true` | Inspect byte offsets (`*_ENCODING_OFFSET`), field identifiers (`*_ID`) and schema attributes (`<field>_meta_attribute()`) |
| `with_dispatch(enable: bool)` | `true` | Handle mixed message types by matching `AnyMessage`, walking frames with `FrameCursor` or calling a `MessageVisitor` |
| `with_bool_domain_type(enable: bool)` | `false` | Auto-register `bool` converters for every boolean enum (name, `semanticType`, or two values named like true and false, or yes and no, with the values 0 and 1) |
| `with_null_as_option(selector)` | none | `NullVal` → `None` for the enum's fields; getter returns `Option<Enum>`. Only `named_type(<enum>)`; any other selector is `InvalidConfiguration` |
| `with_all_enums_as_option()` | `false` | All enums → `Option<Enum>`; blanket form of `with_null_as_option` |
| `profile(GenerationProfile)` | `Full` | Use `Full` for formatting, metadata and dispatch. Use `Lean` for less code. It switches off all three and owned domain objects. Apply individual overrides afterwards |
| `with_deprecated_attrs(enable: bool)` | `false` | `#[deprecated(note = "deprecated since schema version N")]` on the getters of `deprecated="N"` fields, groups and `<data>`, in messages and group entries. Setters and wire-order calls (`into_*`) are not marked |
| `with_shared_module(name)` | none | Put types common to several schemas in one module so they share a Rust type |
| `with_external_sbe_rt(path)` | none | Share one `sbe_rt` runtime module instead of inlining |
| `with_keyword_append_token(token)` | `"_"` | Pick the suffix for Rust keywords. The default turns schema `type` into Rust `type_` |
| `with_encode_version(version)` | none | Write for an older reader. Generate encoders and setters for messages and members introduced at or before `version`. Decoders still read every version in the schema |
| `with_hook(fn)` | none | Register a code-generation hook (serde, custom traits, …); [contexts](hooks.md#contexts) |
| `with_try_hook(fn)` | none | A hook that can fail generation: `Err(reason)` becomes `GenerateError::Hook` naming the item ([hooks](hooks.md#hooks-that-can-fail)) |
| `with_extension_consts(enable: bool)` | `false` | Every schema extension mark (attribute or foreign child element) as a `&'static str` const next to its item: `{Name}Schema::{FIELD}_{ATTR}`, `{Group}Decoder::{FIELD}_{ATTR}`, `{Enum}::{VALUE}_{ATTR}` ([Extension XML](extension-xml.md#every-mark-as-a-const)) |

Selector kinds (`field_path`, `semantic_type`, `extension_attr`,
`named_type`) and their precedence:
[with_conversion vs with_domain_type](conversion-vs-domain.md).

Turn off `with_display_debug`, `with_meta_attributes`, and `with_dispatch` to
shrink generated code. Text fields stay bytes unless the schema declares a
character encoding (then strict UTF-8/ASCII helpers apply).

Choose a [decoder lane](../feature-tour/decode-stages.md) when you read.
Messages with only fixed fields have just the base decoder.

## Typed error conversions

Implement `From` for your application error so `?` converts codec errors and
`needed`/`available` survive:

```rust,no_run
enum AppError {
    Encode(sbe_rt::EncodeError),
    Decode(sbe_rt::DecodeError),
}

impl From<sbe_rt::EncodeError> for AppError {
    fn from(error: sbe_rt::EncodeError) -> Self {
        match error {
            sbe_rt::EncodeError::BufferTooShort {
                field,
                needed,
                available,
            } => {
                let _ = (field, needed, available);
                Self::Encode(error)
            }
            other => Self::Encode(other),
        }
    }
}

impl From<sbe_rt::DecodeError> for AppError {
    fn from(error: sbe_rt::DecodeError) -> Self {
        Self::Decode(error)
    }
}
```
