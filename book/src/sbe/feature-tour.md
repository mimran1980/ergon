# Feature tour

Choose an area, find the task and follow the link. The examples come from the
[sbe-feature-tour sample](../samples/sbe-feature-tour.md), which you can run.

| Area | Feature | Where |
|---|---|---|
| Generate | `generate(..)` builds the codec. Write to Cargo's output directory with `write_to_out_dir` or pick a directory with `write_to` | [Generate in build.rs](getting-started/generate.md) |
| Generate | `sbe_mod!` includes a generated module from Cargo's output directory | [Include generated code](getting-started/include.md) |
| Generate | build vs runtime dependency, generator as a library | [Depend on the generator](getting-started/depend.md) |
| Generate | a new field in the next version of a schema | [Change a schema](getting-started/change-schema.md) |
| Generate | `SchemaSource::with_shared` shares parsed types. `with_shared_module` shares the generated Rust definitions | [Multi-schema patterns](getting-started/multi-schema.md) |
| Generate | Find the failing XML with `miette` source spans. `fancy` adds formatted diagnostics | [Error diagnostics](getting-started/error-diagnostics.md) |
| Generate | Check XML Schema (XSD) rules directly with `validate_against_sbe_xsd` or opt in during parsing with `SchemaSource::with_xsd_validation` | [Extension XML: what is captured](configuration/extension-xml.md#what-is-captured) |
| Generate | what the generated module holds, reserved names | [What generated code looks like](feature-tour/generated-code.md) |
| Generate | moving from sbe-tool | [Coming from sbe-tool](getting-started/from-sbe-tool.md) |
| Encode | Stage types make the compiler reject fields written out of wire order | [Wire order via named stages](core-concepts/wire-order-stages.md) |
| Encode | `fixed(&FixedFields)` fills the fixed block before chaining groups and data | [Method chaining](getting-started/method-chaining.md) |
| Encode | `apply_nulls` resets optional fields before individual setters | [Encode and decode](getting-started/encode-decode.md#optional-fields-and-apply_nulls) |
| Encode | exact buffer sizing, `*EncodedLength` | [Buffer sizing](core-concepts/buffer-sizing.md), [one message sized](feature-tour/exact-sizing.md) |
| Encode, decode | a whole group at once: `bulk_add`, `bulk_decode_into` | [Bulk arrays](feature-tour/bulk-arrays.md) |
| Encode | a group from an iterator, a message as one value, var-data from a source | [Iterator groups and message holders](feature-tour/iterator-groups.md) |
| Encode | Write into reserved space (`Claim`) with `send_fixed` for fixed messages or `send` for a chain. Use `OfferClaim` for a transport that copies | [Aeron try_claim](recipes/aeron-try-claim.md) |
| Decode | composites, endianness, layout | [Composite layout and endianness](core-concepts/composite-layout.md) |
| Decode | any order, one pass, callbacks, cached | [Decoder lanes](feature-tour/decode-stages.md) |
| Decode | several message types on one stream: `AnyMessage` | [Multi-template dispatch](feature-tour/multi-template.md) |
| Decode | Borrow a view (flyweight) or keep an owned copy | [Flyweight vs whole-struct](core-concepts/flyweight-vs-struct.md) |
| Decode | checked entry points, tails checked as reached | [Trust boundary](core-concepts/trust-boundary.md) |
| Decode | part of a message, header first | [Reading part of a message](benchmarks/partial-reads.md) |
| Decode | `try_from_raw` distinguishes a schema null from an unknown enum number | [Unknown enum values](recipes.md#unknown-enum-values) |
| Decode | Return the null variant (`NullVal`) or represent absence as `None` (`Option`) | [Why NullVal instead of Option](design-notes/nullval.md) |
| Decode | `Display` / `Debug` text | [Display and Debug](recipes/display-debug.md) |
| Decode | schema descriptions as rustdoc | [Schema descriptions as rustdoc](recipes/schema-rustdoc.md) |
| Config | `new` for full output, `lean` for less code, `profile` to change the preset | [GenerationConfig options](configuration/generation-config.md) |
| Config | Choose types per call (`with_conversion`) or per field (`with_domain_type`). Supply custom conversion rules with `with_manual_domain_type` | [with_conversion vs with_domain_type](configuration/conversion-vs-domain.md) |
| Config | Match variants with `with_enum_mapping` or struct members with `with_composite_mapping` | [App types on composites](recipes/app-types-composites.md) |
| Config | Return `None` for nulls on one enum (`with_null_as_option`) or all (`with_all_enums_as_option`) | [Opting into Option](design-notes/nullval.md#opting-into-optiont-with-with_null_as_option) |
| Config | `with_bool_domain_type` maps boolean enums to Rust `bool` | [Null-aware accessors on BooleanType](design-notes/nullval.md#null-aware-accessors-on-booleantype) |
| Config | owned structs: `with_domain_objects(DomainVarData)` | [Domain objects](feature-tour/domain-objects.md), [Domain DTOs](recipes/domain-dtos.md) |
| Config | Choose `compact_str` for short text, `smol_str` for frequent clones, `bytes` for shared data or `jiff` for time helpers | [Feature integrations](configuration/feature-integrations.md) |
| Config | timestamp conversions | [Timestamp conversions](recipes/timestamps.md) |
| Config | `with_validate` adds checks for declared ranges, unknown enums and undeclared flags | [Value validation](core-concepts/trust-boundary.md#value-validation-opt-in) |
| Config | Encode application types (`with_source_traits`) or older versions (`with_encode_version`). Share a runtime (`with_external_sbe_rt`), set module names (`with_module_name`) or escape keywords (`with_keyword_append_token`) | [GenerationConfig options](configuration/generation-config.md) |
| Config | Generate warnings for retired fields (`with_deprecated_attrs`), formatting (`with_display_debug`), schema information (`with_meta_attributes`) or message routing (`with_dispatch`) | [GenerationConfig options](configuration/generation-config.md) |
| Extend | `with_hook` adds Rust code using generated names and types | [Code-generation hooks](configuration/hooks.md#contexts) |
| Extend | `with_try_hook` can stop generation with `GenerateError::Hook` | [Hooks that can fail](configuration/hooks.md#hooks-that-can-fail) |
| Extend | schema extension marks, any attribute, prefixed or not | [Extension XML](configuration/extension-xml.md) |
| Extend | `with_extension_consts` exposes marks as string constants | [Every mark as a const](configuration/extension-xml.md#every-mark-as-a-const) |
| Extend | example label and field-pair hooks | [Example hooks](configuration/extension-xml.md#example-hooks) |
| Extend | `ConversionSelector::extension_attr` selects fields that carry a named mark | [ExtensionAttr conversions](configuration/extension-xml.md#extensionattr-conversions) |
| Extend | a venue's SBE responses rendered as its JSON | [Exchange example](../samples/exchange-example.md#sbe-responses-back-to-the-venues-json) |
| Reference | type-state cost, API freeze, feature matrix | [Type-state](design-notes/type-state.md), [API freeze](design-notes/api-freeze.md), [Feature matrix](design-notes/feature-matrix.md) |
| Reference | benchmarks against sbe-tool | [Benchmarks](benchmarks.md), [Methodology](benchmarks/methodology.md) |
| Reference | what changed in each release | [Changelog](https://github.com/mimran1980/ergon/blob/main/CHANGELOG.md) |
