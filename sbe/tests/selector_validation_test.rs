//! Conversion selectors fail closed: a selector that cannot apply is a
//! [`GenerateError`] at generation time, never a codec generated silently
//! without the mapping.
//!
//! | Config | Error |
//! |---|---|
//! | `field_path` / `semantic_type` / `extension_attr` matching no field | `InvalidConversion` |
//! | `with_null_as_option` on anything but `named_type(<enum>)` | `InvalidConfiguration` |
//! | two `with_domain_type` types for one selector | `InvalidConversion` |
//! | a domain selector every match of which a higher-rank selector takes | `InvalidConversion` |
//! | two extension domain selectors on one field, different types | `InvalidConversion` |
//!
//! Each rejection has a positive twin that still generates.
//! Rank order proven here: `field_path` > `semantic_type` > `extension_attr`
//! > `named_type` — the loser of each pair is the selector named in the error.

#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]

use ergo_sbe::{
    ConversionSelector, GenerateError, GenerationConfig, Generator, Schema, SchemaSource, parse,
};

const SCHEMA: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="sel" id="71" version="0" byteOrder="littleEndian">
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
    <composite name="Decimal">
      <type name="mantissa" primitiveType="int64"/>
      <type name="exponent" primitiveType="int8"/>
    </composite>
    <enum name="Side" encodingType="uint8">
      <validValue name="Buy">1</validValue>
      <validValue name="Sell">2</validValue>
    </enum>
  </types>
  <sbe:message name="NewOrder" id="1">
    <field name="price" id="1" type="Decimal"/>
    <field name="side" id="2" type="Side"/>
    <field name="qty" id="3" type="uint32" semanticType="Qty"/>
    <group name="fills" id="10" dimensionType="groupSizeEncoding">
      <field name="px" id="11" type="Decimal"/>
    </group>
  </sbe:message>
</sbe:messageSchema>"#;

/// A second schema for multi-schema generation: `Cancel.reason` exists only here.
const SECOND: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="sel2" id="72" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
  </types>
  <sbe:message name="Cancel" id="1">
    <field name="reason" id="1" type="uint8"/>
  </sbe:message>
</sbe:messageSchema>"#;

/// `SCHEMA` plus one namespaced mark per field, so each precedence pair can
/// shadow exactly one field (marks are inert without an `ExtensionAttr`
/// selector reading them).
const SCHEMA_EXT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" xmlns:x="urn:example" package="sel" id="71" version="0" byteOrder="littleEndian">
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
    <composite name="Decimal">
      <type name="mantissa" primitiveType="int64"/>
      <type name="exponent" primitiveType="int8"/>
    </composite>
    <enum name="Side" encodingType="uint8">
      <validValue name="Buy">1</validValue>
      <validValue name="Sell">2</validValue>
    </enum>
  </types>
  <sbe:message name="NewOrder" id="1">
    <field name="price" id="1" type="Decimal" x:pathmark="1" x:mark="alpha" x:other="o"/>
    <field name="side" id="2" type="Side" x:typemark="1"/>
    <field name="qty" id="3" type="uint32" semanticType="Qty" x:semmark="1"/>
    <group name="fills" id="10" dimensionType="groupSizeEncoding">
      <field name="px" id="11" type="Decimal"/>
    </group>
  </sbe:message>
</sbe:messageSchema>"#;

fn schema(xml: &str) -> Result<Schema, Box<dyn std::error::Error>> {
    Ok(Schema::from_ir(parse(SchemaSource::xml(xml))?))
}

fn generate(config: GenerationConfig) -> Result<(), GenerateError> {
    let schema = schema(SCHEMA).map_err(|e| GenerateError::InvalidConversion {
        selector: "fixture".into(),
        reason: e.to_string(),
    })?;
    Generator::new(config).generate(&schema).map(|_| ())
}

/// Like [`generate`], but against the extension-marked [`SCHEMA_EXT`].
fn generate_ext(config: GenerationConfig) -> Result<(), GenerateError> {
    let schema = schema(SCHEMA_EXT).map_err(|e| GenerateError::InvalidConversion {
        selector: "fixture".into(),
        reason: e.to_string(),
    })?;
    Generator::new(config).generate(&schema).map(|_| ())
}

fn generate_multi(config: GenerationConfig) -> Result<(), GenerateError> {
    let (a, b) = match (schema(SCHEMA), schema(SECOND)) {
        (Ok(a), Ok(b)) => (a, b),
        _ => {
            return Err(GenerateError::InvalidConversion {
                selector: "fixture".into(),
                reason: "fixture schemas must parse".into(),
            });
        }
    };
    Generator::new(config)
        .generate_multi(&[(&a, "sel_a"), (&b, "sel_b")])
        .map(|_| ())
}

fn config() -> GenerationConfig {
    GenerationConfig::new("sel")
}

/// The `(selector, reason)` of an `InvalidConversion`, or a test failure.
fn invalid_conversion(result: Result<(), GenerateError>) -> (String, String) {
    match result {
        Err(GenerateError::InvalidConversion { selector, reason }) => (selector, reason),
        other => panic!("expected InvalidConversion, got {other:?}"),
    }
}

/// The `(option, value, reason)` of an `InvalidConfiguration`, or a test failure.
fn invalid_configuration(result: Result<(), GenerateError>) -> (String, String, String) {
    match result {
        Err(GenerateError::InvalidConfiguration {
            option,
            value,
            reason,
        }) => (option, value, reason),
        other => panic!("expected InvalidConfiguration, got {other:?}"),
    }
}

// ── selectors that match no field ──────────────────────────────────────

#[test]
fn domain_type_field_path_typo_is_rejected() {
    let (selector, reason) = invalid_conversion(generate(config().with_domain_type(
        ConversionSelector::field_path("NewOrder.prise"),
        "crate::Px",
    )));
    assert_eq!(selector, r#"FieldPath("NewOrder.prise")"#);
    assert_eq!(
        reason,
        "matches no field in the schema (did you mean `NewOrder.price`, `NewOrder.side`?)"
    );
}

#[test]
fn conversion_field_path_typo_is_rejected() {
    let (selector, reason) = invalid_conversion(generate(
        config().with_conversion(ConversionSelector::field_path("NewOrder.quantity")),
    ));
    assert_eq!(selector, r#"FieldPath("NewOrder.quantity")"#);
    assert_eq!(reason, "matches no field in the schema");
}

#[test]
fn group_field_reached_without_its_group_segment_is_rejected() {
    let (selector, reason) = invalid_conversion(generate(
        config().with_conversion(ConversionSelector::field_path("NewOrder.px")),
    ));
    assert_eq!(selector, r#"FieldPath("NewOrder.px")"#);
    assert_eq!(
        reason,
        "matches no field in the schema (did you mean `NewOrder.qty`?)"
    );
}

#[test]
fn semantic_type_no_field_carries_is_rejected() {
    let (selector, reason) = invalid_conversion(generate(config().with_domain_type(
        ConversionSelector::semantic_type("UTCTimestamp"),
        "crate::Ts",
    )));
    assert_eq!(selector, r#"SemanticType("UTCTimestamp")"#);
    assert_eq!(reason, "matches no field in the schema");
}

#[test]
fn selectors_that_match_a_field_still_generate() -> Result<(), GenerateError> {
    generate(
        config()
            .with_conversion(ConversionSelector::field_path("NewOrder.qty"))
            .with_conversion(ConversionSelector::field_path("NewOrder.fills.px"))
            .with_conversion(ConversionSelector::semantic_type("Qty"))
            .with_domain_type(ConversionSelector::named_type("Side"), "crate::Side"),
    )
}

#[test]
fn multi_schema_field_path_resolves_against_every_schema() -> Result<(), GenerateError> {
    generate_multi(config().with_conversion(ConversionSelector::field_path("Cancel.reason")))?;
    let (selector, reason) = invalid_conversion(generate_multi(
        config().with_conversion(ConversionSelector::field_path("Cancel.reasn")),
    ));
    assert_eq!(selector, r#"FieldPath("Cancel.reasn")"#);
    assert_eq!(
        reason,
        "matches no field in the schema (did you mean `Cancel.reason`?)"
    );
    Ok(())
}

#[test]
fn semantic_type_typo_suggests_it() {
    let (selector, reason) = invalid_conversion(generate(
        config().with_conversion(ConversionSelector::semantic_type("Qtyy")),
    ));
    assert_eq!(selector, r#"SemanticType("Qtyy")"#);
    assert_eq!(
        reason,
        "matches no field in the schema (did you mean `Qty`?)"
    );
}

#[test]
fn extension_attr_typo_suggests_the_mark() {
    let (_, reason) = invalid_conversion(generate_ext(
        config().with_domain_type(ConversionSelector::extension_attr("pathmrk"), "crate::T"),
    ));
    assert_eq!(
        reason,
        "matches no field in the schema (did you mean `pathmark`?)"
    );
}

// ── with_null_as_option: only named_type(<enum>) is applied ────────────

#[test]
fn null_as_option_on_a_field_path_is_rejected() {
    let (option, value, reason) = invalid_configuration(generate(
        config().with_null_as_option(ConversionSelector::field_path("NewOrder.side")),
    ));
    assert_eq!(option, "null_as_option");
    assert_eq!(value, r#"FieldPath("NewOrder.side")"#);
    assert_eq!(reason, "only named_type(<enum>) is applied");
}

#[test]
fn null_as_option_on_a_semantic_type_is_rejected() {
    let (option, value, reason) = invalid_configuration(generate(
        config().with_null_as_option(ConversionSelector::semantic_type("Qty")),
    ));
    assert_eq!(option, "null_as_option");
    assert_eq!(value, r#"SemanticType("Qty")"#);
    assert_eq!(reason, "only named_type(<enum>) is applied");
}

#[test]
fn null_as_option_on_an_unknown_type_is_rejected() {
    let (option, value, reason) = invalid_configuration(generate(
        config().with_null_as_option(ConversionSelector::named_type("Sid")),
    ));
    assert_eq!(option, "null_as_option");
    assert_eq!(value, r#"NamedType("Sid")"#);
    assert_eq!(reason, "names no enum in the schema (did you mean `Side`?)");
}

#[test]
fn null_as_option_on_a_composite_is_rejected() {
    let (option, value, reason) = invalid_configuration(generate(
        config().with_null_as_option(ConversionSelector::named_type("Decimal")),
    ));
    assert_eq!(option, "null_as_option");
    assert_eq!(value, r#"NamedType("Decimal")"#);
    assert_eq!(reason, "names no enum in the schema");
}

#[test]
fn null_as_option_on_an_enum_still_generates() -> Result<(), GenerateError> {
    generate(config().with_null_as_option(ConversionSelector::named_type("Side")))?;
    generate_multi(config().with_null_as_option(ConversionSelector::named_type("Side")))
}

// ── "did you mean" on an unknown type name ─────────────────────────────

#[test]
fn unknown_named_type_close_to_a_type_suggests_it() {
    let (selector, reason) = invalid_conversion(generate(
        config().with_domain_type(ConversionSelector::named_type("Decmal"), "crate::A"),
    ));
    assert_eq!(selector, r#"NamedType("Decmal")"#);
    assert_eq!(
        reason,
        "no matching type found in schema (did you mean `Decimal`?)"
    );
}

#[test]
fn unknown_named_type_suggestion_ignores_case() {
    let (_, reason) = invalid_conversion(generate(
        config().with_conversion(ConversionSelector::named_type("decimal")),
    ));
    assert_eq!(
        reason,
        "no matching type found in schema (did you mean `Decimal`?)"
    );
}

#[test]
fn unknown_named_type_in_multi_schema_scope_suggests_it() {
    let (_, reason) = invalid_conversion(generate_multi(
        config().with_conversion(ConversionSelector::named_type("Decmal")),
    ));
    assert_eq!(
        reason,
        "no matching type found in any schema (did you mean `Decimal`?)"
    );
}

#[test]
fn unknown_named_type_with_no_close_match_has_no_suggestion() {
    let (_, reason) = invalid_conversion(generate(
        config().with_conversion(ConversionSelector::named_type("Quantity")),
    ));
    assert_eq!(reason, "no matching type found in schema");
}

#[test]
fn null_as_option_suggests_only_enums() {
    // `Decimal` is one edit from `Decmal` but is a composite: not a valid answer here.
    let (_, _, reason) = invalid_configuration(generate(
        config().with_null_as_option(ConversionSelector::named_type("Decmal")),
    ));
    assert_eq!(reason, "names no enum in the schema");
    let (_, _, reason) = invalid_configuration(generate(
        config().with_null_as_option(ConversionSelector::named_type("side")),
    ));
    assert_eq!(reason, "names no enum in the schema (did you mean `Side`?)");
}

#[test]
fn null_as_option_with_no_close_match_has_no_suggestion() {
    let (_, _, reason) = invalid_configuration(generate(
        config().with_null_as_option(ConversionSelector::named_type("Quantity")),
    ));
    assert_eq!(reason, "names no enum in the schema");
}

#[test]
fn exact_type_names_still_generate() -> Result<(), GenerateError> {
    generate(config().with_domain_type(ConversionSelector::named_type("Decimal"), "crate::A"))?;
    generate_multi(config().with_conversion(ConversionSelector::named_type("Decimal")))
}

// ── one selector, two domain types ─────────────────────────────────────

#[test]
fn second_domain_type_for_one_selector_is_rejected() {
    let (selector, reason) = invalid_conversion(generate(
        config()
            .with_domain_type(ConversionSelector::named_type("Decimal"), "crate::A")
            .with_domain_type(ConversionSelector::named_type("Decimal"), "crate::B"),
    ));
    assert_eq!(selector, r#"NamedType("Decimal")"#);
    assert_eq!(reason, "mapped to both `crate::A` and `crate::B`");
}

#[test]
fn manual_domain_type_with_another_type_is_rejected() {
    let (selector, reason) = invalid_conversion(generate(
        config()
            .with_domain_type(ConversionSelector::field_path("NewOrder.qty"), "crate::A")
            .with_manual_domain_type(ConversionSelector::field_path("NewOrder.qty"), "crate::B"),
    ));
    assert_eq!(selector, r#"FieldPath("NewOrder.qty")"#);
    assert_eq!(reason, "mapped to both `crate::A` and `crate::B`");
}

#[test]
fn repeating_one_domain_type_still_generates() -> Result<(), GenerateError> {
    generate(
        config()
            .with_domain_type(ConversionSelector::named_type("Decimal"), "crate::A")
            .with_domain_type(ConversionSelector::named_type("Decimal"), "crate::A")
            .with_manual_domain_type(ConversionSelector::named_type("Decimal"), "crate::A"),
    )
}

// ── selectors shadowed on every field they match ───────────────────────

#[test]
fn named_type_overridden_on_every_field_is_rejected() {
    let (selector, reason) = invalid_conversion(generate(
        config()
            .with_domain_type(ConversionSelector::named_type("Decimal"), "crate::A")
            .with_domain_type(ConversionSelector::field_path("NewOrder.price"), "crate::B")
            .with_domain_type(
                ConversionSelector::field_path("NewOrder.fills.px"),
                "crate::B",
            ),
    ));
    assert_eq!(selector, r#"NamedType("Decimal")"#);
    assert_eq!(
        reason,
        "every field it matches takes a higher-precedence selector"
    );
}

#[test]
fn semantic_type_overridden_on_every_field_is_rejected() {
    let (selector, reason) = invalid_conversion(generate(
        config()
            .with_domain_type(ConversionSelector::semantic_type("Qty"), "crate::A")
            .with_domain_type(ConversionSelector::field_path("NewOrder.qty"), "crate::B"),
    ));
    assert_eq!(selector, r#"SemanticType("Qty")"#);
    assert_eq!(
        reason,
        "every field it matches takes a higher-precedence selector"
    );
}

#[test]
fn named_type_overridden_on_some_fields_still_generates() -> Result<(), GenerateError> {
    generate(
        config()
            .with_domain_type(ConversionSelector::named_type("Decimal"), "crate::A")
            .with_domain_type(ConversionSelector::field_path("NewOrder.price"), "crate::B"),
    )
}

// ── ExtensionAttr selectors ────────────────────────────────────────────
//
// Each precedence pair shadows exactly one field (SCHEMA_EXT gives every
// field its own mark), so the loser of the pair is the selector the error
// names.

#[test]
fn extension_attr_no_field_carries_is_rejected() {
    let (selector, reason) = invalid_conversion(generate_ext(
        config().with_domain_type(ConversionSelector::extension_attr("nosuch"), "crate::T"),
    ));
    assert_eq!(
        selector,
        r#"ExtensionAttr { local_name: "nosuch", value: None }"#
    );
    assert_eq!(reason, "matches no field in the schema");
}

#[test]
fn extension_attr_value_filters_by_value() -> Result<(), GenerateError> {
    // A value that no mark carries matches nothing → rejected…
    let (selector, reason) = invalid_conversion(generate_ext(config().with_domain_type(
        ConversionSelector::extension_attr_value("mark", "wrong"),
        "crate::T",
    )));
    assert_eq!(
        selector,
        r#"ExtensionAttr { local_name: "mark", value: Some("wrong") }"#
    );
    // The mark exists, so no name is suggested: only its value is wrong.
    assert_eq!(reason, "matches no field in the schema");
    // …and the value the mark carries matches and generates.
    generate_ext(config().with_domain_type(
        ConversionSelector::extension_attr_value("mark", "alpha"),
        "crate::T",
    ))
}

#[test]
fn extension_attr_conversion_selector_generates() -> Result<(), GenerateError> {
    generate_ext(config().with_conversion(ConversionSelector::extension_attr("mark")))
}

#[test]
fn extension_attr_selectors_alone_still_generate() -> Result<(), GenerateError> {
    // Positive twin of the three precedence rejections below: with no
    // higher-rank competitor registered, every extension selector wins.
    generate_ext(
        config()
            .with_domain_type(ConversionSelector::extension_attr("pathmark"), "crate::T")
            .with_domain_type(ConversionSelector::extension_attr("semmark"), "crate::T")
            .with_domain_type(ConversionSelector::extension_attr("typemark"), "crate::T"),
    )
}

#[test]
fn field_path_beats_extension_attr() {
    let (selector, reason) = invalid_conversion(generate_ext(
        config()
            .with_domain_type(ConversionSelector::field_path("NewOrder.price"), "crate::A")
            .with_domain_type(ConversionSelector::extension_attr("pathmark"), "crate::B"),
    ));
    assert_eq!(
        selector,
        r#"ExtensionAttr { local_name: "pathmark", value: None }"#
    );
    assert_eq!(
        reason,
        "every field it matches takes a higher-precedence selector"
    );
}

#[test]
fn semantic_type_beats_extension_attr() {
    let (selector, reason) = invalid_conversion(generate_ext(
        config()
            .with_domain_type(ConversionSelector::semantic_type("Qty"), "crate::A")
            .with_domain_type(ConversionSelector::extension_attr("semmark"), "crate::B"),
    ));
    assert_eq!(
        selector,
        r#"ExtensionAttr { local_name: "semmark", value: None }"#
    );
    assert_eq!(
        reason,
        "every field it matches takes a higher-precedence selector"
    );
}

#[test]
fn extension_attr_beats_named_type() {
    let (selector, reason) = invalid_conversion(generate_ext(
        config()
            .with_domain_type(ConversionSelector::extension_attr("typemark"), "crate::A")
            .with_domain_type(ConversionSelector::named_type("Side"), "crate::B"),
    ));
    assert_eq!(selector, r#"NamedType("Side")"#);
    assert_eq!(
        reason,
        "every field it matches takes a higher-precedence selector"
    );
}

#[test]
fn ambiguous_extension_domain_selectors_rejected() {
    // `mark` and `other` both sit on `price`: two extension selectors at the
    // same rank with different type paths must fail closed, not fall back to
    // registration order.
    let (selector, reason) = invalid_conversion(generate_ext(
        config()
            .with_domain_type(ConversionSelector::extension_attr("mark"), "crate::A")
            .with_domain_type(ConversionSelector::extension_attr("other"), "crate::B"),
    ));
    assert!(
        selector.starts_with("ExtensionAttr"),
        "expected the tied selector, got {selector}"
    );
    assert_eq!(
        reason,
        "ambiguous extension selectors for field NewOrder.price"
    );
}

#[test]
fn same_path_extension_selectors_still_generate() -> Result<(), GenerateError> {
    // Same rank, same type path: idempotent, not ambiguous.
    generate_ext(
        config()
            .with_domain_type(ConversionSelector::extension_attr("mark"), "crate::T")
            .with_domain_type(
                ConversionSelector::extension_attr_value("mark", "alpha"),
                "crate::T",
            ),
    )
}

#[test]
fn null_as_option_on_extension_attr_is_rejected() {
    let (option, value, reason) = invalid_configuration(generate_ext(
        config().with_null_as_option(ConversionSelector::extension_attr("mark")),
    ));
    assert_eq!(option, "null_as_option");
    assert_eq!(
        value,
        r#"ExtensionAttr { local_name: "mark", value: None }"#
    );
    assert_eq!(reason, "only named_type(<enum>) is applied");
}
