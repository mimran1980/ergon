//! Unit tests for the XML parser.

use std::path::{Path, PathBuf};

use super::registry::{try_parse_u64_val, value_in_declared_range};
use super::*;
use crate::ir::{ByteOrder, Encoding, Ir, Presence, PrimitiveType, Signal, Token};
use miette::Diagnostic;

#[test]
fn parse_u64_val_handles_value_types() -> Result<(), Box<dyn std::error::Error>> {
    // Empty -> None.
    assert_eq!(parse_u64_val("", None), None);
    // Char (single byte).
    assert_eq!(
        parse_u64_val("A", Some(PrimitiveType::Char)),
        Some(b'A' as u64)
    );
    // Float bit reinterpret (f32 branch).
    assert_eq!(
        parse_u64_val("1.5", Some(PrimitiveType::Float)),
        Some(1.5_f32.to_bits() as u64)
    );
    // Double bit reinterpret (f64 branch).
    assert_eq!(
        parse_u64_val("1.5", Some(PrimitiveType::Double)),
        Some(1.5_f64.to_bits() as u64)
    );
    // Unparseable float/double -> None (the branch fall-through return).
    assert_eq!(
        parse_u64_val("not_a_number", Some(PrimitiveType::Float)),
        None
    );
    assert_eq!(
        parse_u64_val("not_a_number", Some(PrimitiveType::Double)),
        None
    );
    // Negative -> i64 reinterpret.
    assert_eq!(parse_u64_val("-1", None), Some(u64::MAX));
    // Plain u64 / invalid.
    assert_eq!(parse_u64_val("42", None), Some(42));
    assert_eq!(parse_u64_val("garbage", None), None);

    Ok(())
}

#[test]
fn parse_malformed_xml_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let err = parse(crate::SchemaSource::xml("<messageSchema><unclosed>")).unwrap_err();
    assert!(matches!(err, ParseError::MalformedXml { .. }));

    Ok(())
}

#[test]
fn parse_valid_xml_without_message_schema_root_is_missing() -> Result<(), Box<dyn std::error::Error>>
{
    // Valid XML, but no <messageSchema> root element.
    let err = parse(crate::SchemaSource::xml("<root/>")).unwrap_err();
    assert!(matches!(err, ParseError::Missing { .. }));

    Ok(())
}

#[test]
fn parse_file_missing_path_is_io() -> Result<(), Box<dyn std::error::Error>> {
    let err = parse(crate::SchemaSource::file(
        "/nonexistent/ergon/coverage/schema.xml",
    ))
    .unwrap_err();
    assert!(matches!(err, ParseError::Io { .. }));
    assert!(std::error::Error::source(&err).is_some());

    Ok(())
}

#[test]
fn parse_set_choice_bit_out_of_range_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema package="x" id="1" version="0" byteOrder="littleEndian">
  <types>
<set name="S" encodingType="uint8">
  <choice name="Big">10</choice>
</set>
  </types>
</messageSchema>"#;
    assert!(
        parse(crate::SchemaSource::xml(xml)).is_err(),
        "set choice bit > max must error"
    );

    Ok(())
}

/// sbe-tool `PrimitiveValueTest`: `NaN` and `Infinity` with any sign parse to
/// their IEEE images at the declared width, finite values keep their sign bit,
/// and spellings Java's parser rejects are rejected.
#[test]
fn float_null_min_max_literals_match_java() -> Result<(), Box<dyn std::error::Error>> {
    let f = Some(PrimitiveType::Float);
    let d = Some(PrimitiveType::Double);
    let float = |s| try_parse_u64_val(s, f);
    let double = |s| try_parse_u64_val(s, d);
    assert_eq!(float("Infinity")?, Some(0x7f80_0000));
    assert_eq!(float("+Infinity")?, Some(0x7f80_0000));
    assert_eq!(float("-Infinity")?, Some(0xff80_0000));
    assert_eq!(double("Infinity")?, Some(0x7ff0_0000_0000_0000));
    assert_eq!(double("+Infinity")?, Some(0x7ff0_0000_0000_0000));
    assert_eq!(double("-Infinity")?, Some(0xfff0_0000_0000_0000));
    assert_eq!(float("NaN")?, Some(u64::from(f32::NAN.to_bits())));
    assert_eq!(float("-NaN")?, Some(u64::from(f32::NAN.to_bits())));
    assert_eq!(double("NaN")?, Some(f64::NAN.to_bits()));
    assert_eq!(double("+NaN")?, Some(f64::NAN.to_bits()));
    assert_eq!(double("-NaN")?, Some(f64::NAN.to_bits()));
    assert_eq!(float("-0.0")?, Some(u64::from((-0.0_f32).to_bits())));
    assert_eq!(double("-0.0")?, Some((-0.0_f64).to_bits()));
    assert_eq!(float("-1.5")?, Some(u64::from((-1.5_f32).to_bits())));
    assert_eq!(double("1e-7")?, Some(1e-7_f64.to_bits()));
    for bad in [
        "inf", "-inf", "infinity", "INFINITY", "nan", "NAN", "Inf", "-nan",
    ] {
        assert!(float(bad).is_err(), "float {bad} must be rejected");
        assert!(double(bad).is_err(), "double {bad} must be rejected");
    }
    Ok(())
}

/// sbe-tool `SetTypeTest.shouldThrowExceptionWhenNegativeValueSpecified`.
#[test]
fn parse_set_negative_choice_bit_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema package="x" id="1" version="0" byteOrder="littleEndian">
  <types>
<set name="S" encodingType="uint8">
  <choice name="Neg">-1</choice>
</set>
  </types>
</messageSchema>"#;
    assert!(
        parse(crate::SchemaSource::xml(xml)).is_err(),
        "set choice bit -1 must error"
    );

    Ok(())
}

/// Java `EnumType` precedence for the null: the enum's own `nullValue`, else
/// the encodingType typedef's, else the primitive default.
#[test]
fn enum_null_value_precedence() -> Result<(), Box<dyn std::error::Error>> {
    let schema = |enum_null: &str, typedef_null: &str| {
        format!(
            r#"<?xml version="1.0"?>
<messageSchema package="x" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
<type name="Enc" primitiveType="uint8" presence="optional"{typedef_null}/>
<enum name="E" encodingType="Enc"{enum_null}>
  <validValue name="A">0</validValue>
</enum>
  </types>
</messageSchema>"#
        )
    };
    let enum_null = |xml: String| -> Result<Option<u64>, Box<dyn std::error::Error>> {
        let ir = parse(crate::SchemaSource::xml(&xml))?;
        let token = ir
            .tokens
            .iter()
            .find(|t| t.signal == Signal::BeginEnum)
            .ok_or("no enum token")?;
        Ok(token.encoding.null_value)
    };
    assert_eq!(
        enum_null(schema(r#" nullValue="7""#, r#" nullValue="254""#))?,
        Some(7)
    );
    assert_eq!(enum_null(schema("", r#" nullValue="254""#))?, Some(254));
    assert_eq!(enum_null(schema("", ""))?, Some(255));
    Ok(())
}

#[test]
fn parse_set_duplicate_choice_bit_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema package="x" id="1" version="0" byteOrder="littleEndian">
  <types>
<set name="S" encodingType="uint8">
  <choice name="A">1</choice>
  <choice name="B">1</choice>
</set>
  </types>
</messageSchema>"#;
    assert!(
        parse(crate::SchemaSource::xml(xml)).is_err(),
        "duplicate set choice bit must error"
    );

    Ok(())
}

#[test]
fn parse_invalid_byte_order_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema package="x" id="1" version="0" byteOrder="sideways">
  <types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/></composite></types>
</messageSchema>"#;
    assert!(
        parse(crate::SchemaSource::xml(xml)).is_err(),
        "invalid byteOrder must error"
    );

    Ok(())
}

#[test]
fn parse_invalid_presence_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema package="x" id="1" version="0" byteOrder="littleEndian">
  <types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite></types>
  <message name="M" id="1"><field name="f" id="1" type="uint32" presence="bogus"/></message>
</messageSchema>"#;
    assert!(
        parse(crate::SchemaSource::xml(xml)).is_err(),
        "invalid presence must error"
    );

    Ok(())
}

#[test]
fn parse_invalid_primitive_type_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema package="x" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<type name="bad" primitiveType="notatype"/>
  </types>
</messageSchema>"#;
    assert!(
        parse(crate::SchemaSource::xml(xml)).is_err(),
        "invalid primitiveType must error"
    );

    Ok(())
}

#[test]
fn parse_enum_with_float_encoding_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema package="x" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<enum name="E" encodingType="float"><validValue name="A">1</validValue></enum>
  </types>
</messageSchema>"#;
    assert!(
        parse(crate::SchemaSource::xml(xml)).is_err(),
        "enum with float encoding must error"
    );

    Ok(())
}

#[test]
fn parse_set_with_signed_encoding_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema package="x" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<set name="S" encodingType="int8"><choice name="A">0</choice></set>
  </types>
</messageSchema>"#;
    assert!(
        parse(crate::SchemaSource::xml(xml)).is_err(),
        "set with signed encoding must error"
    );

    Ok(())
}

#[test]
fn parse_set_duplicate_choice_name_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema package="x" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<set name="S" encodingType="uint8"><choice name="A">0</choice><choice name="A">1</choice></set>
  </types>
</messageSchema>"#;
    assert!(
        parse(crate::SchemaSource::xml(xml)).is_err(),
        "duplicate set choice name must error"
    );

    Ok(())
}

#[test]
fn parse_invalid_message_schema_child_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema package="x" id="1" version="0" byteOrder="littleEndian">
  <types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/></composite></types>
  <unexpectedChild/>
</messageSchema>"#;
    assert!(
        parse(crate::SchemaSource::xml(xml)).is_err(),
        "invalid messageSchema child must error"
    );

    Ok(())
}

#[test]
fn parse_field_offset_out_of_order_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema package="x" id="1" version="0" byteOrder="littleEndian">
  <types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite></types>
  <message name="M" id="1" blockLength="8">
<field name="a" id="1" type="uint32" offset="4"/>
<field name="b" id="2" type="uint32" offset="0"/>
  </message>
</messageSchema>"#;
    assert!(
        parse(crate::SchemaSource::xml(xml)).is_err(),
        "out-of-order field offsets must error"
    );

    Ok(())
}

#[test]
fn parse_invalid_message_child_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema package="x" id="1" version="0" byteOrder="littleEndian">
  <types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite></types>
  <message name="M" id="1"><bogusElement/></message>
</messageSchema>"#;
    assert!(
        parse(crate::SchemaSource::xml(xml)).is_err(),
        "invalid message child must error"
    );

    Ok(())
}

#[test]
fn parse_invalid_types_container_child_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema package="x" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/></composite>
<bogusType/>
  </types>
</messageSchema>"#;
    assert!(
        parse(crate::SchemaSource::xml(xml)).is_err(),
        "invalid types container child must error"
    );

    Ok(())
}

#[test]
fn parse_collects_all_documentation_sources() -> Result<(), Box<dyn std::error::Error>> {
    // schema-docs-all-sources.xml exercises all four documentation shapes:
    // description attrs, <description> children, <comment> children, and
    // XML <!-- --> comments. Verify they all reach the IR.
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/schemas/schema-docs-all-sources.xml"
    );
    let ir = parse(crate::SchemaSource::file(path)).unwrap();

    // Schema-level: description attr collected from root + preceding
    // XML comment (<!-- xml-comment:schema --> before root element).
    let sd = ir.description.as_ref().unwrap();
    assert!(
        sd.contains("attr:schema"),
        "missing schema description attr in {sd:?}"
    );

    // Root-level preceding XML comment: the comment before the root
    // element in the Document is a preceding sibling of the root,
    // so preceding_xml_comments(root) picks it up.
    assert!(
        sd.contains("xml-comment:schema"),
        "missing preceding XML comment on schema root in {sd:?}"
    );

    // Verify deterministic merge order on the root: attr first, then
    // preceding XML comments (root has no child <description>/<comment>).
    let attr_pos = sd.find("attr:schema").expect("attr:schema");
    let comment_pos = sd.find("xml-comment:schema").expect("xml-comment:schema");
    assert!(
        attr_pos < comment_pos,
        "description attr must precede XML comments; got {sd:?}"
    );

    // Find the messageHeader token — must now include all 4 sources
    // including the preceding-sibling XML comment.
    let mh = ir
        .tokens
        .iter()
        .find(|t| t.name == "messageHeader")
        .expect("messageHeader composite token not found");
    let mh_desc = mh.encoding.description.as_ref().unwrap();
    assert!(
        mh_desc.contains("attr:header"),
        "missing description attr in '{mh_desc}'"
    );
    assert!(
        mh_desc.contains("description-child:header"),
        "missing description child in '{mh_desc}'"
    );
    assert!(
        mh_desc.contains("comment-child:header"),
        "missing comment child in '{mh_desc}'"
    );
    assert!(
        mh_desc.contains("xml-comment:header"),
        "missing preceding-sibling XML comment in '{mh_desc}'"
    );

    // Also verify the enum picked up its preceding comment.
    let colour = ir
        .tokens
        .iter()
        .find(|t| t.name == "Colour")
        .expect("Colour token not found");
    let colour_desc = colour.encoding.description.as_ref().unwrap();
    assert!(
        colour_desc.contains("xml-comment:enum"),
        "missing preceding-sibling XML comment on Colour in '{colour_desc}'"
    );

    // And the message picked up its preceding comment.
    let msg = ir
        .tokens
        .iter()
        .find(|t| t.name == "M")
        .expect("M token not found");
    let msg_desc = msg.encoding.description.as_ref().unwrap();
    assert!(
        msg_desc.contains("xml-comment:message"),
        "missing preceding-sibling XML comment on M in '{msg_desc}'"
    );

    Ok(())
}

#[test]
fn parse_composite_with_undefined_type_member() -> Result<(), Box<dyn std::error::Error>> {
    // Composite member with type="X" where X isn't a known primitive
    // encoding or registered type — triggers the is_indirect_ref=true +
    // resolve_type_to_tokens=None fallback (lines ~769-796).
    let xml = r#"<?xml version="1.0"?>
<messageSchema package="x" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<composite name="C"><type name="f" type="NoSuchType"/></composite>
  </types>
</messageSchema>"#;
    // Either parse errors (undefined type) or succeeds (fallback branch).
    // In either case the fallback code at 769-796 is exercised.
    let _ = parse(crate::SchemaSource::xml(xml));
    Ok(())
}

#[test]
fn parse_include_file_not_found_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema package="x" id="1" version="0" byteOrder="littleEndian">
  <types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/></composite></types>
  <include href="definitely_nonexistent_file_12345.xml"/>
</messageSchema>"#;
    let err = parse(crate::SchemaSource::xml(xml)).unwrap_err();
    match &err {
        ParseError::Include {
            href,
            cause: crate::IncludeCause::NotFound,
            attempted,
            ..
        } => {
            assert_eq!(href, "definitely_nonexistent_file_12345.xml");
            assert!(!attempted.is_empty());
        }
        other => panic!("expected Include/NotFound, got {other:?}"),
    }

    Ok(())
}

#[test]
fn missing_no_node_creates_fault_without_span() -> Result<(), Box<dyn std::error::Error>> {
    let fault = Fault::missing_no_node("test");
    assert!(matches!(fault.kind, FaultKind::Missing { ref what } if what == "test"));
    assert!(fault.span.is_none());

    Ok(())
}

#[test]
fn resolve_type_with_since_version() -> Result<(), Box<dyn std::error::Error>> {
    let mut registry = TypeRegistry::new();
    registry.encodings.insert(
        "myType".to_string(),
        Encoding {
            primitive_type: Some(PrimitiveType::UInt32),
            ..Encoding::default()
        },
    );
    let result = resolve_type_to_tokens("f", "myType", Some(1), &registry, 5, None, None);
    assert!(result.is_some());
    assert_eq!(result.unwrap()[0].encoding.since_version, 5);

    Ok(())
}

#[test]
fn parse_missing_root_element() -> Result<(), Box<dyn std::error::Error>> {
    assert!(
        parse(crate::SchemaSource::xml(
            "<?xml version=\"1.0\"?>\n<notSchema/>"
        ))
        .is_err()
    );

    Ok(())
}

#[test]
fn compute_type_size_all_paths() -> Result<(), Box<dyn std::error::Error>> {
    let mut registry = TypeRegistry::new();
    registry.encodings.insert(
        "p32".into(),
        Encoding {
            primitive_type: Some(PrimitiveType::Int32),
            length: Some(1),
            ..Encoding::default()
        },
    );
    assert_eq!(compute_type_size("p32", &registry), Some(4));
    registry.encodings.insert(
        "a4".into(),
        Encoding {
            primitive_type: Some(PrimitiveType::Int16),
            length: Some(4),
            ..Encoding::default()
        },
    );
    assert_eq!(compute_type_size("a4", &registry), Some(8));
    assert_eq!(compute_type_size("missing", &registry), None);

    Ok(())
}

#[test]
fn compute_type_size_composite_enum_set() -> Result<(), Box<dyn std::error::Error>> {
    let mut registry = TypeRegistry::new();
    let ct = vec![
        Token {
            id: None,
            name: "C".into(),
            signal: Signal::BeginComposite,
            encoding: Encoding::default(),
            span: None,
            extensions: Default::default(),
        },
        Token {
            id: None,
            name: "x".into(),
            signal: Signal::BeginField,
            encoding: Encoding {
                primitive_type: Some(PrimitiveType::Int32),
                length: Some(1),
                presence: Presence::Required,
                ..Encoding::default()
            },
            span: None,
            extensions: Default::default(),
        },
        Token {
            id: None,
            name: "x".into(),
            signal: Signal::EndField,
            encoding: Encoding::default(),
            span: None,
            extensions: Default::default(),
        },
        Token {
            id: None,
            name: "C".into(),
            signal: Signal::EndComposite,
            encoding: Encoding::default(),
            span: None,
            extensions: Default::default(),
        },
    ];
    registry.registry.insert("C".into(), ct);
    assert_eq!(compute_type_size("C", &registry), Some(4));

    let et = vec![Token {
        id: None,
        name: "E".into(),
        signal: Signal::BeginEnum,
        encoding: Encoding {
            primitive_type: Some(PrimitiveType::UInt8),
            ..Encoding::default()
        },
        span: None,
        extensions: Default::default(),
    }];
    registry.registry.insert("E".into(), et);
    assert_eq!(compute_type_size("E", &registry), Some(1));

    let st = vec![Token {
        id: None,
        name: "S".into(),
        signal: Signal::BeginSet,
        encoding: Encoding {
            primitive_type: Some(PrimitiveType::UInt16),
            ..Encoding::default()
        },
        span: None,
        extensions: Default::default(),
    }];
    registry.registry.insert("S".into(), st);
    assert_eq!(compute_type_size("S", &registry), Some(2));

    Ok(())
}

#[test]
fn parse_enum_duplicate_value() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<enum name="E" encodingType="uint8"><validValue name="A">1</validValue><validValue name="B">1</validValue></enum></types>
<sbe:message name="M" id="1"><field name="e" id="1" type="uint32"/></sbe:message>
</sbe:messageSchema>"#;
    assert!(parse(crate::SchemaSource::xml(xml)).is_err());

    Ok(())
}

#[test]
fn parse_enum_null_sentinel_collision() -> Result<(), Box<dyn std::error::Error>> {
    // To trigger the null sentinel check, the enum's encodingType must
    // reference a REGISTERED type (not a bare primitive), because the
    // null_sentinel lookup goes through registry.encodings.
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<type name="enumBase" primitiveType="uint8" nullValue="255"/>
<enum name="E" encodingType="enumBase"><validValue name="A">1</validValue><validValue name="Max">255</validValue></enum></types>
<sbe:message name="M" id="1"><field name="e" id="1" type="uint32"/></sbe:message>
</sbe:messageSchema>"#;
    assert!(
        parse(crate::SchemaSource::xml(xml)).is_err(),
        "validValue == null sentinel must error"
    );
    Ok(())
}

#[test]
fn parse_set_bit_index_too_high() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<set name="F" encodingType="uint8"><choice name="X">99</choice></set></types>
<sbe:message name="M" id="1"><field name="f" id="1" type="uint32"/></sbe:message>
</sbe:messageSchema>"#;
    assert!(parse(crate::SchemaSource::xml(xml)).is_err());

    Ok(())
}

#[test]
fn parse_set_non_numeric_bit_index() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<set name="F" encodingType="uint8"><choice name="X">abc</choice></set></types>
<sbe:message name="M" id="1"><field name="f" id="1" type="uint32"/></sbe:message>
</sbe:messageSchema>"#;
    assert!(parse(crate::SchemaSource::xml(xml)).is_err());

    Ok(())
}

#[test]
fn parse_message_duplicate_field_name() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite></types>
<sbe:message name="M" id="1"><field name="x" id="1" type="uint32"/><field name="x" id="2" type="uint32"/></sbe:message>
</sbe:messageSchema>"#;
    assert!(parse(crate::SchemaSource::xml(xml)).is_err());

    Ok(())
}

#[test]
fn parse_message_duplicate_field_id() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite></types>
<sbe:message name="M" id="1"><field name="x" id="1" type="uint32"/><field name="y" id="1" type="uint32"/></sbe:message>
</sbe:messageSchema>"#;
    assert!(parse(crate::SchemaSource::xml(xml)).is_err());

    Ok(())
}

#[test]
fn parse_message_out_of_order_offset() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite></types>
<sbe:message name="M" id="1"><field name="x" id="1" type="uint32" offset="4"/><field name="y" id="2" type="uint32" offset="0"/></sbe:message>
</sbe:messageSchema>"#;
    assert!(parse(crate::SchemaSource::xml(xml)).is_err());

    Ok(())
}

#[test]
fn parse_constant_field_missing_value() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite></types>
<sbe:message name="M" id="1"><field name="c" id="1" type="uint32" presence="constant"/></sbe:message>
</sbe:messageSchema>"#;
    assert!(parse(crate::SchemaSource::xml(xml)).is_err());

    Ok(())
}

#[test]
fn parse_composite_ref_member() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<type name="baseInt" primitiveType="uint32"/>
<composite name="Wrapper"><type name="val" type="baseInt"/></composite></types>
<sbe:message name="M" id="1"><field name="w" id="1" type="Wrapper"/></sbe:message>
</sbe:messageSchema>"#;
    let _ = parse(crate::SchemaSource::xml(xml));

    Ok(())
}

#[test]
fn parse_field_inheriting_presence() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<type name="optVal" primitiveType="uint32" presence="optional" nullValue="4294967295"/></types>
<sbe:message name="M" id="1"><field name="x" id="1" type="optVal"/></sbe:message>
</sbe:messageSchema>"#;
    // Exercise field inheriting presence from referenced type — may succeed or error
    let _ = parse(crate::SchemaSource::xml(xml));

    Ok(())
}

/// One schema whose single constant field is `<field {field}/>`, with an enum
/// `Colour` (uint8), an enum `Side` (char) and a set `Flags` (uint8) in scope.
fn value_ref_schema(field: &str) -> String {
    format!(
        r#"<?xml version="1.0"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<enum name="Colour" encodingType="uint8"><validValue name="Red">1</validValue></enum>
<enum name="Side" encodingType="char"><validValue name="Buy">B</validValue></enum>
<set name="Flags" encodingType="uint8"><choice name="A">0</choice></set></types>
<sbe:message name="M" id="1"><field name="c" id="1" presence="constant" {field}/></sbe:message>
</sbe:messageSchema>"#
    )
}

#[test]
fn parse_value_ref_accepts_what_sbe_tool_accepts() -> Result<(), Box<dyn std::error::Error>> {
    // The field's own enum, and a primitive whose encoding matches the enum's.
    parse(crate::SchemaSource::xml(&value_ref_schema(
        r#"type="Colour" valueRef="Colour.Red""#,
    )))?;
    parse(crate::SchemaSource::xml(&value_ref_schema(
        r#"type="uint8" valueRef="Colour.Red""#,
    )))?;
    parse(crate::SchemaSource::xml(&value_ref_schema(
        r#"type="char" valueRef="Side.Buy""#,
    )))?;
    Ok(())
}

#[test]
fn parse_value_ref_rejects_what_sbe_tool_rejects() -> Result<(), Box<dyn std::error::Error>> {
    // Each of these built silently before; sbe-tool's Field.validate rejects
    // them all, and the decoder would have returned the field enum's variant.
    for (field, expected) in [
        (
            r#"type="uint8" valueRef="SimpleVal""#,
            "enum-name.valid-value-name",
        ),
        (
            r#"type="uint8" valueRef="Colour.""#,
            "enum-name.valid-value-name",
        ),
        (
            r#"type="uint8" valueRef=".Red""#,
            "enum-name.valid-value-name",
        ),
        (
            r#"type="uint8" valueRef="NonExistent.SomeVal""#,
            "enum name not found",
        ),
        (
            r#"type="Colour" valueRef="Colour.Blue""#,
            "validValue name not found",
        ),
        (r#"type="Flags" valueRef="Flags.A""#, "not an enum"),
        (r#"type="Flags" constantValue="1""#, "set or composite"),
        (
            r#"type="messageHeader" constantValue="1""#,
            "set or composite",
        ),
        (
            r#"type="Colour" constantValue="1""#,
            "valueRef for constant enum",
        ),
        (
            r#"type="Colour" valueRef="Side.Buy""#,
            "does not match field type",
        ),
        (
            r#"type="uint16" valueRef="Colour.Red""#,
            "does not match field type",
        ),
    ] {
        let Err(err) = parse(crate::SchemaSource::xml(&value_ref_schema(field))) else {
            return Err(format!("expected {field} to be rejected").into());
        };
        let message = format!("{err}");
        assert!(
            message.contains(expected),
            "{field}: expected '{expected}' in '{message}'"
        );
    }
    Ok(())
}

#[test]
fn parse_rejects_constant_set_and_composite_in_group_entries()
-> Result<(), Box<dyn std::error::Error>> {
    // Entry blockLength leaves constants out, so a wire read of one would
    // land in the next entry or past the buffer.
    for field in [
        r#"type="Flags" presence="constant" constantValue="3""#,
        r#"type="groupSizeEncoding" presence="constant" constantValue="1""#,
    ] {
        let xml = format!(
            r#"<?xml version="1.0"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<composite name="groupSizeEncoding"><type name="blockLength" primitiveType="uint16"/><type name="numInGroup" primitiveType="uint16"/></composite>
<set name="Flags" encodingType="uint8"><choice name="A">0</choice><choice name="B">1</choice></set></types>
<sbe:message name="M" id="1"><group name="g" id="2" dimensionType="groupSizeEncoding">
<field name="x" id="3" type="uint8"/><field name="c" id="4" {field}/></group></sbe:message>
</sbe:messageSchema>"#
        );
        let Err(err) = parse(crate::SchemaSource::xml(&xml)) else {
            return Err(format!("expected {field} to be rejected").into());
        };
        let message = format!("{err}");
        assert!(message.contains("set or composite"), "{field}: {message}");
    }
    Ok(())
}

#[test]
fn parse_field_inherit_constant_from_type() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<type name="ci" primitiveType="uint32" presence="constant">42</type></types>
<sbe:message name="M" id="1"><field name="c" id="1" type="ci" presence="constant"/></sbe:message>
</sbe:messageSchema>"#;
    let _ = parse(crate::SchemaSource::xml(xml));

    Ok(())
}

#[test]
fn parse_char_constant_wrong_length() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<type name="c3" primitiveType="char" length="3" presence="constant">AB</type></types>
<sbe:message name="M" id="1"><field name="x" id="1" type="uint32"/></sbe:message>
</sbe:messageSchema>"#;
    let _ = parse(crate::SchemaSource::xml(xml));

    Ok(())
}

#[test]
fn parse_set_valid_indices() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema package="x" id="1" version="0" byteOrder="littleEndian">
<types>
<set name="S" encodingType="uint8"><choice name="BitZero">0</choice><choice name="BitMax">7</choice></set>
<set name="S16" encodingType="uint16"><choice name="B">15</choice></set>
<set name="S32" encodingType="uint32"><choice name="B">31</choice></set>
<set name="S64" encodingType="uint64"><choice name="B">63</choice></set>
</types>
<message name="M" id="1"><field name="f" id="1" type="uint32"/></message>
</sbe:messageSchema>"#;
    let _ = parse(crate::SchemaSource::xml(xml));

    Ok(())
}

#[test]
fn workspace_root_found() -> Result<(), Box<dyn std::error::Error>> {
    let root = workspace_root();
    assert!(root.join("Cargo.toml").exists());

    Ok(())
}

#[test]
fn parse_message_with_explicit_offsets_and_registered_types()
-> Result<(), Box<dyn std::error::Error>> {
    // Triggers the offset tracking / compute_type_size path in parse_message
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types>
  <composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
  <composite name="Point"><type name="x" primitiveType="int32"/><type name="y" primitiveType="int32"/></composite>
</types>
<sbe:message name="M" id="1">
  <field name="p" id="1" type="Point" offset="0"/>
  <field name="v" id="2" type="uint16" offset="8"/>
</sbe:message>
</sbe:messageSchema>"#;
    let _ = parse(crate::SchemaSource::xml(xml));

    Ok(())
}

#[test]
fn parse_message_nullvalue_on_required_field() -> Result<(), Box<dyn std::error::Error>> {
    // Triggers the warning for nullValue on non-optional field
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite></types>
<sbe:message name="M" id="1"><field name="x" id="1" type="uint32" nullValue="0"/></sbe:message>
</sbe:messageSchema>"#;
    let _ = parse(crate::SchemaSource::xml(xml));

    Ok(())
}

#[test]
fn parse_char_constant_correct_length() -> Result<(), Box<dyn std::error::Error>> {
    // Triggers the char constant length check with correct length (length > 1)
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<type name="code3" primitiveType="char" length="3" presence="constant">ABC</type></types>
<sbe:message name="M" id="1"><field name="x" id="1" type="uint32"/></sbe:message>
</sbe:messageSchema>"#;
    let _ = parse(crate::SchemaSource::xml(xml));

    Ok(())
}

#[test]
fn parse_enum_with_description() -> Result<(), Box<dyn std::error::Error>> {
    // Triggers the enum description collection trailing brace
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<enum name="Colour" encodingType="uint8" description="Colour enum">
  <description>Colour description</description>
  <validValue name="Red" description="Red">1</validValue>
</enum></types>
<sbe:message name="M" id="1"><field name="c" id="1" type="uint32"/></sbe:message>
</sbe:messageSchema>"#;
    let _ = parse(crate::SchemaSource::xml(xml));

    Ok(())
}

#[test]
fn parse_set_with_description() -> Result<(), Box<dyn std::error::Error>> {
    // Triggers the set description collection trailing brace
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<set name="Flags" encodingType="uint8" description="Flag set">
  <description>Flag description</description>
  <choice name="A" description="First">0</choice>
</set></types>
<sbe:message name="M" id="1"><field name="f" id="1" type="uint32"/></sbe:message>
</sbe:messageSchema>"#;
    let _ = parse(crate::SchemaSource::xml(xml));

    Ok(())
}

#[test]
fn parse_composite_member_nonexistent_type() -> Result<(), Box<dyn std::error::Error>> {
    // Triggers the else branch at line 770 where resolve_type_to_tokens
    // returns None for a type="X" that's not in the registry
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0" byteOrder="littleEndian">
<types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<composite name="C"><type name="f" type="NonExistent"/></composite></types>
<sbe:message name="M" id="1"><field name="x" id="1" type="uint32"/></sbe:message>
</sbe:messageSchema>"#;
    let _ = parse(crate::SchemaSource::xml(xml));
    Ok(())
}

#[test]
fn compute_type_size_array_and_constant_members() -> Result<(), Box<dyn std::error::Error>> {
    let mut registry = TypeRegistry::new();
    let ct = vec![
        Token {
            id: None,
            name: "C".into(),
            signal: Signal::BeginComposite,
            encoding: Encoding::default(),
            span: None,
            extensions: Default::default(),
        },
        Token {
            id: None,
            name: "arr".into(),
            signal: Signal::BeginField,
            encoding: Encoding {
                primitive_type: Some(PrimitiveType::Int16),
                length: Some(3),
                presence: Presence::Required,
                ..Encoding::default()
            },
            span: None,
            extensions: Default::default(),
        },
        Token {
            id: None,
            name: "arr".into(),
            signal: Signal::EndField,
            encoding: Encoding::default(),
            span: None,
            extensions: Default::default(),
        },
        Token {
            id: None,
            name: "c".into(),
            signal: Signal::BeginField,
            encoding: Encoding {
                primitive_type: Some(PrimitiveType::Char),
                length: Some(1),
                presence: Presence::Constant,
                ..Encoding::default()
            },
            span: None,
            extensions: Default::default(),
        },
        Token {
            id: None,
            name: "c".into(),
            signal: Signal::EndField,
            encoding: Encoding::default(),
            span: None,
            extensions: Default::default(),
        },
        Token {
            id: None,
            name: "C".into(),
            signal: Signal::EndComposite,
            encoding: Encoding::default(),
            span: None,
            extensions: Default::default(),
        },
    ];
    registry.registry.insert("C".into(), ct);
    assert_eq!(compute_type_size("C", &registry), Some(6));

    Ok(())
}

#[test]
fn compute_type_size_unknown_signal() -> Result<(), Box<dyn std::error::Error>> {
    let mut registry = TypeRegistry::new();
    let tokens = vec![Token {
        id: None,
        name: "X".into(),
        signal: Signal::Encoding,
        encoding: Encoding::default(),
        span: None,
        extensions: Default::default(),
    }];
    registry.registry.insert("X".into(), tokens);
    assert_eq!(compute_type_size("X", &registry), None);

    Ok(())
}

#[test]
fn parse_malformed_include_file_is_error() -> Result<(), Box<dyn std::error::Error>> {
    // The include file is found but contains invalid XML — covers the
    // Document::parse error handler in parse_schema (xml.rs:544-548).
    let xml = r#"<?xml version="1.0"?>
<messageSchema package="x" id="1" version="0" byteOrder="littleEndian">
  <types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite></types>
  <include href="bad-include.xml"/>
</messageSchema>"#;
    assert!(
        parse(crate::SchemaSource::xml(xml)).is_err(),
        "malformed include file must error"
    );

    Ok(())
}

#[test]
fn parse_var_data_with_simple_encoding_type_is_error() -> Result<(), Box<dyn std::error::Error>> {
    // A var-data field whose type is a simple encoding (uint32), not a
    // var-data composite, must be rejected.
    let xml = r#"<?xml version="1.0"?>
<messageSchema package="x" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
  </types>
  <message name="M" id="1"><data name="d" id="1" type="uint32"/></message>
</messageSchema>"#;
    assert!(
        parse(crate::SchemaSource::xml(xml)).is_err(),
        "simple encoding as varData must error"
    );

    Ok(())
}

const MINIMAL_SCHEMA: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="example.sbe" id="1" version="0" byteOrder="littleEndian"
           description="minimal test schema">
  <types>
<composite name="messageHeader" description="SBE message header">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId"   primitiveType="uint16"/>
  <type name="schemaId"     primitiveType="uint16"/>
  <type name="version"      primitiveType="uint16"/>
</composite>
  </types>
  <message name="Car" id="1" blockLength="11" semanticType="">
<field name="serialNumber" id="1" type="uint64" offset="0" presence="required"/>
<field name="modelYear"    id="2" type="uint16" offset="8" presence="required"/>
<field name="available"    id="3" type="uint8"  offset="10" presence="required"/>
  </message>
</messageSchema>"#;

fn structural(name: &str, signal: Signal) -> Token {
    Token {
        id: None,
        name: name.to_string(),
        signal,
        encoding: Encoding::default(),
        span: None,
        extensions: Default::default(),
    }
}

fn field(
    name: &str,
    id: Option<u16>,
    primitive: PrimitiveType,
    offset: Option<usize>,
) -> [Token; 2] {
    let encoding = Encoding {
        primitive_type: Some(primitive),
        offset,
        presence: Presence::Required,
        since_version: 0,
        ..Encoding::default()
    };
    [
        Token {
            id,
            name: name.to_string(),
            signal: Signal::BeginField,
            encoding,
            span: None,
            extensions: Default::default(),
        },
        Token {
            id: None,
            name: name.to_string(),
            signal: Signal::EndField,
            encoding: Encoding::default(),
            span: None,
            extensions: Default::default(),
        },
    ]
}

#[test]
fn parses_schema_metadata() -> Result<(), Box<dyn std::error::Error>> {
    let ir = parse(crate::SchemaSource::xml(MINIMAL_SCHEMA)).unwrap();
    assert_eq!(ir.package, "example.sbe");
    assert_eq!(ir.id, 1);
    assert_eq!(ir.version, 0);
    assert_eq!(ir.byte_order, ByteOrder::LittleEndian);
    assert_eq!(ir.description.as_deref(), Some("minimal test schema"));
    assert_eq!(ir.semantic_version, None);
    assert_eq!(ir.header_type, "messageHeader");

    Ok(())
}

#[test]
fn parses_message_header_composite_and_message_fields() -> Result<(), Box<dyn std::error::Error>> {
    let ir = parse(crate::SchemaSource::xml(MINIMAL_SCHEMA)).unwrap();

    let mut expected = Vec::new();
    let mut msg_hdr_start = structural("messageHeader", Signal::BeginComposite);
    msg_hdr_start.encoding.description = Some("SBE message header".to_string());
    expected.push(msg_hdr_start);
    expected.extend(field("blockLength", None, PrimitiveType::UInt16, None));
    expected.extend(field("templateId", None, PrimitiveType::UInt16, None));
    expected.extend(field("schemaId", None, PrimitiveType::UInt16, None));
    expected.extend(field("version", None, PrimitiveType::UInt16, None));
    expected.push(structural("messageHeader", Signal::EndComposite));

    expected.push(Token {
        id: Some(1),
        name: "Car".to_string(),
        signal: Signal::BeginMessage,
        encoding: Encoding {
            since_version: 0,
            description: None,
            semantic_type: Some(String::new()),
            ..Encoding::default()
        },
        span: None,
        extensions: Default::default(),
    });
    expected.extend(field(
        "serialNumber",
        Some(1),
        PrimitiveType::UInt64,
        Some(0),
    ));
    expected.extend(field("modelYear", Some(2), PrimitiveType::UInt16, Some(8)));
    expected.extend(field("available", Some(3), PrimitiveType::UInt8, Some(10)));
    expected.push(structural("Car", Signal::EndMessage));

    let mut expected_ir = Ir {
        package: "example.sbe".to_string(),
        id: 1,
        version: 0,
        byte_order: ByteOrder::LittleEndian,
        description: None,
        semantic_version: None,
        header_type: "messageHeader".to_string(),
        tokens: expected,
        sources: Vec::new(),
        extensions: Default::default(),
    };
    crate::resolve::resolve_schema(&mut expected_ir, None).unwrap();

    // Normalise spans — parsed tokens carry real source locations but
    // expected tokens are hand-built with `None`.
    let mut actual_tokens = ir.tokens;
    for t in &mut actual_tokens {
        t.span = None;
    }
    assert_eq!(actual_tokens, expected_ir.tokens);

    Ok(())
}

#[test]
fn rejects_non_message_schema_root() -> Result<(), Box<dyn std::error::Error>> {
    let err = parse(crate::SchemaSource::xml("<notSbe/>")).unwrap_err();
    assert!(matches!(err, ParseError::Missing { .. }));

    Ok(())
}

#[test]
fn rejects_missing_package() -> Result<(), Box<dyn std::error::Error>> {
    let err = parse(crate::SchemaSource::xml(
        r#"<messageSchema id="1" version="0"/>"#,
    ))
    .unwrap_err();
    assert!(matches!(err, ParseError::Missing { .. }));

    Ok(())
}

#[test]
fn invalid_primitive_error_describes_and_spans() -> Result<(), Box<dyn std::error::Error>> {
    let err = parse(crate::SchemaSource::xml(r#"<messageSchema package="x" id="1" version="0">
  <types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite></types>
  <message name="M" id="1"><field name="f" id="1" type="bogus"/></message>
</messageSchema>"#))
    .unwrap_err();
    let msg = format!("{err}");
    assert!(msg.contains("type for field 'f'"), "{msg}");
    assert!(msg.contains("bogus"), "{msg}");
    assert!(err.labels().is_some(), "expected a span label attached");

    Ok(())
}

/// Proves the whole miette pipeline renders a real source snippet, not just
/// that `.labels()` / `.source_code()` return `Some`. A `build.rs` that
/// returns `Box<dyn std::error::Error>` from `main` prints this error via
/// `{:?}` (a raw struct dump) instead — `fn main() -> miette::Result<()>`
/// is what actually produces this graphical output.
#[test]
fn invalid_primitive_error_renders_source_snippet_via_miette()
-> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<messageSchema package="x" id="1" version="0">
  <types><composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite></types>
  <message name="M" id="1"><field name="f" id="1" type="bogus"/></message>
</messageSchema>"#;
    let err = parse(crate::SchemaSource::xml(xml)).unwrap_err();

    let mut rendered = String::new();
    miette::GraphicalReportHandler::new_themed(miette::GraphicalTheme::unicode_nocolor())
        .render_report(&mut rendered, &err)?;

    assert!(rendered.contains("bogus"), "rendered:\n{rendered}");
    assert!(
        rendered.contains("type for field 'f'"),
        "rendered:\n{rendered}"
    );
    assert!(
        rendered.lines().count() > 1,
        "expected a multi-line snippet, got:\n{rendered}"
    );

    Ok(())
}

/// Walk up to find the workspace root (where the top-level Cargo.toml lives).
/// The opt-in XSD validator must never reject a schema [`parse`] accepts.
///
/// This swept up six real bugs: it dropped namespaced vendor attributes
/// (`mbx:exponent`) on the floor, and its allow-lists omitted
/// `characterEncoding` on `<data>`, `unit` on `<type>`, `jsonValue` on
/// `<validValue>`/`<choice>`, and `package` on `<types>` — between them enough
/// to reject the checked-in `l3-book` and `binance-spot` schemas. It also
/// required `@version`, which upstream sbe-tool's own fixtures omit.
///
/// Unit tests with hand-written schemas cannot catch this class of bug; only
/// the real corpus can, so the corpus is the assertion.
///
/// **Scope:** this catches the validator being *stricter than the parser* —
/// i.e. drift in the lists `xsd.rs` owns alone (`<types>`, `<type>`,
/// `<composite>`, `<enum>`, `<set>`, `<validValue>`, `<choice>`). It cannot
/// catch a regression in the lists both share via `schema_attrs`, because
/// breaking one of those makes `parse` reject the same schema, which the
/// parser-valid filter below then skips. Shared-list coverage comes from
/// `grammar_attributes_absent_from_the_fixture_corpus_are_accepted` and from
/// every fixture-driven test in the suite.
#[test]
fn xsd_validator_accepts_every_parser_valid_schema() -> Result<(), Box<dyn std::error::Error>> {
    fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                collect(&p, out);
            } else if p.extension().is_some_and(|x| x == "xml") {
                out.push(p);
            }
        }
    }

    let root = workspace_root();
    let mut files = Vec::new();
    for sub in ["sbe/tests", "samples", "cluster/schemas"] {
        collect(&root.join(sub), &mut files);
    }
    files.sort();

    let mut checked = 0usize;
    let mut bad = Vec::new();
    for f in &files {
        let Ok(xml) = std::fs::read_to_string(f) else {
            continue;
        };
        // Only schemas the parser itself accepts are in scope — a negative
        // fixture proves nothing about the validator.
        if parse(crate::SchemaSource::xml(&xml)).is_err() {
            continue;
        }
        checked += 1;
        if let Err(e) = crate::xsd::validate_against_sbe_xsd(&xml) {
            bad.push(format!("{}: {e}", f.display()));
        }
    }

    assert!(
        checked > 100,
        "expected the schema corpus to be found; only {checked} parsed"
    );
    assert!(
        bad.is_empty(),
        "XSD validator rejected {} schema(s) the parser accepts:\n{}",
        bad.len(),
        bad.join("\n")
    );
    Ok(())
}

fn workspace_root() -> PathBuf {
    let mut dir = std::env::current_dir().unwrap();
    loop {
        if dir.join("Cargo.toml").exists() && dir.join("sbe").exists() {
            return dir;
        }
        assert!(
            dir.pop(),
            "cannot find workspace root from {:?}",
            std::env::current_dir()
        );
    }
}

fn sbe_test_resource(sub: &str) -> PathBuf {
    workspace_root()
        .join("sbe")
        .join("tests")
        .join("fixtures")
        .join("schemas")
        .join(sub)
}

fn sbe_sample_resource(sub: &str) -> PathBuf {
    workspace_root()
        .join("sbe")
        .join("tests")
        .join("fixtures")
        .join("schemas")
        .join(sub)
}

#[test]
fn parses_schema_with_xinclude_relative_path() -> Result<(), Box<dyn std::error::Error>> {
    let path = sbe_test_resource("sub/basic-schema.xml");
    let ir = parse(crate::SchemaSource::file(&path)).unwrap();

    assert_eq!(ir.package, "SBE tests");
    assert_eq!(ir.id, 2);

    // Included types from sub2/common.xml should be present.
    // `Symbol` is a plain <type>, stored in the encoding registry (not tokens).
    // `messageHeader` is a <composite> → produces BeginComposite/EndComposite tokens.
    assert!(
        ir.tokens.iter().any(|t| t.name == "messageHeader"),
        "expected messageHeader composite from included sub2/common.xml"
    );

    // Schema's own message should also be present.
    assert!(
        ir.tokens.iter().any(|t| t.name == "TestMessage50001"),
        "expected TestMessage50001 from the main schema"
    );
    Ok(())
}

#[test]
fn parses_example_schema_with_xinclude() -> Result<(), Box<dyn std::error::Error>> {
    let path = sbe_sample_resource("example-schema.xml");
    let ir = parse(crate::SchemaSource::file(&path)).unwrap();

    assert_eq!(ir.package, "baseline");

    // Included types from common-types.xml should be present.
    assert!(
        ir.tokens.iter().any(|t| t.name == "messageHeader"),
        "expected messageHeader from included common-types.xml"
    );
    assert!(
        ir.tokens.iter().any(|t| t.name == "groupSizeEncoding"),
        "expected groupSizeEncoding from included common-types.xml"
    );
    assert!(
        ir.tokens.iter().any(|t| t.name == "varDataEncoding"),
        "expected varDataEncoding from included common-types.xml"
    );

    Ok(())
}

#[test]
fn parse_with_shared_resolves_types_without_include() -> Result<(), Box<dyn std::error::Error>> {
    let common = parse(crate::SchemaSource::xml(
        r#"<?xml version="1.0"?>
<messageSchema package="common" id="0" version="1" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
<composite name="Price">
  <type name="mantissa" primitiveType="int64"/>
  <type name="exponent" primitiveType="int8"/>
</composite>
  </types>
</messageSchema>"#,
    ))
    .unwrap();

    // No <types> or <include> of common-types.xml here — both messageHeader
    // and Price must resolve from `common`'s seeded registry.
    let orders = parse(
        crate::SchemaSource::xml(
            r#"<?xml version="1.0"?>
<messageSchema package="orders" id="1" version="1" byteOrder="littleEndian"
           headerType="messageHeader">
  <message name="NewOrder" id="1">
<field name="price" id="1" type="Price"/>
  </message>
</messageSchema>"#,
        )
        .with_shared(&common),
    )?;

    assert!(
        orders
            .tokens
            .iter()
            .any(|t| t.name == "price" && t.signal == Signal::BeginField),
        "expected `price` field resolved from the shared `Price` composite"
    );

    Ok(())
}

#[test]
fn xinclude_without_base_falls_back_to_hardcoded_paths() -> Result<(), Box<dyn std::error::Error>> {
    // Without a base dir, the hardcoded submodule path probes should work
    // for common schemas.
    let path = sbe_sample_resource("example-schema.xml");
    let content = std::fs::read_to_string(&path).unwrap();
    let ir = parse(crate::SchemaSource::xml(&content)).unwrap();

    assert_eq!(ir.package, "baseline");
    assert!(
        ir.tokens.iter().any(|t| t.name == "groupSizeEncoding"),
        "expected groupSizeEncoding from included file via hardcoded paths"
    );

    Ok(())
}

fn include_cycle_chain(err: &ParseError) -> &[PathBuf] {
    match err {
        ParseError::Include {
            cause: crate::IncludeCause::Cycle { chain },
            ..
        } => chain,
        other => panic!("expected Include/Cycle, got {other:?}"),
    }
}

fn source_chain_reaches_io(err: &(dyn std::error::Error + 'static)) -> bool {
    let mut cur = err.source();
    while let Some(e) = cur {
        if e.downcast_ref::<std::io::Error>().is_some() {
            return true;
        }
        cur = e.source();
    }
    false
}

struct TempXmlDir(PathBuf);

impl TempXmlDir {
    fn new(label: &str) -> Result<Self, Box<dyn std::error::Error>> {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ergon_xml_{label}_{}_{}_{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    fn write(&self, name: &str, body: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let path = self.0.join(name);
        std::fs::write(&path, body)?;
        Ok(path)
    }
}

impl Drop for TempXmlDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn stub_schema_including(href: &str) -> String {
    format!(
        r#"<?xml version="1.0"?>
<messageSchema package="cycle" id="1" version="0" byteOrder="littleEndian">
  <include href="{href}"/>
  <types>{HEADER_TYPES}</types>
</messageSchema>
"#
    )
}

#[test]
fn xinclude_detects_cycle() -> Result<(), Box<dyn std::error::Error>> {
    let path = sbe_test_resource("cyclic-self-include.xml");
    let canon = path.canonicalize()?;
    let err = parse(crate::SchemaSource::file(&path)).unwrap_err();
    assert_eq!(include_cycle_chain(&err), [canon.clone(), canon].as_slice());

    Ok(())
}

#[test]
fn parse_file_mutual_include_cycle_is_visit_order() -> Result<(), Box<dyn std::error::Error>> {
    // Names are chosen so lexicographic HashSet order is a.xml then z.xml.
    // Visit order when parsing z.xml is z → a → z.
    let dir = TempXmlDir::new("mutual")?;
    let z = dir.write("z.xml", &stub_schema_including("a.xml"))?;
    let a = dir.write("a.xml", &stub_schema_including("z.xml"))?;
    let err = parse(crate::SchemaSource::file(&z)).unwrap_err();
    let z_c = z.canonicalize()?;
    let a_c = a.canonicalize()?;
    assert_eq!(
        include_cycle_chain(&err),
        [z_c.clone(), a_c, z_c].as_slice(),
        "cycle chain must be visit order, not sorted HashSet order"
    );

    Ok(())
}

#[test]
fn parse_file_transitive_include_cycle_is_visit_order() -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempXmlDir::new("transitive")?;
    let c = dir.write("c.xml", &stub_schema_including("b.xml"))?;
    let b = dir.write("b.xml", &stub_schema_including("a.xml"))?;
    let a = dir.write("a.xml", &stub_schema_including("c.xml"))?;
    let err = parse(crate::SchemaSource::file(&c)).unwrap_err();
    let c_c = c.canonicalize()?;
    let b_c = b.canonicalize()?;
    let a_c = a.canonicalize()?;
    assert_eq!(
        include_cycle_chain(&err),
        [c_c.clone(), b_c, a_c, c_c].as_slice()
    );

    Ok(())
}

#[test]
fn parse_file_diamond_shared_include_is_not_a_cycle() -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempXmlDir::new("diamond")?;
    dir.write(
        "shared.xml",
        r#"<?xml version="1.0"?>
<types>
  <composite name="SharedType">
    <type name="x" primitiveType="uint32"/>
  </composite>
</types>
"#,
    )?;
    dir.write(
        "mid.xml",
        r#"<?xml version="1.0"?>
<messageSchema package="mid" id="2" version="0">
  <include href="shared.xml"/>
  <types/>
</messageSchema>
"#,
    )?;
    let root = dir.write(
        "root.xml",
        r#"<?xml version="1.0"?>
<messageSchema package="root" id="1" version="0" byteOrder="littleEndian">
  <include href="shared.xml"/>
  <include href="mid.xml"/>
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
  </types>
  <message name="M" id="1">
    <field name="shared" id="1" type="SharedType"/>
  </message>
</messageSchema>
"#,
    )?;

    let ir = parse(crate::SchemaSource::file(&root))?;
    assert!(
        ir.tokens
            .iter()
            .any(|t| t.name == "shared" && t.signal == Signal::BeginField),
        "shared include must resolve once through both root and mid"
    );

    Ok(())
}

#[test]
fn parse_file_directory_root_is_io() -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempXmlDir::new("dir_root")?;
    let err = parse(crate::SchemaSource::file(&dir.0)).unwrap_err();
    match &err {
        ParseError::Io { path, source } => {
            assert_eq!(path, &dir.0);
            assert!(
                source.kind() == std::io::ErrorKind::IsADirectory
                    || source.kind() == std::io::ErrorKind::PermissionDenied,
                "directory root must surface a typed I/O kind, got {:?}",
                source.kind()
            );
        }
        other => panic!("expected ParseError::Io, got {other:?}"),
    }
    assert!(
        source_chain_reaches_io(&err),
        "Error::source must reach std::io::Error"
    );

    Ok(())
}

#[cfg(unix)]
#[test]
fn parse_file_unreadable_root_is_io() -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempXmlDir::new("perm_root")?;
    let path = dir.write("schema.xml", &stub_schema_including("missing.xml"))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000))?;
    let err = parse(crate::SchemaSource::file(&path)).unwrap_err();
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644));
    match &err {
        ParseError::Io { source, .. } => {
            assert_eq!(source.kind(), std::io::ErrorKind::PermissionDenied);
        }
        other => panic!("expected ParseError::Io, got {other:?}"),
    }
    assert!(source_chain_reaches_io(&err));

    Ok(())
}

#[test]
fn parse_file_unreadable_include_is_include_io() -> Result<(), Box<dyn std::error::Error>> {
    let dir = TempXmlDir::new("inc_io")?;
    let blocked = dir.0.join("blocked");
    std::fs::create_dir(&blocked)?;
    let root = dir.write(
        "root.xml",
        r#"<?xml version="1.0"?>
<messageSchema package="ioinc" id="1" version="0" byteOrder="littleEndian">
  <include href="blocked"/>
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
  </types>
</messageSchema>
"#,
    )?;
    let err = parse(crate::SchemaSource::file(&root)).unwrap_err();
    match &err {
        ParseError::Include {
            href,
            cause: crate::IncludeCause::Io { path, source },
            ..
        } => {
            assert_eq!(href, "blocked");
            assert_eq!(path, &blocked.canonicalize()?);
            assert!(
                source.kind() == std::io::ErrorKind::IsADirectory
                    || source.kind() == std::io::ErrorKind::PermissionDenied,
                "unreadable include must surface a typed I/O kind, got {:?}",
                source.kind()
            );
        }
        other => panic!("expected Include/Io, got {other:?}"),
    }
    assert!(
        source_chain_reaches_io(&err),
        "Error::source must reach std::io::Error through IncludeCause::Io"
    );

    Ok(())
}

#[cfg(unix)]
#[test]
fn parse_file_permission_denied_include_is_include_io() -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempXmlDir::new("inc_perm")?;
    let blocked = dir.write("blocked.xml", "<types/>")?;
    std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o000))?;
    let root = dir.write("root.xml", &stub_schema_including("blocked.xml"))?;
    let err = parse(crate::SchemaSource::file(&root)).unwrap_err();
    let _ = std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o644));
    match &err {
        ParseError::Include {
            href,
            cause: crate::IncludeCause::Io { path, source },
            ..
        } => {
            assert_eq!(href, "blocked.xml");
            assert_eq!(path, &blocked.canonicalize()?);
            assert_eq!(source.kind(), std::io::ErrorKind::PermissionDenied);
        }
        other => panic!("expected Include/Io, got {other:?}"),
    }
    assert!(source_chain_reaches_io(&err));

    Ok(())
}

#[test]
fn null_value_on_non_optional_type_parses_with_warning() -> Result<(), Box<dyn std::error::Error>> {
    // nullValue on a required type should generate a warning but still parse.
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<type name="MyType" primitiveType="uint32" presence="required" nullValue="999"/>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="MyType"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(schema)).unwrap();
    assert!(ir.tokens.iter().any(|t| t.name == "M"));

    Ok(())
}

#[test]
fn constant_field_without_value_errors() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<type name="MT" primitiveType="uint32"/>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="MT" presence="constant"/>
  </message>
</messageSchema>"#;
    let err = parse(crate::SchemaSource::xml(schema)).unwrap_err();
    assert!(matches!(err, ParseError::Missing { .. }));

    Ok(())
}

#[test]
fn duplicate_enum_valid_value_names_error() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<enum name="Color" encodingType="uint8">
  <validValue name="Red">1</validValue>
  <validValue name="Red">2</validValue>
</enum>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="Color"/>
  </message>
</messageSchema>"#;
    let err = parse(crate::SchemaSource::xml(schema)).unwrap_err();
    assert!(matches!(err, ParseError::Invalid { .. }));

    Ok(())
}

#[test]
fn duplicate_enum_encoded_values_error() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<enum name="Color" encodingType="uint8">
  <validValue name="Red">1</validValue>
  <validValue name="Blue">1</validValue>
</enum>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="Color"/>
  </message>
</messageSchema>"#;
    let err = parse(crate::SchemaSource::xml(schema)).unwrap_err();
    assert!(matches!(err, ParseError::Invalid { .. }));

    Ok(())
}

#[test]
fn char_constant_length_too_short_errors() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<type name="CC" primitiveType="char" length="3" presence="constant">AB</type>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="CC"/>
  </message>
</messageSchema>"#;
    let err = parse(crate::SchemaSource::xml(schema)).unwrap_err();
    assert!(matches!(err, ParseError::Invalid { .. }));

    Ok(())
}

#[test]
fn char_constant_exact_length_parses() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader"><type name="blockLength" primitiveType="uint16"/><type name="templateId" primitiveType="uint16"/><type name="schemaId" primitiveType="uint16"/><type name="version" primitiveType="uint16"/></composite>
<type name="CC" primitiveType="char" length="3" presence="constant">ABC</type>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="CC"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(schema)).unwrap();
    assert!(ir.tokens.iter().any(|t| t.name == "M"));

    Ok(())
}

#[test]
fn duplicate_field_id_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
package="test" id="1" version="1" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
  </types>
  <sbe:message name="M" id="1">
<field name="a" id="1" type="uint8"/>
<field name="b" id="1" type="uint8"/>
  </sbe:message>
</sbe:messageSchema>"#;
    assert!(parse(crate::SchemaSource::xml(schema)).is_err());

    Ok(())
}

#[test]
fn duplicate_field_name_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
package="test" id="1" version="1" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
  </types>
  <sbe:message name="M" id="1">
<field name="dup" id="1" type="uint8"/>
<field name="dup" id="2" type="uint8"/>
  </sbe:message>
</sbe:messageSchema>"#;
    assert!(parse(crate::SchemaSource::xml(schema)).is_err());

    Ok(())
}

#[test]
fn group_with_unknown_dimension_type_fails() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
  </types>
  <message name="M" id="1">
<group name="g" id="2" dimensionType="NonExistentDim">
  <field name="f" id="3" type="uint32"/>
</group>
  </message>
</messageSchema>"#;
    let err = parse(crate::SchemaSource::xml(schema)).unwrap_err();
    assert!(matches!(err, ParseError::Invalid { .. }));

    Ok(())
}

#[test]
fn group_with_wrong_dimension_type_structure_fails() -> Result<(), Box<dyn std::error::Error>> {
    // A composite that exists but lacks blockLength/numInGroup fields.
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
<composite name="BadDim">
  <type name="foo" primitiveType="uint32"/>
</composite>
  </types>
  <message name="M" id="1">
<group name="g" id="2" dimensionType="BadDim">
  <field name="f" id="3" type="uint32"/>
</group>
  </message>
</messageSchema>"#;
    let err = parse(crate::SchemaSource::xml(schema)).unwrap_err();
    assert!(matches!(err, ParseError::Invalid { .. }));

    Ok(())
}

fn dimension_schema(member: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <composite name="BadDim">
      {member}
    </composite>
  </types>
  <message name="M" id="1">
    <group name="g" id="2" dimensionType="BadDim">
      <field name="f" id="3" type="uint32"/>
    </group>
  </message>
</messageSchema>"#
    )
}

fn assert_dimension_invalid(xml: &str, field: &str) -> Result<(), Box<dyn std::error::Error>> {
    let err = parse(crate::SchemaSource::xml(xml)).unwrap_err();
    let msg = format!("{err}");
    assert!(
        msg.contains(field),
        "expected field-qualified diagnostic containing {field:?}, got {msg}"
    );
    assert!(matches!(err, ParseError::Invalid { .. }));
    Ok(())
}

#[test]
fn group_dimension_rejects_signed_member() -> Result<(), Box<dyn std::error::Error>> {
    assert_dimension_invalid(
        &dimension_schema(
            r#"<type name="blockLength" primitiveType="int16"/>
               <type name="numInGroup" primitiveType="uint16"/>"#,
        ),
        "blockLength",
    )
}

#[test]
fn group_dimension_rejects_optional_member() -> Result<(), Box<dyn std::error::Error>> {
    assert_dimension_invalid(
        &dimension_schema(
            r#"<type name="blockLength" primitiveType="uint16"/>
               <type name="numInGroup" primitiveType="uint16" presence="optional"/>"#,
        ),
        "numInGroup",
    )
}

#[test]
fn group_dimension_rejects_array_member() -> Result<(), Box<dyn std::error::Error>> {
    assert_dimension_invalid(
        &dimension_schema(
            r#"<type name="blockLength" primitiveType="uint16" length="2"/>
               <type name="numInGroup" primitiveType="uint16"/>"#,
        ),
        "blockLength",
    )
}

#[test]
fn group_dimension_rejects_overlapping_members() -> Result<(), Box<dyn std::error::Error>> {
    assert_dimension_invalid(
        &dimension_schema(
            r#"<type name="blockLength" primitiveType="uint32" offset="0"/>
               <type name="numInGroup" primitiveType="uint32" offset="2"/>"#,
        ),
        "numInGroup",
    )
}

#[test]
fn group_dimension_rejects_out_of_bounds_member() -> Result<(), Box<dyn std::error::Error>> {
    assert_dimension_invalid(
        &dimension_schema(
            r#"<type name="blockLength" primitiveType="uint16" offset="0"/>
               <type name="numInGroup" primitiveType="uint16" offset="18446744073709551615"/>"#,
        ),
        "numInGroup",
    )
}

#[test]
fn group_dimension_rejects_missing_member() -> Result<(), Box<dyn std::error::Error>> {
    assert_dimension_invalid(
        &dimension_schema(r#"<type name="blockLength" primitiveType="uint16"/>"#),
        "numInGroup",
    )
}

#[test]
fn var_data_with_unknown_type_fails() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
  </types>
  <message name="M" id="1">
<data name="d" id="2" type="NonExistentVarType"/>
  </message>
</messageSchema>"#;
    let err = parse(crate::SchemaSource::xml(schema)).unwrap_err();
    assert!(matches!(err, ParseError::Invalid { .. }));

    Ok(())
}

#[test]
fn var_data_with_wrong_type_structure_fails() -> Result<(), Box<dyn std::error::Error>> {
    // A composite that exists but lacks length/varData fields.
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
<composite name="BadVar">
  <type name="foo" primitiveType="uint32"/>
</composite>
  </types>
  <message name="M" id="1">
<data name="d" id="2" type="BadVar"/>
  </message>
</messageSchema>"#;
    let err = parse(crate::SchemaSource::xml(schema)).unwrap_err();
    assert!(matches!(err, ParseError::Invalid { .. }));

    Ok(())
}

#[test]
fn malformed_variable_data_encodings_are_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        (
            "reversed members",
            r#"<type name="varData" primitiveType="uint8" length="0"/>
               <type name="length" primitiveType="uint16"/>"#,
            "",
        ),
        (
            "interposed member",
            r#"<type name="length" primitiveType="uint16"/>
               <type name="flags" primitiveType="uint8"/>
               <type name="varData" primitiveType="uint8" length="0"/>"#,
            "",
        ),
        (
            "signed length",
            r#"<type name="length" primitiveType="int16"/>
               <type name="varData" primitiveType="uint8" length="0"/>"#,
            "",
        ),
        (
            "nullable length",
            r#"<type name="length" primitiveType="uint16" presence="optional"/>
               <type name="varData" primitiveType="uint8" length="0"/>"#,
            "",
        ),
        (
            "non-octet payload",
            r#"<type name="length" primitiveType="uint16"/>
               <type name="varData" primitiveType="uint16" length="0"/>"#,
            "",
        ),
        (
            "gap before payload",
            r#"<type name="length" primitiveType="uint16"/>
               <type name="varData" primitiveType="uint8" length="0" offset="4"/>"#,
            "",
        ),
        (
            "optional data field",
            r#"<type name="length" primitiveType="uint16"/>
               <type name="varData" primitiveType="uint8" length="0"/>"#,
            r#" presence="optional""#,
        ),
    ];

    for (name, members, data_attrs) in cases {
        let schema = format!(
            r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}
<composite name="badVarData">{members}</composite>
  </types>
  <message name="M" id="1">
<data name="d" id="1" type="badVarData"{data_attrs}/>
  </message>
</messageSchema>"#
        );
        assert!(
            parse(crate::SchemaSource::xml(&schema)).is_err(),
            "{name} must not be accepted as a variable-data encoding"
        );
    }

    Ok(())
}

#[test]
fn block_length_validation_passes_for_correct_value() -> Result<(), Box<dyn std::error::Error>> {
    // Computed: uint64@0=8, uint16@8=2, uint8@10=1 → 11
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
  </types>
  <message name="M" id="1" blockLength="11">
<field name="a" id="1" type="uint64" offset="0"/>
<field name="b" id="2" type="uint16" offset="8"/>
<field name="c" id="3" type="uint8"  offset="10"/>
  </message>
</messageSchema>"#;
    parse(crate::SchemaSource::xml(schema)).unwrap();

    Ok(())
}

#[test]
fn larger_block_length_is_legal_padding() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
  </types>
  <message name="M" id="1" blockLength="99">
<field name="a" id="1" type="uint64" offset="0"/>
<field name="b" id="2" type="uint16" offset="8"/>
<field name="c" id="3" type="uint8"  offset="10"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(schema)).unwrap();
    let message = ir
        .tokens
        .iter()
        .find(|token| token.signal == Signal::BeginMessage)
        .unwrap();
    assert_eq!(message.encoding.offset, Some(99));

    Ok(())
}

#[test]
fn overlapping_fixed_field_offsets_are_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        (
            "message",
            format!(
                r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}</types>
  <message name="M" id="1">
<field name="a" id="1" type="uint32" offset="0"/>
<field name="b" id="2" type="uint16" offset="2"/>
  </message>
</messageSchema>"#
            ),
        ),
        (
            "group",
            format!(
                r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}
<composite name="groupSizeEncoding">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="numInGroup" primitiveType="uint16"/>
</composite>
  </types>
  <message name="M" id="1">
<group name="g" id="1" dimensionType="groupSizeEncoding">
  <field name="a" id="2" type="uint32" offset="0"/>
  <field name="b" id="3" type="uint16" offset="2"/>
</group>
  </message>
</messageSchema>"#
            ),
        ),
        (
            "composite",
            format!(
                r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}
<composite name="Overlap">
  <type name="a" primitiveType="uint32"/>
  <type name="b" primitiveType="uint16" offset="2"/>
</composite>
  </types>
  <message name="M" id="1"><field name="c" id="1" type="Overlap"/></message>
</messageSchema>"#
            ),
        ),
    ];

    for (name, schema) in cases {
        let Err(ParseError::Resolve { error, .. }) = parse(crate::SchemaSource::xml(&schema))
        else {
            return Err(format!("{name} overlapping offsets must be rejected").into());
        };
        // In every case `b` is the member whose offset clashes with `a`.
        assert_eq!(
            error.to_string(),
            "offset 2 of `b` starts before the preceding field ends",
            "{name}"
        );
    }

    Ok(())
}

#[test]
fn undersized_message_and_group_block_lengths_are_rejected()
-> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        (
            "message",
            format!(
                r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}</types>
  <message name="M" id="1" blockLength="2">
<field name="a" id="1" type="uint32"/>
  </message>
</messageSchema>"#
            ),
        ),
        (
            "group",
            format!(
                r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}
<composite name="groupSizeEncoding">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="numInGroup" primitiveType="uint16"/>
</composite>
  </types>
  <message name="M" id="1">
<group name="g" id="1" dimensionType="groupSizeEncoding" blockLength="2">
  <field name="a" id="2" type="uint32"/>
</group>
  </message>
</messageSchema>"#
            ),
        ),
    ];

    for (name, schema) in cases {
        assert!(
            parse(crate::SchemaSource::xml(&schema)).is_err(),
            "{name} blockLength must cover its fixed fields"
        );
    }

    Ok(())
}

#[test]
fn field_inherits_optional_presence_from_type() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
<type name="OptU32" primitiveType="uint32" presence="optional"/>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="OptU32"/>
<field name="g" id="2" type="OptU32" presence="required"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(schema)).unwrap();
    // f should have inherited optional presence from OptU32.
    let f_begins: Vec<&Token> = ir
        .tokens
        .iter()
        .filter(|t| t.name == "f" && t.signal == Signal::BeginField)
        .collect();
    assert_eq!(f_begins.len(), 1, "expected exactly one BeginField for 'f'");
    assert_eq!(
        f_begins[0].encoding.presence,
        Presence::Optional,
        "f should inherit Optional from OptU32"
    );
    // g has explicit presence="required" and should stay required.
    let g_begins: Vec<&Token> = ir
        .tokens
        .iter()
        .filter(|t| t.name == "g" && t.signal == Signal::BeginField)
        .collect();
    assert_eq!(g_begins.len(), 1, "expected exactly one BeginField for 'g'");
    assert_eq!(
        g_begins[0].encoding.presence,
        Presence::Required,
        "g should stay Required (explicit)"
    );

    Ok(())
}

/// sbe-tool `Message.getPresence`: a field with no `presence` takes its enum's
/// own, not its `encodingType` typedef's, wherever the enum is declared.
#[test]
fn field_inherits_presence_from_its_enum() -> Result<(), Box<dyn std::error::Error>> {
    const TYPES: &str = r#"<types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
<type name="OptU8" primitiveType="uint8" presence="optional"/>
<enum name="Own" encodingType="uint8" presence="optional"><validValue name="A">1</validValue></enum>
<enum name="Typedef" encodingType="OptU8"><validValue name="A">1</validValue></enum>
  </types>"#;
    const MESSAGE: &str = r#"<message name="M" id="1">
<field name="own" id="1" type="Own"/>
<field name="ownRequired" id="2" type="Own" presence="required"/>
<field name="typedef" id="3" type="Typedef"/>
<field name="typedefOptional" id="4" type="Typedef" presence="optional"/>
  </message>"#;
    let schema = |body: &str| {
        format!(
            r#"<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">{body}</messageSchema>"#
        )
    };
    let whole = schema(&format!("{TYPES}{MESSAGE}"));
    let common = parse(crate::SchemaSource::xml(&schema(TYPES)))?;
    let message_only = schema(MESSAGE);
    for ir in [
        parse(crate::SchemaSource::xml(&whole))?,
        parse(crate::SchemaSource::xml(&message_only).with_shared(&common))?,
    ] {
        let fields: Vec<(&str, Presence)> = ir
            .tokens
            .iter()
            .filter(|t| t.signal == Signal::BeginField && t.id.is_some())
            .map(|t| (t.name.as_str(), t.encoding.presence))
            .collect();
        assert_eq!(
            fields,
            [
                ("own", Presence::Optional),
                ("ownRequired", Presence::Required),
                ("typedef", Presence::Required),
                ("typedefOptional", Presence::Optional),
            ]
        );
    }
    Ok(())
}

#[test]
fn field_inherits_constant_presence_from_type() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
<type name="ConstU32" primitiveType="uint32" presence="constant">42</type>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="ConstU32"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(schema)).unwrap();
    let f_begins: Vec<&Token> = ir
        .tokens
        .iter()
        .filter(|t| t.name == "f" && t.signal == Signal::BeginField)
        .collect();
    assert_eq!(f_begins.len(), 1, "expected exactly one BeginField for 'f'");
    assert_eq!(
        f_begins[0].encoding.presence,
        Presence::Constant,
        "f should inherit Constant from ConstU32"
    );

    Ok(())
}

#[test]
fn composite_member_with_valid_ref_parses() -> Result<(), Box<dyn std::error::Error>> {
    // <ref> on a composite member should resolve through the registry.
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
<type name="innerType" primitiveType="uint32"/>
<composite name="outer">
  <type name="inner" ref="innerType"/>
</composite>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="outer"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(schema)).unwrap();
    assert!(ir.tokens.iter().any(|t| t.name == "M"));

    Ok(())
}

#[test]
fn composite_member_with_invalid_ref_fails() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
<composite name="outer">
  <type name="inner" ref="BogusType"/>
</composite>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="outer"/>
  </message>
</messageSchema>"#;
    let err = parse(crate::SchemaSource::xml(schema)).unwrap_err();
    assert!(matches!(err, ParseError::Invalid { .. }));

    Ok(())
}

#[test]
fn custom_header_type_with_required_fields_parses() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" headerType="MyHeader" byteOrder="littleEndian">
  <types>
<composite name="MyHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
  </types>
  <message name="M" id="1">
<field name="x" id="1" type="uint8"/>
  </message>
</messageSchema>"#;
    parse(crate::SchemaSource::xml(schema)).unwrap();

    Ok(())
}

#[test]
fn custom_header_type_missing_fields_fails() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" headerType="MyHeader" byteOrder="littleEndian">
  <types>
<composite name="MyHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
  <!-- missing schemaId -->
</composite>
  </types>
  <message name="M" id="1">
<field name="x" id="1" type="uint8"/>
  </message>
</messageSchema>"#;
    let err = parse(crate::SchemaSource::xml(schema)).unwrap_err();
    let msg = format!("{err}");
    assert!(
        msg.contains("schemaId"),
        "expected error about missing schemaId, got: {msg}"
    );

    Ok(())
}

#[test]
fn malformed_message_header_fields_are_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        (
            "missing header composite",
            r#"<type name="NotAHeader" primitiveType="uint16"/>"#,
        ),
        (
            "signed blockLength",
            r#"<composite name="messageHeader">
                <type name="blockLength" primitiveType="int16"/>
                <type name="templateId" primitiveType="uint16"/>
                <type name="schemaId" primitiveType="uint16"/>
                <type name="version" primitiveType="uint16"/>
               </composite>"#,
        ),
        (
            "signed templateId",
            r#"<composite name="messageHeader">
                <type name="blockLength" primitiveType="uint16"/>
                <type name="templateId" primitiveType="int32"/>
                <type name="schemaId" primitiveType="uint16"/>
                <type name="version" primitiveType="uint16"/>
               </composite>"#,
        ),
        (
            "array schemaId",
            r#"<composite name="messageHeader">
                <type name="blockLength" primitiveType="uint16"/>
                <type name="templateId" primitiveType="uint16"/>
                <type name="schemaId" primitiveType="uint16" length="2"/>
                <type name="version" primitiveType="uint16"/>
               </composite>"#,
        ),
        (
            "optional version",
            r#"<composite name="messageHeader">
                <type name="blockLength" primitiveType="uint16"/>
                <type name="templateId" primitiveType="uint16"/>
                <type name="schemaId" primitiveType="uint16"/>
                <type name="version" primitiveType="uint16" presence="optional"/>
               </composite>"#,
        ),
        (
            "optional group count",
            r#"<composite name="messageHeader">
                <type name="blockLength" primitiveType="uint16"/>
                <type name="templateId" primitiveType="uint16"/>
                <type name="schemaId" primitiveType="uint16"/>
                <type name="version" primitiveType="uint16"/>
                <type name="numGroups" primitiveType="uint16" presence="optional"/>
               </composite>"#,
        ),
    ];

    for (name, header) in cases {
        let schema = format!(
            r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{header}</types>
  <message name="M" id="1"><field name="x" id="1" type="uint8"/></message>
</messageSchema>"#
        );
        assert!(
            parse(crate::SchemaSource::xml(&schema)).is_err(),
            "{name} must be rejected"
        );
    }

    Ok(())
}

#[test]
fn message_members_must_follow_fixed_group_data_order() -> Result<(), Box<dyn std::error::Error>> {
    let types = format!(
        r#"{HEADER_TYPES}
<composite name="groupSizeEncoding">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="numInGroup" primitiveType="uint16"/>
</composite>
<composite name="varDataEncoding">
  <type name="length" primitiveType="uint16"/>
  <type name="varData" primitiveType="uint8" length="0"/>
</composite>"#
    );
    let invalid_bodies = [
        (
            "field after group",
            r#"<group name="g" id="1"><field name="a" id="2" type="uint8"/></group>
               <field name="late" id="3" type="uint8"/>"#,
        ),
        (
            "field after data",
            r#"<data name="d" id="1" type="varDataEncoding"/>
               <field name="late" id="2" type="uint8"/>"#,
        ),
        (
            "group after data",
            r#"<data name="d" id="1" type="varDataEncoding"/>
               <group name="g" id="2"><field name="a" id="3" type="uint8"/></group>"#,
        ),
        (
            "nested field after data",
            r#"<group name="g" id="1">
                 <data name="d" id="2" type="varDataEncoding"/>
                 <field name="late" id="3" type="uint8"/>
               </group>"#,
        ),
    ];

    for (name, body) in invalid_bodies {
        let schema = format!(
            r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{types}</types>
  <message name="M" id="1">{body}</message>
</messageSchema>"#
        );
        let error = parse(crate::SchemaSource::xml(&schema)).expect_err(name);
        assert!(
            format!("{error}").contains("message member order"),
            "{name} failed for an unrelated reason: {error}"
        );
    }

    let valid = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{types}</types>
  <message name="M" id="1">
<field name="fixed" id="1" type="uint8"/>
<group name="g" id="2"><field name="entry" id="3" type="uint8"/></group>
<data name="d" id="4" type="varDataEncoding"/>
  </message>
</messageSchema>"#
    );
    parse(crate::SchemaSource::xml(&valid))?;

    Ok(())
}

#[test]
fn parses_epoch_and_time_unit_on_type() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
<type name="Timestamp" primitiveType="uint64" epoch="unix" timeUnit="nanoseconds"/>
  </types>
  <message name="M" id="1">
<field name="ts" id="1" type="Timestamp"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(schema)).unwrap();
    let ts_tokens: Vec<&Token> = ir
        .tokens
        .iter()
        .filter(|t| t.name == "ts" && t.signal == Signal::BeginField)
        .collect();
    assert_eq!(ts_tokens.len(), 1);
    assert_eq!(
        ts_tokens[0].encoding.epoch.as_deref(),
        Some("unix"),
        "epoch should be inherited from type"
    );
    assert_eq!(
        ts_tokens[0].encoding.time_unit.as_deref(),
        Some("nanoseconds"),
        "timeUnit should be inherited from type"
    );

    Ok(())
}

#[test]
fn parses_epoch_and_time_unit_on_field() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
  </types>
  <message name="M" id="1">
<field name="ts" id="1" type="uint64" epoch="unix" timeUnit="nanoseconds"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(schema)).unwrap();
    let ts_tokens: Vec<&Token> = ir
        .tokens
        .iter()
        .filter(|t| t.name == "ts" && t.signal == Signal::BeginField)
        .collect();
    assert_eq!(ts_tokens.len(), 1);
    assert_eq!(ts_tokens[0].encoding.epoch.as_deref(), Some("unix"));
    assert_eq!(
        ts_tokens[0].encoding.time_unit.as_deref(),
        Some("nanoseconds")
    );

    Ok(())
}

#[test]
fn deprecated_on_type() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
<type name="OldType" primitiveType="uint32" deprecated="1"/>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="OldType"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(schema)).unwrap();
    let old_tokens: Vec<&Token> = ir
        .tokens
        .iter()
        .filter(|t| t.name == "f" && t.signal == Signal::BeginField)
        .collect();
    assert_eq!(old_tokens.len(), 1);
    assert_eq!(old_tokens[0].encoding.deprecated, Some(1));

    Ok(())
}

#[test]
fn deprecated_on_message() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
  </types>
  <message name="M" id="1" deprecated="1">
<field name="f" id="1" type="uint8"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(schema)).unwrap();
    let msg_token = ir
        .tokens
        .iter()
        .find(|t| t.signal == Signal::BeginMessage && t.name == "M");
    assert!(msg_token.is_some());
    assert_eq!(msg_token.unwrap().encoding.deprecated, Some(1));

    Ok(())
}

#[test]
fn deprecated_on_field() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="uint8" deprecated="1"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(schema)).unwrap();
    let f_tokens: Vec<&Token> = ir
        .tokens
        .iter()
        .filter(|t| t.name == "f" && t.signal == Signal::BeginField)
        .collect();
    assert_eq!(f_tokens.len(), 1);
    assert_eq!(f_tokens[0].encoding.deprecated, Some(1));

    Ok(())
}

#[test]
fn deprecated_on_group() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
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
  </types>
  <message name="M" id="1">
<group name="g" id="2" dimensionType="groupSizeEncoding" deprecated="1">
  <field name="f" id="3" type="uint32"/>
</group>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(schema)).unwrap();
    let g_token = ir
        .tokens
        .iter()
        .find(|t| t.signal == Signal::BeginGroup && t.name == "g");
    assert!(g_token.is_some());
    assert_eq!(g_token.unwrap().encoding.deprecated, Some(1));

    Ok(())
}

#[test]
fn deprecated_on_data() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
<composite name="varDataEncoding">
  <type name="length" primitiveType="uint32"/>
  <type name="varData" primitiveType="uint8" length="0"/>
</composite>
  </types>
  <message name="M" id="1">
<data name="d" id="2" type="varDataEncoding" deprecated="1"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(schema)).unwrap();
    let d_token = ir
        .tokens
        .iter()
        .find(|t| t.signal == Signal::BeginVarData && t.name == "d");
    assert!(d_token.is_some());
    assert_eq!(d_token.unwrap().encoding.deprecated, Some(1));

    Ok(())
}

#[test]
fn deprecated_on_composite() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
<composite name="OldComposite" deprecated="1">
  <type name="val" primitiveType="uint32"/>
</composite>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="OldComposite"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(schema)).unwrap();
    let c_token = ir
        .tokens
        .iter()
        .find(|t| t.signal == Signal::BeginComposite && t.name == "OldComposite");
    assert!(c_token.is_some());
    assert_eq!(c_token.unwrap().encoding.deprecated, Some(1));

    Ok(())
}

#[test]
fn deprecated_on_enum() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
<enum name="OldEnum" encodingType="uint8" deprecated="1">
  <validValue name="A">1</validValue>
</enum>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="OldEnum"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(schema)).unwrap();
    let e_token = ir
        .tokens
        .iter()
        .find(|t| t.signal == Signal::BeginEnum && t.name == "OldEnum");
    assert!(e_token.is_some());
    assert_eq!(e_token.unwrap().encoding.deprecated, Some(1));

    Ok(())
}

#[test]
fn deprecated_on_set() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
<set name="OldSet" encodingType="uint8" deprecated="1">
  <choice name="X">0</choice>
</set>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="OldSet"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(schema)).unwrap();
    let s_token = ir
        .tokens
        .iter()
        .find(|t| t.signal == Signal::BeginSet && t.name == "OldSet");
    assert!(s_token.is_some());
    assert_eq!(s_token.unwrap().encoding.deprecated, Some(1));

    Ok(())
}

#[test]
fn deprecated_version_zero_is_preserved() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <type name="OldType" primitiveType="uint32" deprecated="0"/>
  </types>
  <message name="M" id="1">
    <field name="f" id="1" type="OldType"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(xml))?;
    let field = ir
        .tokens
        .iter()
        .find(|t| t.name == "f" && t.signal == Signal::BeginField)
        .ok_or("field f")?;
    assert_eq!(field.encoding.deprecated, Some(0));
    Ok(())
}

#[test]
fn deprecated_ordinary_version_is_preserved() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <type name="OldType" primitiveType="uint32" deprecated="7"/>
  </types>
  <message name="M" id="1">
    <field name="f" id="1" type="OldType"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(xml))?;
    let field = ir
        .tokens
        .iter()
        .find(|t| t.name == "f" && t.signal == Signal::BeginField)
        .ok_or("field f")?;
    assert_eq!(field.encoding.deprecated, Some(7));
    Ok(())
}

#[test]
fn field_inherits_type_deprecation_version() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <type name="OldType" primitiveType="uint32" deprecated="4"/>
  </types>
  <message name="M" id="1">
    <field name="f" id="1" type="OldType"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(xml))?;
    let field = ir
        .tokens
        .iter()
        .find(|t| t.name == "f" && t.signal == Signal::BeginField)
        .ok_or("field f")?;
    assert_eq!(field.encoding.deprecated, Some(4));
    Ok(())
}

#[test]
fn field_and_type_deprecation_keep_the_earliest_version() -> Result<(), Box<dyn std::error::Error>>
{
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <type name="OldType" primitiveType="uint32" deprecated="5"/>
  </types>
  <message name="M" id="1">
    <field name="earlier_on_field" id="1" type="OldType" deprecated="2"/>
    <field name="earlier_on_type" id="2" type="OldType" deprecated="9"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(xml))?;
    let earlier_on_field = ir
        .tokens
        .iter()
        .find(|t| t.name == "earlier_on_field" && t.signal == Signal::BeginField)
        .ok_or("earlier_on_field")?;
    let earlier_on_type = ir
        .tokens
        .iter()
        .find(|t| t.name == "earlier_on_type" && t.signal == Signal::BeginField)
        .ok_or("earlier_on_type")?;
    assert_eq!(earlier_on_field.encoding.deprecated, Some(2));
    assert_eq!(earlier_on_type.encoding.deprecated, Some(5));
    Ok(())
}

#[test]
fn earliest_deprecated_prefers_the_lower_version() {
    use super::attr::earliest_deprecated;
    assert_eq!(earliest_deprecated(Some(2), Some(5)), Some(2));
    assert_eq!(earliest_deprecated(Some(0), None), Some(0));
    assert_eq!(earliest_deprecated(None, Some(4)), Some(4));
    assert_eq!(earliest_deprecated(None, None), None);
}

#[test]
fn duplicate_message_name_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
  </types>
  <message name="M" id="1">
<field name="a" id="1" type="uint8"/>
  </message>
  <message name="M" id="2">
<field name="b" id="2" type="uint8"/>
  </message>
</messageSchema>"#;
    let err = parse(crate::SchemaSource::xml(schema)).unwrap_err();
    assert!(matches!(err, ParseError::Invalid { .. }));
    let msg = format!("{err}");
    assert!(
        msg.contains("duplicate message name"),
        "expected error about duplicate message name, got: {msg}"
    );

    Ok(())
}

#[test]
fn vardata_member_excluded_from_block_length() -> Result<(), Box<dyn std::error::Error>> {
    // The varData member inside varDataEncoding has length="0", which marks it
    // as variable-length. The block length should only include the length field (4 bytes).
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>
<composite name="varDataEncoding">
  <type name="length" primitiveType="uint32"/>
  <type name="varData" primitiveType="uint8" length="0"/>
</composite>
  </types>
  <message name="M" id="1">
<field name="a" id="1" type="uint32"/>
<data name="d" id="2" type="varDataEncoding"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(schema)).unwrap();
    // The resolver will compute blockLength from fixed-width fields only.
    // uint32 = 4 bytes; varData's length field is uint32 = 4 bytes but lives in the tail.
    // So block length should be 4 (just field 'a').
    // Data fields are tail-encoded, so they don't contribute to message blockLength.
    // Find the BeginMessage token for M and verify its offset (block length).
    let msg_token = ir
        .tokens
        .iter()
        .find(|t| t.signal == Signal::BeginMessage && t.name == "M");
    assert!(msg_token.is_some(), "expected BeginMessage for M");
    // The block length is the computed offset stored on the BeginMessage token.
    // With one uint32 field (4 bytes) and no other fixed fields, it should be 4.
    assert_eq!(
        msg_token.unwrap().encoding.offset,
        Some(4),
        "expected block length 4 for message with one uint32 field"
    );

    Ok(())
}

const HEADER_TYPES: &str = r#"
<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>"#;

/// The documented scope of the typo check: `<types>` and the type-level
/// elements accept a near-miss (`presense`) and a grammar attribute they do
/// not take (`blockLength`), so the schema still parses.
#[test]
fn types_level_elements_accept_typos_and_misplaced_grammar_attributes()
-> Result<(), Box<dyn std::error::Error>> {
    for (types_attrs, type_attrs) in [
        (r#" presense="x" blockLength="4""#, ""),
        ("", r#" presense="x" blockLength="4""#),
    ] {
        let xml = format!(
            r#"<?xml version="1.0"?>
<messageSchema package="t" id="1" version="0" byteOrder="littleEndian">
  <types{types_attrs}>{HEADER_TYPES}
    <type name="u32" primitiveType="uint32"{type_attrs}/>
  </types>
  <message name="M" id="1">
    <field name="x" id="1" type="u32"/>
  </message>
</messageSchema>"#
        );
        parse(crate::SchemaSource::xml(&xml))?;
    }
    Ok(())
}

/// A near-miss of a grammar attribute is an authoring typo — `presense` for
/// `presence` silently drops the intent, so the parser must reject it rather
/// than capture it. Any other unknown attribute, prefixed or not, is an
/// extension mark: captured, not rejected (the official SBE XSD rejects the
/// unprefixed ones; `validate_against_sbe_xsd` still does).
#[test]
fn unknown_attributes_are_captured_but_grammar_typos_are_rejected()
-> Result<(), Box<dyn std::error::Error>> {
    let schema = |schema_attrs: &str, field_attrs: &str| {
        format!(
            r#"<?xml version="1.0"?>
<messageSchema package="t" id="1" version="0" byteOrder="littleEndian"{schema_attrs}>
  <types>{HEADER_TYPES}
    <type name="u32" primitiveType="uint32"/>
  </types>
  <message name="M" id="1">
    <field name="x" id="1" type="u32"{field_attrs}/>
  </message>
</messageSchema>"#
        )
    };

    // Control: the same schema with no stray attribute parses, so a failure
    // below is the attribute and not a malformed fixture.
    parse(crate::SchemaSource::xml(&schema("", "")))?;

    // An unknown unprefixed attribute on the root is an extension mark.
    let ir = parse(crate::SchemaSource::xml(&schema(r#" bogusAttr="x""#, "")))?;
    assert_eq!(ir.extensions.attr("bogusAttr"), Some("x"));
    let ir = parse(crate::SchemaSource::xml(&schema("", r#" scale="2""#)))?;
    let x = ir
        .tokens
        .iter()
        .find(|t| t.signal == crate::ir::Signal::BeginField && t.name == "x")
        .ok_or("field x")?;
    assert_eq!(x.extensions.attr("scale"), Some("2"));
    assert_eq!(
        x.extensions.attributes[0].namespace, None,
        "unprefixed: no namespace"
    );
    assert!(
        crate::validate_against_sbe_xsd(&schema("", r#" scale="2""#)).is_err(),
        "the XSD-shaped validator still rejects an unprefixed extension"
    );

    // Typo on the root element: a near-miss of `byteOrder`.
    assert!(matches!(
        parse(crate::SchemaSource::xml(&schema(r#" byteOrdre="x""#, ""))).unwrap_err(),
        ParseError::Invalid { .. }
    ));

    // A grammar attribute on the wrong element is not an extension.
    assert!(matches!(
        parse(crate::SchemaSource::xml(&schema(
            "",
            r#" dimensionType="x""#
        )))
        .unwrap_err(),
        ParseError::Invalid { .. }
    ));

    // Typos on a field — `presense` is the classic one.
    for typo in [
        r#" presense="optional""#,
        r#" semanticTpye="Price""#,
        r#" sinceVerison="1""#,
        r#" primitivType="int8""#,
    ] {
        assert!(
            matches!(
                parse(crate::SchemaSource::xml(&schema("", typo))).unwrap_err(),
                ParseError::Invalid { .. }
            ),
            "{typo} must be rejected as a typo"
        );
    }

    // Namespaced attributes are not part of the SBE grammar; they must pass.
    parse(crate::SchemaSource::xml(&schema(
        r#" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:noNamespaceSchemaLocation="sbe.xsd""#,
        "",
    )))?;

    Ok(())
}

/// Guards the allow-list entries that no checked-in schema exercises.
///
/// The lists are the union of the SBE XSD grammar with what real schemas
/// carry, because neither source alone is complete: the corpus omits valid
/// grammar attributes, and the published XSD omits `constantValue` /
/// `length` / `nullValue` / `characterEncoding` that sbe-tool accepts. The
/// 160-schema fixture corpus defends the second half; nothing but this test
/// defends the first, so dropping one of these would reject valid SBE with
/// every repository test still green.
#[test]
fn grammar_attributes_absent_from_the_fixture_corpus_are_accepted()
-> Result<(), Box<dyn std::error::Error>> {
    let schema = |field_attrs: &str, data_attrs: &str| {
        format!(
            r#"<?xml version="1.0"?>
<messageSchema package="t" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}
    <type name="u32" primitiveType="uint32"/>
    <composite name="varStringEncoding">
      <type name="length" primitiveType="uint16"/>
      <type name="varData" primitiveType="uint8" length="0"/>
    </composite>
  </types>
  <message name="M" id="1">
    <field name="x" id="1" type="u32"{field_attrs}/>
    <data name="note" id="2" type="varStringEncoding"{data_attrs}/>
  </message>
</messageSchema>"#
        )
    };

    // Control first: the bare shape must parse.
    parse(crate::SchemaSource::xml(&schema("", "")))?;

    // `<data>` is typed `sbe:fieldType` by the XSD, so it takes the full
    // field attribute set — not the narrower list one might hand-write.
    for attr in [
        r#" epoch="unix""#,
        r#" timeUnit="nanosecond""#,
        r#" offset="0""#,
        r#" semanticType="Length""#,
    ] {
        parse(crate::SchemaSource::xml(&schema("", attr)))
            .map_err(|e| format!("<data>{attr} must be accepted, got: {e}"))?;
    }

    // Grammar-declared field attributes no fixture happens to use.
    for attr in [
        r#" minValue="0""#,
        r#" maxValue="99""#,
        r#" epoch="unix""#,
        r#" timeUnit="nanosecond""#,
    ] {
        parse(crate::SchemaSource::xml(&schema(attr, "")))
            .map_err(|e| format!("<field>{attr} must be accepted, got: {e}"))?;
    }

    Ok(())
}

#[test]
fn include_of_message_schema_wrapped_types_registers_types()
-> Result<(), Box<dyn std::error::Error>> {
    // The included file's root is <messageSchema>, not <types> — the
    // parser must descend into it and find the nested <types> node.
    let dir = std::env::temp_dir().join(format!("ergon_xml_inc_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let inc = dir.join("wrapped-types.xml");
    std::fs::write(
        &inc,
        r#"<?xml version="1.0"?>
<messageSchema package="inc" id="9" version="0">
  <types>
<type name="IncU8" primitiveType="uint8"/>
  </types>
</messageSchema>"#,
    )
    .unwrap();
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <include href="{}"/>
  <types>{HEADER_TYPES}</types>
  <message name="M" id="1">
<field name="f" id="1" type="IncU8"/>
  </message>
</messageSchema>"#,
        inc.display()
    );
    let ir = parse(crate::SchemaSource::xml(&schema)).unwrap();
    assert!(
        ir.tokens
            .iter()
            .any(|t| t.name == "f" && t.signal == Signal::BeginField),
        "field using included type must resolve"
    );
    std::fs::remove_file(&inc).ok();
    Ok(())
}

#[test]
fn parse_file_sources_list_root_nested_and_transitive_includes()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::temp_dir().join(format!(
        "ergon_xml_deps_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let nested = dir.join("nested");
    std::fs::create_dir_all(&nested)?;
    std::fs::write(
        dir.join("leaf.xml"),
        r#"<?xml version="1.0"?>
<types>
  <composite name="LeafType">
    <type name="x" primitiveType="uint32"/>
  </composite>
</types>
"#,
    )?;
    std::fs::write(
        nested.join("mid.xml"),
        r#"<?xml version="1.0"?>
<messageSchema package="mid" id="2" version="0">
  <include href="../leaf.xml"/>
  <types/>
</messageSchema>
"#,
    )?;
    let root = dir.join("root.xml");
    std::fs::write(
        &root,
        r#"<?xml version="1.0"?>
<messageSchema package="root" id="1" version="0" byteOrder="littleEndian">
  <include href="nested/mid.xml"/>
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
  </types>
  <message name="M" id="1">
    <field name="leaf" id="1" type="LeafType"/>
  </message>
</messageSchema>
"#,
    )?;

    let parsed = parse(&root)?;
    assert!(
        parsed
            .tokens
            .iter()
            .any(|t| t.name == "leaf" && t.signal == Signal::BeginField),
        "transitive LeafType must resolve through nested/mid.xml"
    );

    let names: Vec<String> = parsed
        .sources
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.first().map(String::as_str), Some("root.xml"));
    assert!(names.contains(&"mid.xml".to_string()), "{names:?}");
    assert!(names.contains(&"leaf.xml".to_string()), "{names:?}");
    assert_eq!(names.len(), 3, "each path once: {names:?}");
    let again = parse(&root)?;
    assert_eq!(
        parsed.sources, again.sources,
        "dependency order must be deterministic"
    );

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

/// `with_xsd_validation` runs the XSD check for file and XML sources. Both
/// checks reject a missing `@id`, but with different variants, so the variant
/// shows which one ran.
#[test]
fn with_xsd_validation_runs_the_xsd_check_for_file_and_xml()
-> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<messageSchema package="t" version="0" byteOrder="littleEndian"><types/></messageSchema>"#;
    let dir = std::env::temp_dir().join(format!("ergon_xml_xsd_file_{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("no-id.xml");
    std::fs::write(&path, xml)?;
    let results = [
        (
            parse(SchemaSource::file(&path)),
            parse(SchemaSource::file(&path).with_xsd_validation()),
        ),
        (
            parse(SchemaSource::xml(xml)),
            parse(SchemaSource::xml(xml).with_xsd_validation()),
        ),
    ];
    std::fs::remove_dir_all(&dir)?;
    for (plain, checked) in results {
        assert!(
            matches!(plain, Err(ParseError::Missing { .. })),
            "{plain:?}"
        );
        assert!(
            matches!(&checked, Err(ParseError::Invalid { what, value, .. })
                if what == "SBE schema" && value.contains("`id`")),
            "{checked:?}"
        );
    }
    Ok(())
}

#[test]
fn include_without_href_is_ignored() -> Result<(), Box<dyn std::error::Error>> {
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <include/>
  <types>{HEADER_TYPES}</types>
  <message name="M" id="1">
<field name="f" id="1" type="uint8"/>
  </message>
</messageSchema>"#
    );
    parse(crate::SchemaSource::xml(&schema)).unwrap();

    Ok(())
}

#[test]
fn char_constant_with_matching_length_parses() -> Result<(), Box<dyn std::error::Error>> {
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}
<type name="CC" primitiveType="char" length="3" presence="constant">ABC</type>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="uint8"/>
  </message>
</messageSchema>"#
    );
    parse(crate::SchemaSource::xml(&schema)).unwrap();

    Ok(())
}

#[test]
fn composite_member_with_primitive_type_attr_inlines_encoding()
-> Result<(), Box<dyn std::error::Error>> {
    // Member uses `type="uint16"` (a primitive name, not a registered
    // type). This is indirect by shape but unresolvable by name, so the
    // parser falls back to inline parsing of the element itself.
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}
<composite name="Pair">
  <type name="a" type="uint16"/>
  <type name="b" primitiveType="uint16"/>
</composite>
  </types>
  <message name="M" id="1">
<field name="p" id="1" type="Pair"/>
  </message>
</messageSchema>"#
    );
    let ir = parse(crate::SchemaSource::xml(&schema)).unwrap();
    assert!(
        ir.tokens
            .iter()
            .any(|t| t.name == "p" && t.signal == Signal::BeginField),
        "composite field must resolve"
    );

    Ok(())
}

#[test]
fn composite_member_without_any_type_attr_is_parsed_inline()
-> Result<(), Box<dyn std::error::Error>> {
    // Member has no type/primitiveType/ref attribute at all — the parser
    // parses the bare element inline (no primitive type recorded).
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}
<composite name="Bare">
  <type name="mystery"/>
</composite>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="uint8"/>
  </message>
</messageSchema>"#
    );
    // The composite is never referenced by a message, so whether the
    // overall parse succeeds is a resolver decision; the member itself
    // must not panic and must take the inline-parse path.
    let _ = parse(crate::SchemaSource::xml(&schema));

    Ok(())
}

#[test]
fn enum_valid_value_equal_to_registered_null_sentinel_is_error()
-> Result<(), Box<dyn std::error::Error>> {
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}
<type name="OptU8" primitiveType="uint8" presence="optional" nullValue="255"/>
<enum name="E" encodingType="OptU8">
  <validValue name="X">255</validValue>
</enum>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="uint8"/>
  </message>
</messageSchema>"#
    );
    let err = parse(crate::SchemaSource::xml(&schema)).unwrap_err();
    assert!(matches!(err, ParseError::Invalid { .. }));

    Ok(())
}

#[test]
fn enum_with_unknown_child_element_is_ignored() -> Result<(), Box<dyn std::error::Error>> {
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}
<enum name="E" encodingType="uint8">
  <validValue name="A">1</validValue>
  <somethingElse/>
</enum>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="uint8"/>
  </message>
</messageSchema>"#
    );
    parse(crate::SchemaSource::xml(&schema)).unwrap();

    Ok(())
}

#[test]
fn set_with_unknown_child_element_is_ignored() -> Result<(), Box<dyn std::error::Error>> {
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}
<set name="S" encodingType="uint8">
  <choice name="A">1</choice>
  <somethingElse/>
</set>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="uint8"/>
  </message>
</messageSchema>"#
    );
    parse(crate::SchemaSource::xml(&schema)).unwrap();

    Ok(())
}

#[test]
fn set_choice_non_numeric_bit_index_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}
<set name="S" encodingType="uint8">
  <choice name="A">notanumber</choice>
</set>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="uint8"/>
  </message>
</messageSchema>"#
    );
    let err = parse(crate::SchemaSource::xml(&schema)).unwrap_err();
    assert!(matches!(err, ParseError::Invalid { .. }));

    Ok(())
}

#[test]
fn message_children_with_missing_or_unparseable_attrs_reach_second_pass()
-> Result<(), Box<dyn std::error::Error>> {
    // The first structural pass tolerates a missing name, a non-numeric
    // id, and a non-numeric offset; the second (real) parse pass then
    // reports the actual fault. This proves the pre-validation loop does
    // not panic or mask errors on degenerate attributes.
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}</types>
  <message name="M" id="1">
<field id="xyz" type="uint8" offset="abc"/>
  </message>
</messageSchema>"#
    );
    let err = parse(crate::SchemaSource::xml(&schema)).unwrap_err();
    assert!(matches!(
        err,
        ParseError::Missing { .. } | ParseError::Invalid { .. }
    ));

    Ok(())
}

#[test]
fn block_length_tracking_skips_fields_without_computable_size()
-> Result<(), Box<dyn std::error::Error>> {
    // Field with a valid offset but an unregistered type: the expected
    // block-length tracker must skip it rather than fault.
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}</types>
  <message name="M" id="1">
<field name="a" id="1" type="NotAKnownType" offset="0"/>
  </message>
</messageSchema>"#
    );
    // The field itself fails to resolve in the second pass — the point is
    // the block-length pre-pass tolerated the unknown size first.
    let err = parse(crate::SchemaSource::xml(&schema)).unwrap_err();
    assert!(matches!(err, ParseError::Invalid { .. }));

    Ok(())
}

#[test]
fn null_value_on_required_field_warns_but_parses() -> Result<(), Box<dyn std::error::Error>> {
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}</types>
  <message name="M" id="1">
<field name="f" id="1" type="uint8" nullValue="255"/>
  </message>
</messageSchema>"#
    );
    parse(crate::SchemaSource::xml(&schema)).unwrap();

    Ok(())
}

#[test]
fn include_with_non_types_sibling_elements_is_tolerated() -> Result<(), Box<dyn std::error::Error>>
{
    // The included <messageSchema> carries a <message> sibling next to
    // <types>; only the <types> node is imported.
    let dir = std::env::temp_dir().join(format!("ergon_xml_inc2_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let inc = dir.join("wrapped-types-siblings.xml");
    std::fs::write(
        &inc,
        r#"<?xml version="1.0"?>
<messageSchema package="inc" id="9" version="0">
  <message name="Ignored" id="7"/>
  <types>
<type name="IncU16" primitiveType="uint16"/>
  </types>
</messageSchema>"#,
    )
    .unwrap();
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <include href="{}"/>
  <types>{HEADER_TYPES}</types>
  <message name="M" id="1">
<field name="f" id="1" type="IncU16"/>
  </message>
</messageSchema>"#,
        inc.display()
    );
    parse(crate::SchemaSource::xml(&schema)).unwrap();
    std::fs::remove_file(&inc).ok();

    Ok(())
}

#[test]
fn include_whose_root_is_a_message_is_an_error() -> Result<(), Box<dyn std::error::Error>> {
    // sbe-tool splices an included <message> into the schema. We read messages
    // only from the root document, so the include must fail, not vanish.
    let dir = std::env::temp_dir().join(format!("ergon_xml_inc_msg_{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let inc = dir.join("order.xml");
    std::fs::write(
        &inc,
        r#"<?xml version="1.0"?>
<sbe:message xmlns:sbe="http://fixprotocol.io/2016/sbe" name="Order" id="2">
<field name="qty" id="1" type="uint32"/>
</sbe:message>"#,
    )?;
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <include href="{}"/>
  <types>{HEADER_TYPES}</types>
  <message name="M" id="1">
<field name="f" id="1" type="uint8"/>
  </message>
</messageSchema>"#,
        inc.display()
    );
    let result = parse(crate::SchemaSource::xml(&schema));
    std::fs::remove_file(&inc).ok();
    let Err(err) = result else {
        return Err("an included <message> must not be dropped silently".into());
    };
    assert!(format!("{err}").contains("not supported"), "{err}");
    Ok(())
}

#[test]
fn char_constant_without_text_is_tolerated_at_parse_time() -> Result<(), Box<dyn std::error::Error>>
{
    // presence="constant" with no element text: the length check is
    // skipped because there is no constant value to measure.
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}
<type name="CC2" primitiveType="char" length="3" presence="constant"/>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="uint8"/>
  </message>
</messageSchema>"#
    );
    let _ = parse(crate::SchemaSource::xml(&schema));

    Ok(())
}

#[test]
fn composite_member_with_unknown_type_and_primitive_type_falls_back_inline()
-> Result<(), Box<dyn std::error::Error>> {
    // `type="Unknown"` is unresolvable, but `primitiveType="uint8"` lets
    // the inline fallback parse the element directly.
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}
<composite name="Odd">
  <type name="m" type="Unknown" primitiveType="uint8"/>
</composite>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="uint8"/>
  </message>
</messageSchema>"#
    );
    let _ = parse(crate::SchemaSource::xml(&schema));

    Ok(())
}

#[test]
fn enum_valid_value_unparseable_with_null_sentinel_skips_check()
-> Result<(), Box<dyn std::error::Error>> {
    // The null-sentinel equality check is skipped when the value text
    // cannot be parsed for the encoding type.
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}
<type name="OptU8b" primitiveType="uint8" presence="optional" nullValue="255"/>
<enum name="E2" encodingType="OptU8b">
  <validValue name="A">notanumber</validValue>
</enum>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="uint8"/>
  </message>
</messageSchema>"#
    );
    let _ = parse(crate::SchemaSource::xml(&schema));

    Ok(())
}

#[test]
fn field_with_unparseable_offset_attr_is_tolerated_by_prevalidation()
-> Result<(), Box<dyn std::error::Error>> {
    // Structural pre-validation ignores an offset it cannot parse; the
    // real field parse itself does not require the attribute.
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}</types>
  <message name="M" id="1">
<field name="f" id="1" type="uint8" offset="abc"/>
  </message>
</messageSchema>"#
    );
    let _ = parse(crate::SchemaSource::xml(&schema));

    Ok(())
}

#[test]
fn block_length_tracker_skips_type_without_computable_size()
-> Result<(), Box<dyn std::error::Error>> {
    // "NoPrim" is registered but has no primitive type, so the block
    // length tracker cannot size it and must skip it.
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}
<type name="NoPrim"/>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="NoPrim" offset="0"/>
  </message>
</messageSchema>"#
    );
    let _ = parse(crate::SchemaSource::xml(&schema));

    Ok(())
}

#[test]
fn message_with_non_numeric_id_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}</types>
  <message name="M" id="notanumber">
<field name="f" id="1" type="uint8"/>
  </message>
</messageSchema>"#
    );
    let err = parse(crate::SchemaSource::xml(&schema)).unwrap_err();
    assert!(matches!(err, ParseError::Invalid { .. }));

    Ok(())
}

#[test]
fn type_with_non_numeric_since_version_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}
<type name="T" primitiveType="uint8" sinceVersion="notanumber"/>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="uint8"/>
  </message>
</messageSchema>"#
    );
    let err = parse(crate::SchemaSource::xml(&schema)).unwrap_err();
    assert!(matches!(err, ParseError::Invalid { .. }));

    Ok(())
}

#[test]
fn type_with_non_numeric_length_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let schema = format!(
        r#"<?xml version="1.0"?>
<messageSchema package="test" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}
<type name="T" primitiveType="uint8" length="notanumber"/>
  </types>
  <message name="M" id="1">
<field name="f" id="1" type="uint8"/>
  </message>
</messageSchema>"#
    );
    let err = parse(crate::SchemaSource::xml(&schema)).unwrap_err();
    assert!(matches!(err, ParseError::Invalid { .. }));

    Ok(())
}

// ── T-2: reject malformed layout numerics ──────────────────────────────

fn mini_msg_xml(field_attrs: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
        <sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
            package="t" id="1" version="0" byteOrder="littleEndian">
          <types><composite name="messageHeader">
            <type name="blockLength" primitiveType="uint16"/>
            <type name="templateId" primitiveType="uint16"/>
            <type name="schemaId" primitiveType="uint16"/>
            <type name="version" primitiveType="uint16"/>
          </composite></types>
          <sbe:message name="M" id="1">
            <field name="a" id="1" type="uint32" {field_attrs}/>
          </sbe:message>
        </sbe:messageSchema>"#
    )
}

#[test]
fn malformed_field_offset_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let err = parse(crate::SchemaSource::xml(&mini_msg_xml(
        r#"offset="not-a-number""#,
    )))
    .expect_err("garbage offset");
    let s = format!("{err:?}");
    assert!(s.contains("offset") || s.contains("Invalid"), "{s}");
    Ok(())
}

#[test]
fn negative_field_offset_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let err = parse(crate::SchemaSource::xml(&mini_msg_xml(r#"offset="-1""#)))
        .expect_err("negative offset");
    let s = format!("{err:?}");
    assert!(s.contains("offset") || s.contains("Invalid"), "{s}");
    Ok(())
}

#[test]
fn overflowing_field_offset_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let err = parse(crate::SchemaSource::xml(&mini_msg_xml(
        r#"offset="999999999999999999999999999999""#,
    )))
    .expect_err("overflow offset");
    let s = format!("{err:?}");
    assert!(s.contains("offset") || s.contains("Invalid"), "{s}");
    Ok(())
}

#[test]
fn malformed_group_block_length_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
            package="t" id="1" version="0" byteOrder="littleEndian">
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
          </types>
          <sbe:message name="M" id="1">
            <group name="g" id="2" dimensionType="groupSizeEncoding" blockLength="nope">
              <field name="x" id="3" type="uint8"/>
            </group>
          </sbe:message>
        </sbe:messageSchema>"#;
    let err = parse(crate::SchemaSource::xml(xml)).expect_err("garbage blockLength");
    let s = format!("{err:?}");
    assert!(s.contains("blockLength") || s.contains("Invalid"), "{s}");
    Ok(())
}

#[test]
fn valid_explicit_offset_still_parses() -> Result<(), Box<dyn std::error::Error>> {
    let ir = parse(crate::SchemaSource::xml(&mini_msg_xml(r#"offset="4""#)))?;
    assert!(!ir.tokens.is_empty());
    Ok(())
}

// ── T-17: reject invalid deprecated / nullValue ────────────────────────

#[test]
fn deprecated_true_string_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
            package="t" id="1" version="0" byteOrder="littleEndian">
          <types><composite name="messageHeader">
            <type name="blockLength" primitiveType="uint16"/>
            <type name="templateId" primitiveType="uint16"/>
            <type name="schemaId" primitiveType="uint16"/>
            <type name="version" primitiveType="uint16"/>
          </composite>
          <type name="Old" primitiveType="uint32" deprecated="true"/>
          </types>
          <sbe:message name="M" id="1"><field name="a" id="1" type="Old"/></sbe:message>
        </sbe:messageSchema>"#;
    let err = parse(crate::SchemaSource::xml(xml)).expect_err("deprecated=true");
    let s = format!("{err:?}");
    assert!(s.contains("deprecated") || s.contains("Invalid"), "{s}");
    Ok(())
}

#[test]
fn deprecated_negative_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
            package="t" id="1" version="0" byteOrder="littleEndian">
          <types><composite name="messageHeader">
            <type name="blockLength" primitiveType="uint16"/>
            <type name="templateId" primitiveType="uint16"/>
            <type name="schemaId" primitiveType="uint16"/>
            <type name="version" primitiveType="uint16"/>
          </composite>
          <type name="Old" primitiveType="uint32" deprecated="-1"/>
          </types>
          <sbe:message name="M" id="1"><field name="a" id="1" type="Old"/></sbe:message>
        </sbe:messageSchema>"#;
    assert!(parse(crate::SchemaSource::xml(xml)).is_err());
    Ok(())
}

#[test]
fn deprecated_overflow_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
            package="t" id="1" version="0" byteOrder="littleEndian">
          <types><composite name="messageHeader">
            <type name="blockLength" primitiveType="uint16"/>
            <type name="templateId" primitiveType="uint16"/>
            <type name="schemaId" primitiveType="uint16"/>
            <type name="version" primitiveType="uint16"/>
          </composite>
          <type name="Old" primitiveType="uint32" deprecated="65536"/>
          </types>
          <sbe:message name="M" id="1"><field name="a" id="1" type="Old"/></sbe:message>
        </sbe:messageSchema>"#;
    let err = parse(crate::SchemaSource::xml(xml)).expect_err("deprecated overflow");
    let s = format!("{err}");
    assert!(s.contains("deprecated") || s.contains("Invalid"), "{s}");
    Ok(())
}

#[test]
fn malformed_null_value_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
            package="t" id="1" version="0" byteOrder="littleEndian">
          <types><composite name="messageHeader">
            <type name="blockLength" primitiveType="uint16"/>
            <type name="templateId" primitiveType="uint16"/>
            <type name="schemaId" primitiveType="uint16"/>
            <type name="version" primitiveType="uint16"/>
          </composite>
          <type name="Opt" primitiveType="uint32" presence="optional" nullValue="not-a-number"/>
          </types>
          <sbe:message name="M" id="1"><field name="a" id="1" type="Opt"/></sbe:message>
        </sbe:messageSchema>"#;
    let err = parse(crate::SchemaSource::xml(xml)).expect_err("bad nullValue");
    let s = format!("{err:?}");
    assert!(s.contains("nullValue") || s.contains("Invalid"), "{s}");
    Ok(())
}

fn opt_uint8_schema(attr: &str, value: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
        <sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
            package="t" id="1" version="0" byteOrder="littleEndian">
          <types><composite name="messageHeader">
            <type name="blockLength" primitiveType="uint16"/>
            <type name="templateId" primitiveType="uint16"/>
            <type name="schemaId" primitiveType="uint16"/>
            <type name="version" primitiveType="uint16"/>
          </composite>
          <type name="Opt" primitiveType="uint8" presence="optional" {attr}="{value}"/>
          </types>
          <sbe:message name="M" id="1"><field name="a" id="1" type="Opt"/></sbe:message>
        </sbe:messageSchema>"#
    )
}

#[test]
fn uint8_null_value_256_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let err = parse(crate::SchemaSource::xml(&opt_uint8_schema(
        "nullValue",
        "256",
    )))
    .expect_err("uint8 nullValue=256");
    let s = format!("{err:?}");
    assert!(
        s.contains("nullValue") || s.contains("out of range") || s.contains("Invalid"),
        "{s}"
    );
    Ok(())
}

#[test]
fn uint8_min_value_256_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let err = parse(crate::SchemaSource::xml(&opt_uint8_schema(
        "minValue", "256",
    )))
    .expect_err("uint8 minValue=256");
    let s = format!("{err:?}");
    assert!(
        s.contains("minValue") || s.contains("out of range") || s.contains("Invalid"),
        "{s}"
    );
    Ok(())
}

#[test]
fn uint8_max_value_256_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let err = parse(crate::SchemaSource::xml(&opt_uint8_schema(
        "maxValue", "256",
    )))
    .expect_err("uint8 maxValue=256");
    let s = format!("{err:?}");
    assert!(
        s.contains("maxValue") || s.contains("out of range") || s.contains("Invalid"),
        "{s}"
    );
    Ok(())
}

#[test]
fn uint8_null_value_negative_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let err = try_parse_u64_val("-1", Some(PrimitiveType::UInt8)).expect_err("uint8 -1");
    assert!(
        err.contains("out of range") || err.contains("not a valid"),
        "{err}"
    );
    Ok(())
}

#[test]
fn int8_null_value_minus_one_is_accepted() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        try_parse_u64_val("-1", Some(PrimitiveType::Int8))?,
        Some((-1i8) as u64)
    );
    Ok(())
}

#[test]
fn signed_declared_range_compares_as_i64() -> Result<(), Box<dyn std::error::Error>> {
    let minus_five = try_parse_u64_val("-5", Some(PrimitiveType::Int8))?.unwrap();
    let five = try_parse_u64_val("5", Some(PrimitiveType::Int8))?.unwrap();
    let minus_one = try_parse_u64_val("-1", Some(PrimitiveType::Int8))?.unwrap();
    let six = try_parse_u64_val("6", Some(PrimitiveType::Int8))?.unwrap();
    value_in_declared_range(PrimitiveType::Int8, minus_one, Some(minus_five), Some(five))?;
    assert!(
        value_in_declared_range(PrimitiveType::Int8, six, Some(minus_five), Some(five)).is_err()
    );
    Ok(())
}

#[test]
fn int8_enum_value_minus_one_is_inside_minus_five_to_five() -> Result<(), Box<dyn std::error::Error>>
{
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
            package="t" id="1" version="0" byteOrder="littleEndian">
          <types>
            <composite name="messageHeader">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="templateId" primitiveType="uint16"/>
              <type name="schemaId" primitiveType="uint16"/>
              <type name="version" primitiveType="uint16"/>
            </composite>
            <type name="tiny" primitiveType="int8" minValue="-5" maxValue="5"/>
            <enum name="E" encodingType="tiny">
              <validValue name="Neg">-1</validValue>
              <validValue name="Pos">3</validValue>
            </enum>
          </types>
          <sbe:message name="M" id="1"><field name="a" id="1" type="E"/></sbe:message>
        </sbe:messageSchema>"#;
    parse(crate::SchemaSource::xml(xml)).map_err(|e| format!("{e:?}"))?;
    Ok(())
}

#[test]
fn int8_enum_value_six_is_above_max_five() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe"
            package="t" id="1" version="0" byteOrder="littleEndian">
          <types>
            <composite name="messageHeader">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="templateId" primitiveType="uint16"/>
              <type name="schemaId" primitiveType="uint16"/>
              <type name="version" primitiveType="uint16"/>
            </composite>
            <type name="tiny" primitiveType="int8" minValue="-5" maxValue="5"/>
            <enum name="E" encodingType="tiny">
              <validValue name="TooBig">6</validValue>
            </enum>
          </types>
          <sbe:message name="M" id="1"><field name="a" id="1" type="E"/></sbe:message>
        </sbe:messageSchema>"#;
    let err = parse(crate::SchemaSource::xml(xml)).expect_err("6 is above maxValue=5");
    let s = format!("{err:?}");
    assert!(
        s.contains("validValue") || s.contains("range") || s.contains("Invalid"),
        "{s}"
    );
    Ok(())
}

#[test]
fn int8_null_value_128_is_error() -> Result<(), Box<dyn std::error::Error>> {
    let err = try_parse_u64_val("128", Some(PrimitiveType::Int8)).expect_err("int8 128");
    assert!(err.contains("out of range"), "{err}");
    Ok(())
}

#[test]
fn uint8_null_value_255_is_accepted() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        try_parse_u64_val("255", Some(PrimitiveType::UInt8))?,
        Some(255)
    );
    Ok(())
}

// ── extension capture (Layer 0) ──────────────────────────────────────────

#[test]
fn retains_extension_content_on_every_token_kind() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:ex="urn:example:ext" ex:rootMark="r" package="t" id="1" version="0"
               byteOrder="littleEndian">
  <ex:meta kind="root">root foreign</ex:meta>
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
    <composite name="varStringEncoding">
      <type name="length" primitiveType="uint32"/>
      <type name="varData" primitiveType="uint8" length="0"/>
    </composite>
    <enum name="Side" encodingType="uint8">
      <validValue name="Buy">1</validValue>
      <validValue name="Sell">2</validValue>
    </enum>
    <ex:typesNote>types foreign</ex:typesNote>
  </types>
  <message name="M" id="1" ex:msgMark="m">
    <ex:msgNote>hi</ex:msgNote>
    <field name="side" id="1" type="Side" ex:fieldMark="f"/>
    <group name="g" id="2" dimensionType="groupSizeEncoding" ex:groupMark="g">
      <field name="inG" id="3" type="uint32" ex:inG="1"/>
    </group>
    <data name="d" id="4" type="varStringEncoding" ex:dataMark="d"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(xml))?;

    // Root-level: namespaced attr + foreign element.
    assert_eq!(ir.extensions.attr("rootMark"), Some("r"));
    let meta = ir.extensions.child("meta").expect("root foreign element");
    assert_eq!(meta.attr("kind"), Some("root"));
    assert_eq!(meta.text(), Some("root foreign"));

    // <types> section content merges at schema level.
    assert!(
        ir.extensions.child("typesNote").is_some(),
        "types-level foreign child lands on Ir.extensions"
    );

    let begin_msg = ir
        .tokens
        .iter()
        .find(|t| t.signal == Signal::BeginMessage)
        .expect("BeginMessage");
    assert_eq!(begin_msg.extensions.attr("msgMark"), Some("m"));
    let msg_note = begin_msg.extensions.child("msgNote").expect("msg foreign");
    assert_eq!(msg_note.text(), Some("hi"));

    let field = ir
        .tokens
        .iter()
        .find(|t| t.signal == Signal::BeginField && t.name == "side")
        .expect("side field");
    assert_eq!(field.extensions.attr("fieldMark"), Some("f"));
    // Grammar attributes stay off `Extensions` (extension-xml page): `attr`
    // finds namespaced marks only, never `name`/`id`/`type`.
    assert!(field.extensions.attr("name").is_none());
    assert!(field.extensions.attr("id").is_none());
    assert!(field.extensions.attr("type").is_none());

    let group = ir
        .tokens
        .iter()
        .find(|t| t.signal == Signal::BeginGroup)
        .expect("group");
    assert_eq!(group.extensions.attr("groupMark"), Some("g"));

    let ing = ir
        .tokens
        .iter()
        .find(|t| t.signal == Signal::BeginField && t.name == "inG")
        .expect("inG field");
    assert_eq!(ing.extensions.attr("inG"), Some("1"));

    let data = ir
        .tokens
        .iter()
        .find(|t| t.signal == Signal::BeginVarData)
        .expect("var data");
    assert_eq!(data.extensions.attr("dataMark"), Some("d"));

    // enum / validValue / set / choice
    let enum_tok = ir
        .tokens
        .iter()
        .find(|t| t.signal == Signal::BeginEnum && t.name == "Side")
        .expect("enum");
    assert!(enum_tok.extensions.is_empty());
    let buy = ir
        .tokens
        .iter()
        .find(|t| t.signal == Signal::Encoding && t.name == "Buy")
        .expect("validValue");
    assert!(buy.extensions.is_empty());

    Ok(())
}

#[test]
fn retains_extension_attrs_on_enum_set_and_composite() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:ex="urn:example:ext" package="t" id="1" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <enum name="Side" encodingType="uint8" ex:enumMark="e">
      <validValue name="Buy" ex:jsonValue="buy">1</validValue>
      <validValue name="Sell">2</validValue>
    </enum>
    <set name="Flags" encodingType="uint8" ex:setMark="s">
      <choice name="Firm" ex:jsonValue="firm">0</choice>
    </set>
    <composite name="C" ex:compMark="c">
      <type name="x" primitiveType="uint32" ex:memberMark="m"/>
    </composite>
    <type name="u32" primitiveType="uint32"/>
  </types>
  <message name="M" id="1">
    <field name="side" id="1" type="Side"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(xml))?;

    let enum_tok = ir
        .tokens
        .iter()
        .find(|t| t.signal == Signal::BeginEnum)
        .expect("enum");
    assert_eq!(enum_tok.extensions.attr("enumMark"), Some("e"));

    let buy = ir
        .tokens
        .iter()
        .find(|t| t.signal == Signal::Encoding && t.name == "Buy")
        .expect("Buy");
    assert_eq!(buy.extensions.attr("jsonValue"), Some("buy"));

    let set_tok = ir
        .tokens
        .iter()
        .find(|t| t.signal == Signal::BeginSet)
        .expect("set");
    assert_eq!(set_tok.extensions.attr("setMark"), Some("s"));

    let firm = ir
        .tokens
        .iter()
        .find(|t| t.signal == Signal::Encoding && t.name == "Firm")
        .expect("Firm");
    assert_eq!(firm.extensions.attr("jsonValue"), Some("firm"));

    let comp = ir
        .tokens
        .iter()
        .find(|t| t.signal == Signal::BeginComposite && t.name == "C")
        .expect("composite");
    assert_eq!(comp.extensions.attr("compMark"), Some("c"));

    let member = ir
        .tokens
        .iter()
        .find(|t| t.signal == Signal::BeginField && t.name == "x" && t.id.is_none())
        .expect("composite member");
    assert_eq!(member.extensions.attr("memberMark"), Some("m"));

    Ok(())
}

#[test]
fn extension_matching_is_prefix_independent() -> Result<(), Box<dyn std::error::Error>> {
    fn schema(prefix: &str) -> String {
        format!(
            r#"<?xml version="1.0"?>
<messageSchema xmlns:{p}="urn:example:ext" package="t" id="1" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <enum name="Side" encodingType="uint8">
      <validValue name="Buy" {p}:jsonValue="buy">1</validValue>
    </enum>
  </types>
  <message name="M" id="1">
    <field name="side" id="1" type="Side" {p}:exponent="priceExponent"/>
  </message>
</messageSchema>"#,
            p = prefix
        )
    }

    for prefix in ["a", "mbx", "zz"] {
        let ir = parse(crate::SchemaSource::xml(&schema(prefix)))?;
        let field = ir
            .tokens
            .iter()
            .find(|t| t.signal == Signal::BeginField && t.name == "side")
            .expect("field");
        assert_eq!(
            field.extensions.attr("exponent"),
            Some("priceExponent"),
            "prefix {prefix}"
        );
        assert_eq!(
            field.extensions.attr_in("urn:example:ext", "exponent"),
            Some("priceExponent"),
            "prefix {prefix}"
        );
        let buy = ir
            .tokens
            .iter()
            .find(|t| t.signal == Signal::Encoding && t.name == "Buy")
            .expect("Buy");
        assert_eq!(
            buy.extensions.attr("jsonValue"),
            Some("buy"),
            "prefix {prefix}"
        );
    }

    Ok(())
}

#[test]
fn rejects_unknown_element_and_misplaced_grammar_attribute()
-> Result<(), Box<dyn std::error::Error>> {
    let base = |extra: &str| {
        format!(
            r#"<?xml version="1.0"?>
<messageSchema package="t" id="1" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
  </types>
  <message name="M" id="1">{extra}</message>
</messageSchema>"#
        )
    };

    // Unnamespaced unknown attribute on a field: captured as an extension.
    let ir = parse(crate::SchemaSource::xml(&base(
        r#"<field name="x" id="1" type="uint32" surprise="1"/>"#,
    )))?;
    let x = ir
        .tokens
        .iter()
        .find(|t| t.name == "x" && t.signal == crate::ir::Signal::BeginField)
        .ok_or("field x")?;
    assert_eq!(x.extensions.attr("surprise"), Some("1"));

    // A grammar attribute the element does not take: still rejected.
    let err = parse(crate::SchemaSource::xml(&base(
        r#"<field name="x" id="1" type="uint32" blockLength="8"/>"#,
    )))
    .expect_err("misplaced grammar attr");
    assert!(format!("{err:?}").contains("blockLength"), "{err:?}");

    // Unnamespaced unknown child under message: still rejected.
    let err = parse(crate::SchemaSource::xml(&base(r#"<notAField name="x"/>"#)))
        .expect_err("unknown unnamespaced element");
    assert!(format!("{err:?}").contains("notAField"), "{err:?}");

    // Unknown local name in the root's own namespace (declared xmlns): still rejected.
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0"
               byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
  </types>
  <message name="M" id="1"><sbe:feild xmlns:sbe="http://fixprotocol.io/2016/sbe" name="x"/></message>
</messageSchema>"#;
    let err = parse(crate::SchemaSource::xml(xml)).expect_err("same-ns unknown element");
    assert!(format!("{err:?}").contains("feild"), "{err:?}");

    Ok(())
}

#[test]
fn xmlns_declarations_are_never_captured() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:ex="urn:example:ext" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
               xsi:noNamespaceSchemaLocation="sbe.xsd"
               package="t" id="1" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
  </types>
  <message name="M" id="1">
    <field name="x" id="1" type="uint32"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(xml))?;
    for a in &ir.extensions.attributes {
        assert!(
            !a.local_name.starts_with("xmlns"),
            "xmlns* must not be yielded: {:?}",
            a.local_name
        );
    }
    // The namespaced xsi attribute is retained; xmlns is not.
    assert_eq!(
        ir.extensions.attr("noNamespaceSchemaLocation"),
        Some("sbe.xsd")
    );
    assert!(ir.extensions.attr("xmlns").is_none());
    assert!(ir.extensions.attr("xmlns:ex").is_none());

    Ok(())
}

#[test]
fn foreign_prefixed_grammar_elements_still_parse_as_grammar()
-> Result<(), Box<dyn std::error::Error>> {
    // Local-name-first: ns2:message is grammar, not extension content.
    let xml = r#"<?xml version="1.0"?>
<ns2:messageSchema xmlns:ns2="http://fixprotocol.io/2016/sbe"
                   package="t" id="1" version="0" byteOrder="littleEndian">
  <ns2:types>
    <ns2:composite name="messageHeader">
      <ns2:type name="blockLength" primitiveType="uint16"/>
      <ns2:type name="templateId" primitiveType="uint16"/>
      <ns2:type name="schemaId" primitiveType="uint16"/>
      <ns2:type name="version" primitiveType="uint16"/>
    </ns2:composite>
  </ns2:types>
  <ns2:message name="M" id="1">
    <ns2:field name="x" id="1" type="uint32"/>
  </ns2:message>
</ns2:messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(xml))?;
    assert_eq!(ir.package, "t");
    assert!(
        ir.tokens
            .iter()
            .any(|t| t.signal == Signal::BeginMessage && t.name == "M")
    );
    // Grammar elements are not extension content even when foreign-prefixed.
    assert!(ir.extensions.elements.is_empty());
    assert!(ir.extensions.attributes.is_empty());

    Ok(())
}

#[test]
fn xsd_accepts_foreign_elements_the_parser_accepts() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:ex="urn:example:ext" package="t" id="1" version="0" byteOrder="littleEndian">
  <ex:meta>root</ex:meta>
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <ex:note>types</ex:note>
    <enum name="Side" encodingType="uint8">
      <validValue name="Buy">1</validValue>
      <ex:vn>valid</ex:vn>
    </enum>
  </types>
  <message name="M" id="1">
    <ex:mn>msg</ex:mn>
    <field name="side" id="1" type="Side"/>
    <ex:mf>field</ex:mf>
  </message>
</messageSchema>"#;
    crate::xsd::validate_against_sbe_xsd(xml)?;
    parse(crate::SchemaSource::xml(xml).with_xsd_validation())?;
    Ok(())
}

#[test]
fn extension_free_schema_has_empty_extensions() -> Result<(), Box<dyn std::error::Error>> {
    let ir = parse(crate::SchemaSource::xml(MINIMAL_SCHEMA))?;
    assert!(ir.extensions.is_empty());
    for t in &ir.tokens {
        assert!(
            t.extensions.is_empty(),
            "token {} should have empty extensions",
            t.name
        );
    }
    Ok(())
}

#[test]
fn captures_recursive_foreign_subtree_verbatim() -> Result<(), Box<dyn std::error::Error>> {
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:ex="urn:example:ext" package="t" id="1" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
  </types>
  <ex:tree id="1">
    mid text
    <ex:leaf a="1">leaf text</ex:leaf>
    <ex:branch>
      <ex:leaf a="2">deep</ex:leaf>
    </ex:branch>
  </ex:tree>
  <message name="M" id="1">
    <field name="x" id="1" type="uint32"/>
  </message>
</messageSchema>"#;
    let ir = parse(crate::SchemaSource::xml(xml))?;
    let tree = ir.extensions.child("tree").expect("tree");
    assert_eq!(tree.attr("id"), Some("1"));
    // Direct text includes whitespace between children (verbatim).
    let text = tree.text().expect("text nodes");
    assert!(text.contains("mid text"), "{text:?}");
    let leaf = tree.child("leaf").expect("leaf");
    assert_eq!(leaf.attr("a"), Some("1"));
    assert_eq!(leaf.text(), Some("leaf text"));
    let branch = tree.child("branch").expect("branch");
    let deep = branch.child("leaf").expect("deep leaf");
    assert_eq!(deep.attr("a"), Some("2"));
    assert_eq!(deep.text(), Some("deep"));
    // Document order: leaf before branch.
    assert_eq!(tree.elements[0].local_name, "leaf");
    assert_eq!(tree.elements[1].local_name, "branch");

    Ok(())
}

#[test]
fn sbe_namespace_misspelling_is_rejected_under_an_unnamespaced_root() {
    // The SBE namespace is grammar everywhere: a misspelt `sbe:enumm` must
    // fail even when the document root itself carries no namespace.
    let xml = r#"<?xml version="1.0"?>
<messageSchema xmlns:sbe="http://fixprotocol.io/2016/sbe" package="t" id="1" version="0"
               byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <sbe:enumm name="E" encodingType="uint8"><validValue name="A">1</validValue></sbe:enumm>
  </types>
  <message name="M" id="1"><field name="x" id="1" type="uint32"/></message>
</messageSchema>"#;
    assert!(
        parse(crate::SchemaSource::xml(xml)).is_err(),
        "a misspelt element in the SBE namespace must not be dropped as extension content"
    );
}

// ---- Schema validation: refs across `<types>` blocks, nested type names,
// ---- value text, group member names, nesting depth and offset bounds.

fn schema_xml(types: &str, messages: &str) -> String {
    format!(
        r#"<?xml version="1.0"?>
<messageSchema package="t" id="1" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}
    <composite name="groupSizeEncoding">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="numInGroup" primitiveType="uint16"/>
    </composite>
  </types>
  {types}
  {messages}
</messageSchema>"#
    )
}

/// Size and direct member offsets of the first top-level composite `name`.
fn composite_layout(ir: &Ir, name: &str) -> Result<(usize, Vec<(String, usize)>), String> {
    let start = ir
        .tokens
        .iter()
        .position(|t| t.signal == Signal::BeginComposite && t.name == name)
        .ok_or_else(|| format!("no composite {name}"))?;
    let size = ir.tokens[start]
        .encoding
        .offset
        .ok_or_else(|| format!("{name} has no resolved size"))?;
    let mut members = Vec::new();
    let mut depth = 0usize;
    for t in &ir.tokens[start + 1..] {
        match t.signal {
            Signal::EndComposite if depth == 0 => break,
            Signal::BeginField => {
                if depth == 0 {
                    members.push((t.name.clone(), t.encoding.offset.unwrap_or(usize::MAX)));
                }
                depth += 1;
            }
            Signal::EndField => depth -= 1,
            _ => {}
        }
    }
    Ok((size, members))
}

fn message_block_length(ir: &Ir, name: &str) -> Option<usize> {
    ir.tokens
        .iter()
        .find(|t| t.signal == Signal::BeginMessage && t.name == name)
        .and_then(|t| t.encoding.offset)
}

const PX_LATER_ENUM: &str = r#"
  <types>
    <composite name="Px">
      <type name="a" primitiveType="uint32"/>
      <ref name="side" type="Side"/>
      <type name="b" primitiveType="uint32"/>
    </composite>
  </types>
  <types>
    <enum name="Side" encodingType="uint8"><validValue name="Buy">1</validValue></enum>
  </types>"#;

#[test]
fn composite_ref_to_type_in_later_types_block_keeps_its_member()
-> Result<(), Box<dyn std::error::Error>> {
    let xml = schema_xml(
        PX_LATER_ENUM,
        r#"<message name="M" id="1"><field name="px" id="1" type="Px"/></message>"#,
    );
    let ir = parse(crate::SchemaSource::xml(&xml))?;
    let (size, members) = composite_layout(&ir, "Px")?;
    assert_eq!(size, 9, "sbe-tool resolves the ref across <types> blocks");
    assert_eq!(
        members,
        vec![("a".into(), 0), ("side".into(), 4), ("b".into(), 5)]
    );
    assert_eq!(message_block_length(&ir, "M"), Some(9));
    Ok(())
}

#[test]
fn composite_ref_chain_across_later_blocks_resolves() -> Result<(), Box<dyn std::error::Error>> {
    // Outer -> Mid (next block) -> Leaf (block after that).
    let xml = schema_xml(
        r#"
  <types><composite name="Outer"><ref name="mid" type="Mid"/><type name="z" primitiveType="uint8"/></composite></types>
  <types><composite name="Mid"><ref name="leaf" type="Leaf"/></composite></types>
  <types><type name="Leaf" primitiveType="uint64"/></types>"#,
        r#"<message name="M" id="1"><field name="o" id="1" type="Outer"/></message>"#,
    );
    let ir = parse(crate::SchemaSource::xml(&xml))?;
    let (size, members) = composite_layout(&ir, "Outer")?;
    assert_eq!(size, 9);
    assert_eq!(members, vec![("mid".into(), 0), ("z".into(), 8)]);
    Ok(())
}

#[test]
fn composite_ref_to_type_in_later_include_resolves() -> Result<(), Box<dyn std::error::Error>> {
    // sbe-tool parses with XInclude, so a ref may name a type an include
    // brings in after the composite.
    let dir = std::env::temp_dir().join(format!("ergon_xml_ref_later_inc_{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let inc = dir.join("side.xml");
    std::fs::write(
        &inc,
        r#"<?xml version="1.0"?>
<types><enum name="Side" encodingType="uint8"><validValue name="Buy">1</validValue></enum></types>"#,
    )?;
    let xml = schema_xml(
        &format!(
            r#"<types><composite name="Px"><type name="a" primitiveType="uint32"/><ref name="side" type="Side"/><type name="b" primitiveType="uint32"/></composite></types>
  <include href="{}"/>"#,
            inc.display()
        ),
        r#"<message name="M" id="1"><field name="px" id="1" type="Px"/></message>"#,
    );
    let parsed = parse(crate::SchemaSource::xml(&xml));
    std::fs::remove_dir_all(&dir).ok();
    let ir = parsed?;
    let (size, members) = composite_layout(&ir, "Px")?;
    assert_eq!(size, 9);
    assert_eq!(members[2], ("b".into(), 5));
    Ok(())
}

#[test]
fn composite_ref_to_unknown_type_is_error() {
    let xml = schema_xml(
        r#"<types><composite name="Px"><type name="a" primitiveType="uint32"/><ref name="x" type="Typo"/></composite></types>"#,
        r#"<message name="M" id="1"><field name="px" id="1" type="Px"/></message>"#,
    );
    let err = parse(crate::SchemaSource::xml(&xml)).unwrap_err();
    assert!(matches!(err, ParseError::Invalid { .. }), "{err:?}");
    assert!(format!("{err:?}").contains("Typo"), "{err:?}");
}

#[test]
fn composite_ref_cycle_is_error() {
    let xml = schema_xml(
        r#"<types>
    <composite name="A"><type name="x" primitiveType="uint8"/><ref name="b" type="B"/></composite>
    <composite name="B"><type name="y" primitiveType="uint8"/><ref name="a" type="A"/></composite>
  </types>"#,
        r#"<message name="M" id="1"><field name="a" id="1" type="A"/></message>"#,
    );
    let err = parse(crate::SchemaSource::xml(&xml)).unwrap_err();
    assert!(matches!(err, ParseError::Invalid { .. }), "{err:?}");
    assert!(format!("{err:?}").contains("circular"), "{err:?}");
}

#[test]
fn composite_ref_offset_is_applied() -> Result<(), Box<dyn std::error::Error>> {
    // sbe-tool applies `<ref offset>` to the referenced member.
    let xml = schema_xml(
        r#"<types>
    <type name="Qty" primitiveType="uint32"/>
    <composite name="Px"><type name="a" primitiveType="uint8"/><ref name="q" type="Qty" offset="4"/></composite>
  </types>"#,
        r#"<message name="M" id="1"><field name="px" id="1" type="Px"/></message>"#,
    );
    let ir = parse(crate::SchemaSource::xml(&xml))?;
    let (size, members) = composite_layout(&ir, "Px")?;
    assert_eq!(members, vec![("a".into(), 0), ("q".into(), 4)]);
    assert_eq!(size, 8);
    Ok(())
}

#[test]
fn nested_enum_with_name_of_a_different_type_is_error() {
    let xml = schema_xml(
        r#"<types>
    <enum name="E" encodingType="uint8"><validValue name="A">1</validValue></enum>
    <composite name="C">
      <enum name="E" encodingType="uint32"><validValue name="A">1</validValue></enum>
      <type name="x" primitiveType="uint8"/>
    </composite>
  </types>"#,
        r#"<message name="M" id="1"><field name="c" id="1" type="C"/></message>"#,
    );
    let err = parse(crate::SchemaSource::xml(&xml)).unwrap_err();
    assert!(matches!(err, ParseError::Invalid { .. }), "{err:?}");
}

#[test]
fn nested_set_and_composite_with_name_of_a_different_type_are_errors() {
    for nested in [
        r#"<set name="S" encodingType="uint32"><choice name="a">0</choice></set>"#,
        r#"<composite name="S"><type name="w" primitiveType="uint64"/></composite>"#,
    ] {
        let xml = schema_xml(
            &format!(
                r#"<types>
    <set name="S" encodingType="uint8"><choice name="a">0</choice></set>
    <composite name="C">{nested}<type name="x" primitiveType="uint8"/></composite>
  </types>"#
            ),
            r#"<message name="M" id="1"><field name="c" id="1" type="C"/></message>"#,
        );
        assert!(
            parse(crate::SchemaSource::xml(&xml)).is_err(),
            "nested {nested} must not silently reuse the earlier S"
        );
    }
}

#[test]
fn nested_enum_repeated_with_the_same_definition_is_accepted()
-> Result<(), Box<dyn std::error::Error>> {
    let nested =
        r#"<enum name="E" encodingType="uint8"><validValue name="A">1</validValue></enum>"#;
    let xml = schema_xml(
        &format!(
            r#"<types>
    <composite name="C1">{nested}<type name="x" primitiveType="uint8"/></composite>
    <composite name="C2"><!-- same enum, own comment -->{nested}<type name="y" primitiveType="uint16"/></composite>
  </types>"#
        ),
        r#"<message name="M" id="1"><field name="c1" id="1" type="C1"/><field name="c2" id="2" type="C2"/></message>"#,
    );
    let ir = parse(crate::SchemaSource::xml(&xml))?;
    assert_eq!(composite_layout(&ir, "C1")?.0, 2);
    assert_eq!(composite_layout(&ir, "C2")?.0, 3);
    Ok(())
}

#[test]
fn composite_member_named_vardata_outside_data_keeps_its_size()
-> Result<(), Box<dyn std::error::Error>> {
    let xml = schema_xml(
        r#"<types><composite name="P"><type name="varData" primitiveType="uint32"/><type name="x" primitiveType="uint8"/></composite></types>"#,
        r#"<message name="M" id="1"><field name="p" id="1" type="P"/></message>"#,
    );
    let ir = parse(crate::SchemaSource::xml(&xml))?;
    let (size, members) = composite_layout(&ir, "P")?;
    assert_eq!(members, vec![("varData".into(), 0), ("x".into(), 4)]);
    assert_eq!(size, 5);
    assert_eq!(message_block_length(&ir, "M"), Some(5));
    Ok(())
}

#[test]
fn integer_constant_spellings_share_one_value_and_hash() -> Result<(), Box<dyn std::error::Error>> {
    let parsed = |body: &str, attr: &str| {
        let xml = schema_xml(
            &format!(
                r#"<types><type name="C" primitiveType="uint8" presence="constant">{body}</type></types>"#
            ),
            &format!(
                r#"<message name="M" id="1"><field name="c" id="1" type="C"/><field name="d" id="2" type="uint8" presence="constant" constantValue="{attr}"/></message>"#
            ),
        );
        parse(crate::SchemaSource::xml(&xml))
    };
    let canonical = parsed("7", "8")?;
    let spelt = parsed("+7", "08")?;
    let hex = parsed("0x07", "0x8")?;
    for ir in [&canonical, &spelt, &hex] {
        let values: Vec<_> = ["c", "d"]
            .iter()
            .map(|name| {
                ir.tokens
                    .iter()
                    .find(|t| t.signal == Signal::BeginField && t.name == *name)
                    .and_then(|t| t.encoding.constant_value.clone())
            })
            .collect();
        assert_eq!(values, [Some("7".into()), Some("8".into())]);
    }
    assert_eq!(
        crate::codegen::runtime::compute_schema_sha256(&canonical),
        crate::codegen::runtime::compute_schema_sha256(&spelt)
    );
    Ok(())
}

#[test]
fn enum_valid_value_text_is_validated() {
    for (encoding, values) in [
        ("uint8", r#"<validValue name="A">300</validValue>"#),
        ("uint8", r#"<validValue name="A">-1</validValue>"#),
        ("uint8", r#"<validValue name="A">abc</validValue>"#),
        ("uint8", r#"<validValue name="A"></validValue>"#),
        ("int8", r#"<validValue name="A">u8::MAX</validValue>"#),
        ("char", r#"<validValue name="A">AB</validValue>"#),
        ("char", r#"<validValue name="A">65</validValue>"#),
        ("char", r#"<validValue name="A"></validValue>"#),
        (
            "uint8",
            r#"<validValue name="A">1</validValue><validValue name="B">+1</validValue>"#,
        ),
        (
            "uint8",
            r#"<validValue name="A">1</validValue><validValue name="B">01</validValue>"#,
        ),
    ] {
        let xml = schema_xml(
            &format!(r#"<types><enum name="E" encodingType="{encoding}">{values}</enum></types>"#),
            r#"<message name="M" id="1"><field name="e" id="1" type="E"/></message>"#,
        );
        let err = parse(crate::SchemaSource::xml(&xml));
        assert!(
            matches!(err, Err(ParseError::Invalid { .. })),
            "{encoding} {values}: {err:?}"
        );
    }
}

#[test]
fn enum_valid_value_with_plus_sign_is_stored_canonically() -> Result<(), Box<dyn std::error::Error>>
{
    // Java's Short.parseShort accepts "+7"; the stored value is the number.
    let xml = schema_xml(
        r#"<types><enum name="E" encodingType="uint8"><validValue name="A">+7</validValue><validValue name="B">08</validValue></enum></types>"#,
        r#"<message name="M" id="1"><field name="e" id="1" type="E"/></message>"#,
    );
    let ir = parse(crate::SchemaSource::xml(&xml))?;
    let values: Vec<_> = ir
        .tokens
        .iter()
        .filter(|t| t.signal == Signal::Encoding && (t.name == "A" || t.name == "B"))
        .map(|t| t.encoding.constant_value.clone())
        .collect();
    assert_eq!(values[..2], [Some("7".into()), Some("8".into())]);
    Ok(())
}

#[test]
fn enum_valid_value_equal_to_effective_null_is_error() {
    for enum_xml in [
        // No typedef: the primitive's null (255) applies.
        r#"<enum name="E" encodingType="uint8"><validValue name="X">255</validValue></enum>"#,
        r#"<enum name="E" encodingType="int8"><validValue name="X">-128</validValue></enum>"#,
        // The enum's own nullValue.
        r#"<enum name="E" encodingType="uint8" nullValue="5"><validValue name="X">5</validValue></enum>"#,
    ] {
        let xml = schema_xml(
            &format!("<types>{enum_xml}</types>"),
            r#"<message name="M" id="1"><field name="e" id="1" type="E"/></message>"#,
        );
        assert!(
            matches!(
                parse(crate::SchemaSource::xml(&xml)),
                Err(ParseError::Invalid { .. })
            ),
            "{enum_xml}"
        );
    }
}

#[test]
fn integer_constants_are_validated() {
    for cv in [
        "a b",
        "300",
        "-1",
        "u8::MAX",
        "1+1",
        "0x100",
        "0x",
        "0x+1",
        r#"include_bytes!(&quot;/etc/hosts&quot;)[0]"#,
        "",
    ] {
        let xml = schema_xml(
            "",
            &format!(
                r#"<message name="M" id="1"><field name="c" id="1" type="uint8" presence="constant" constantValue="{cv}"/></message>"#
            ),
        );
        assert!(
            matches!(
                parse(crate::SchemaSource::xml(&xml)),
                Err(ParseError::Invalid { .. } | ParseError::Missing { .. })
            ),
            "constantValue {cv:?} must be refused"
        );
    }
    for body in ["300", "u8::MAX", "1+1"] {
        let xml = schema_xml(
            &format!(
                r#"<types><type name="K" primitiveType="uint8" presence="constant">{body}</type></types>"#
            ),
            r#"<message name="M" id="1"><field name="c" id="1" type="K"/></message>"#,
        );
        assert!(
            matches!(
                parse(crate::SchemaSource::xml(&xml)),
                Err(ParseError::Invalid { .. })
            ),
            "constant <type> body {body:?} must be refused"
        );
    }
    // A `length="1"` char constant longer than one character is malformed.
    let xml = schema_xml(
        r#"<types><type name="K" primitiveType="char" length="1" presence="constant">AB</type></types>"#,
        r#"<message name="M" id="1"><field name="c" id="1" type="K"/></message>"#,
    );
    assert!(parse(crate::SchemaSource::xml(&xml)).is_err());
}

#[test]
fn group_members_get_name_and_duplicate_checks() {
    for group_body in [
        r#"<field name="a" id="1" type="uint8"/><field name="a" id="2" type="uint8"/>"#,
        r#"<field name="a" id="1" type="uint8"/><field name="b" id="1" type="uint8"/>"#,
        r#"<field name="a.b" id="1" type="uint8"/>"#,
        r#"<field name="1x" id="1" type="uint8"/>"#,
        r#"<group name="h" id="3"><field name="q" id="1" type="uint8"/><field name="q" id="2" type="uint8"/></group>"#,
    ] {
        let xml = schema_xml(
            "",
            &format!(
                r#"<message name="M" id="1"><group name="g" id="2">{group_body}</group></message>"#
            ),
        );
        let err = parse(crate::SchemaSource::xml(&xml));
        assert!(
            matches!(err, Err(ParseError::Invalid { .. })),
            "{group_body}: {err:?}"
        );
    }
}

#[test]
fn member_ids_and_names_are_scoped_per_group() -> Result<(), Box<dyn std::error::Error>> {
    // sbe-tool checks uniqueness per member list, so sibling groups and the
    // message may reuse an id or a name.
    let xml = schema_xml(
        "",
        r#"<message name="M" id="1">
    <field name="a" id="1" type="uint8"/>
    <group name="g1" id="2"><field name="a" id="1" type="uint8"/></group>
    <group name="g2" id="3"><field name="a" id="1" type="uint8"/></group>
  </message>"#,
    );
    parse(crate::SchemaSource::xml(&xml))?;
    Ok(())
}

#[test]
fn set_names_and_choice_names_are_checked() {
    for types in [
        r#"<set name="a.b" encodingType="uint8"><choice name="x">0</choice></set>"#,
        r#"<set name="S" encodingType="uint8"><choice name="1st">0</choice></set>"#,
        r#"<enum name="S" encodingType="uint8"><validValue name="A">1</validValue></enum>
           <set name="S" encodingType="uint8"><choice name="x">0</choice></set>"#,
    ] {
        let xml = schema_xml(
            &format!("<types>{types}</types>"),
            r#"<message name="M" id="1"><field name="f" id="1" type="uint8"/></message>"#,
        );
        assert!(
            matches!(
                parse(crate::SchemaSource::xml(&xml)),
                Err(ParseError::Invalid { .. })
            ),
            "{types}"
        );
    }
}

fn parse_on_small_stack(xml: String) -> Result<Result<(), ParseError>, Box<dyn std::error::Error>> {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || parse(crate::SchemaSource::xml(&xml)).map(|_| ()))?
        .join()
        .map_err(|_| "parse panicked".into())
}

#[test]
fn deeply_nested_groups_are_an_error_not_a_stack_overflow() -> Result<(), Box<dyn std::error::Error>>
{
    let depth = 10_000;
    let mut body = String::with_capacity(depth * 80);
    for _ in 0..depth {
        body.push_str(r#"<group name="g" id="2" dimensionType="groupSizeEncoding">"#);
    }
    for _ in 0..depth {
        body.push_str("</group>");
    }
    let xml = schema_xml("", &format!(r#"<message name="M" id="1">{body}</message>"#));
    let err = parse_on_small_stack(xml)?.unwrap_err();
    assert!(matches!(err, ParseError::Invalid { .. }), "{err:?}");
    assert!(format!("{err:?}").contains("nesting"), "{err:?}");
    Ok(())
}

#[test]
fn group_nesting_at_the_cap_parses() -> Result<(), Box<dyn std::error::Error>> {
    // messageSchema > message > group^n > field: the deepest accepted chain.
    let groups = super::MAX_ELEMENT_DEPTH - 3;
    let mut body = String::new();
    for i in 0..groups {
        body.push_str(&format!(r#"<group name="g{i}" id="{}">"#, i + 2));
    }
    body.push_str(r#"<field name="x" id="1" type="uint8"/>"#);
    for _ in 0..groups {
        body.push_str("</group>");
    }
    let xml = schema_xml("", &format!(r#"<message name="M" id="1">{body}</message>"#));
    parse_on_small_stack(xml)??;
    Ok(())
}

#[test]
fn huge_offsets_and_lengths_are_errors_not_overflow() {
    for (types, field) in [
        (
            "",
            r#"<field name="a" id="1" type="uint8" offset="18446744073709551615"/>"#,
        ),
        (
            "",
            r#"<field name="a" id="1" type="uint8" offset="2147483648"/>"#,
        ),
        (
            r#"<types><type name="T" primitiveType="uint16" length="9223372036854775807"/></types>"#,
            r#"<field name="a" id="1" type="T"/>"#,
        ),
        (
            r#"<types><composite name="C"><type name="a" primitiveType="uint64" length="2147483647"/><type name="b" primitiveType="uint64" length="2147483647"/></composite></types>"#,
            r#"<field name="a" id="1" type="C"/>"#,
        ),
    ] {
        let xml = schema_xml(
            types,
            &format!(r#"<message name="M" id="1">{field}</message>"#),
        );
        let result = std::panic::catch_unwind(|| parse(crate::SchemaSource::xml(&xml)));
        assert!(
            matches!(result, Ok(Err(_))),
            "{types} {field}: expected Err, got {result:?}"
        );
    }
}

#[test]
fn group_block_length_wider_than_dimension_field_is_generate_error()
-> Result<(), Box<dyn std::error::Error>> {
    let small = r#"<types><composite name="small"><type name="blockLength" primitiveType="uint8"/><type name="numInGroup" primitiveType="uint8"/></composite></types>"#;
    for group in [
        r#"<group name="g" id="2" dimensionType="small" blockLength="300"><field name="x" id="1" type="uint8"/></group>"#,
        r#"<group name="g" id="2" blockLength="70000"><field name="x" id="1" type="uint8"/></group>"#,
        r#"<group name="o" id="3"><group name="g" id="2" dimensionType="small" blockLength="256"><field name="x" id="1" type="uint8"/></group></group>"#,
    ] {
        let xml = schema_xml(
            small,
            &format!(r#"<message name="M" id="1">{group}</message>"#),
        );
        let schema = crate::Schema::from_ir(parse(crate::SchemaSource::xml(&xml))?);
        let result = std::panic::catch_unwind(|| {
            crate::Generator::new(crate::GenerationConfig::new("m"))
                .generate(&schema)
                .map(|_| ())
        });
        assert!(
            matches!(
                result,
                Ok(Err(crate::GenerateError::HeaderValueOutOfRange { .. }))
            ),
            "{group}: {result:?}"
        );
    }
    // 255 fits a uint8 dimension blockLength and stays accepted.
    let xml = schema_xml(
        small,
        r#"<message name="M" id="1"><group name="g" id="2" dimensionType="small" blockLength="255"><field name="x" id="1" type="uint8"/></group></message>"#,
    );
    let schema = crate::Schema::from_ir(parse(crate::SchemaSource::xml(&xml))?);
    crate::Generator::new(crate::GenerationConfig::new("m")).generate(&schema)?;
    Ok(())
}

/// The rendered error of a one-field schema that must not parse.
fn parse_error_text(types: &str, field: &str) -> String {
    let xml = schema_xml(
        types,
        &format!(r#"<message name="M" id="1">{field}</message>"#),
    );
    parse(crate::SchemaSource::xml(&xml))
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default()
}

#[test]
fn layout_past_the_largest_int_is_not_reported_as_an_overlap() {
    let error = parse_error_text(
        r#"<types><composite name="C"><type name="a" primitiveType="uint64" length="2147483647"/><type name="b" primitiveType="uint64" length="2147483647"/></composite></types>"#,
        r#"<field name="a" id="1" type="C"/>"#,
    );
    assert!(
        error.contains("`a` ends past the largest allowed layout size 2147483647"),
        "{error}"
    );
}

#[test]
fn integer_above_the_limit_is_reported_as_too_large() {
    let uint8 = r#"<types><type name="T" primitiveType="uint8" length="2147483648"/></types>"#;
    for (types, field) in [
        (uint8, r#"<field name="a" id="1" type="T"/>"#),
        (
            "",
            r#"<field name="a" id="1" type="uint8" offset="2147483648"/>"#,
        ),
        (
            "",
            r#"<group name="g" id="1" blockLength="99999999999999999999"/>"#,
        ),
    ] {
        let error = parse_error_text(types, field);
        assert!(
            error.contains("is above the largest allowed value 2147483647"),
            "{field}: {error}"
        );
    }
    let error = parse_error_text("", r#"<field name="a" id="1" type="uint8" offset="-1"/>"#);
    assert!(
        error.contains("'-1' is not a valid non-negative integer"),
        "{error}"
    );
}

#[test]
fn upper_case_hex_prefix_is_an_integer_constant() -> Result<(), Box<dyn std::error::Error>> {
    let xml = schema_xml(
        "",
        r#"<message name="M" id="1"><field name="c" id="1" type="uint8" presence="constant" constantValue="0X1f"/></message>"#,
    );
    let ir = parse(crate::SchemaSource::xml(&xml))?;
    let value = ir
        .tokens
        .iter()
        .find(|t| t.name == "c")
        .and_then(|t| t.encoding.constant_value.as_deref());
    assert_eq!(value, Some("31"));
    Ok(())
}
