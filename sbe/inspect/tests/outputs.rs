//! The three outputs (spec 6.7): `compact` is one line per message, `pretty`
//! puts the match class and evidence on the first line, `json` is one valid
//! JSON object per record per line; printed strings are escaped (6.8).

mod common;

use common::{TestResult, car_sample, catalogue, order_sample};
use ergo_sbe_inspect::Inspector;

/// A `char` enum's `E`, with a value that is one space, and the constants
/// that spell `E.Blank`. Both fields read the same one-byte block.
const SPACE: &str = r#"<messageSchema package="space" id="63" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <enum name="E" encodingType="char">
      <validValue name="Blank"> </validValue>
    </enum>
  </types>
  <message name="Space" id="1">
    <field name="wire" id="1" type="E"/>
    <field name="named" id="2" type="E" presence="constant" valueRef="E.Blank"/>
  </message>
</messageSchema>"#;

/// A `char` enum value that is one space is a value, not padding to trim.
#[test]
fn a_space_enum_value_reads_by_name() -> TestResult {
    let catalogue = ergo_sbe_inspect::Catalogue::builder()
        .xml("space", SPACE)?
        .build()?;
    let mut bytes = common::header(1, 1, 63, 0);
    bytes.push(b' ');
    let text = Inspector::new(&catalogue)
        .inspect(&bytes)
        .json()
        .to_string();
    assert!(
        text.contains(r#""fields":{"wire":"Blank","named":"Blank"}"#),
        "{text}"
    );
    Ok(())
}

/// A `char` literal, with or without a declared length, is printed as written,
/// even spelt like the enum value `S.x`; a field's `valueRef` on a `char` is the
/// char it names in every format, as `JsonPrinter` prints it.
#[test]
fn a_long_char_literal_is_not_read_as_a_value_ref() -> TestResult {
    let xml = r#"<messageSchema package="spelt" id="64" version="0" byteOrder="littleEndian">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <enum name="S" encodingType="char"><validValue name="x">Q</validValue></enum>
    <type name="Spelt" primitiveType="char" length="3" presence="constant">S.x</type>
    <type name="Word" primitiveType="char" length="6"/>
    <type name="Short" primitiveType="char" presence="constant">S.x</type>
  </types>
  <message name="Msg" id="1">
    <field name="literal" id="1" type="Spelt"/>
    <field name="named" id="2" type="char" presence="constant" valueRef="S.x"/>
    <field name="onWord" id="3" type="Word" presence="constant" valueRef="S.x"/>
    <field name="unsized" id="4" type="Short"/>
  </message>
</messageSchema>"#;
    let catalogue = ergo_sbe_inspect::Catalogue::builder()
        .xml("spelt", xml)?
        .build()?;
    let mut inspector = Inspector::new(&catalogue).with_framing(ergo_sbe_inspect::Framing::Single);
    let frame = common::header(0, 1, 64, 0);
    let text = inspector.inspect(&frame).json().to_string();
    assert!(
        text.contains(r#""fields":{"literal":"S.x","named":"Q","onWord":"Q","unsized":"S.x"}"#),
        "{text}"
    );
    let compact = inspector.inspect(&frame).compact().to_string();
    assert!(compact.contains(r#"named: "Q""#), "{compact}");
    Ok(())
}

/// A numeric constant prints as a wire value of its type does. These are the
/// values where that is not what `JsonPrinter` prints for the constant (`-2`,
/// `0.10000000149011612`, `"1/0"`), so `sbe_tool_json`'s constants case leaves
/// them out.
#[test]
fn a_numeric_constant_prints_as_a_wire_value_of_its_type() -> TestResult {
    let xml = common::tiny_schema(
        "limits",
        62,
        r#"<message name="Limits" id="1">
    <field name="big" id="1" type="uint64" presence="constant" constantValue="18446744073709551614"/>
    <field name="tenth" id="2" type="float" presence="constant" constantValue="0.1"/>
    <field name="endless" id="3" type="double" presence="constant" constantValue="Infinity"/>
    <field name="minus" id="4" type="float" presence="constant" constantValue="-NaN"/>
  </message>"#,
    );
    let catalogue = ergo_sbe_inspect::Catalogue::builder()
        .xml("limits", &xml)?
        .build()?;
    let bytes = common::header(0, 1, 62, 0);
    let text = Inspector::new(&catalogue)
        .with_framing(ergo_sbe_inspect::Framing::Single)
        .inspect(&bytes)
        .json()
        .to_string();
    assert!(
        text.contains(
            r#""fields":{"big":18446744073709551614,"tenth":0.1,"endless":"inf","minus":"NaN(0xffc00000)"}"#
        ),
        "{text}"
    );
    Ok(())
}

/// A NaN prints as `NaN` only with the canonical quiet bits; any other NaN
/// keeps its sign and payload in the text, so no bit of it is lost.
#[test]
fn a_nan_other_than_the_canonical_one_keeps_its_bits() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?.bytes;
    let mpg = 35.9f32.to_le_bytes();
    let at = car.windows(4).position(|w| w == mpg).ok_or("no mpg")?;
    for (bits, text) in [
        (0x7fc0_0000u32, "mpg: NaN }"),
        (0x7fc0_0001, "mpg: NaN(0x7fc00001) }"),
        (0xffc0_0000, "mpg: NaN(0xffc00000) }"),
    ] {
        let mut bytes = car.clone();
        bytes.splice(at..at + 4, bits.to_le_bytes());
        let reading = Inspector::new(&catalogue).inspect(&bytes);
        let line = reading.compact().to_string();
        assert!(line.contains(text), "{line}");
        let value = text.trim_start_matches("mpg: ").trim_end_matches(" }");
        assert!(reading.pretty().to_string().contains(value));
        assert!(
            reading.json().to_string().contains(&format!("\"{value}\"")),
            "{value}"
        );
    }
    Ok(())
}

#[test]
fn compact_is_one_line_with_the_match_class_first() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?;
    let line = Inspector::new(&catalogue)
        .inspect(&car.bytes)
        .compact()
        .to_string();
    assert!(!line.contains('\n'), "{line}");
    assert!(
        line.starts_with("Exact Car { serialNumber: 1234, "),
        "{line}"
    );
    Ok(())
}

#[test]
fn pretty_puts_one_field_per_line_under_a_header_line() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?;
    let text = Inspector::new(&catalogue)
        .inspect(&car.bytes)
        .pretty()
        .to_string();
    let mut lines = text.lines();
    let first = lines.next().unwrap_or_default();
    assert!(first.starts_with("Car  Exact  schema 1 v1"), "{first}");
    assert!(first.contains("evidence: "), "{first}");
    assert!(text.contains("\n  serialNumber: 1234\n"), "{text}");
    assert!(text.contains("\n  fuelFigures: 2 entries\n"), "{text}");
    assert!(text.contains("\n      speed: 30\n"), "{text}");
    Ok(())
}

#[test]
fn pretty_with_shows_a_fields_own_text_beside_its_value() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?;
    let reading = Inspector::new(&catalogue).inspect(&car.bytes);
    let text = reading
        .pretty_with(&|path: &str, _field: &ergo_sbe_inspect::Field<'_>| {
            (path == "serialNumber").then(|| "1234 -> a number".to_string())
        })
        .to_string();
    assert!(
        text.contains("\n  serialNumber: 1234 -> a number\n"),
        "{text}"
    );
    // The fields with no text of their own keep their plain value.
    assert!(text.contains("\n  vehicleCode: \"ABCDEF\"\n"), "{text}");
    Ok(())
}

/// A message read inside var data asks for its fields' text too, by a path
/// that starts with the data field's own and a `/`; the message after it
/// adds `+/`. Every path the hook is asked for is unique to one field.
#[test]
fn the_hook_is_asked_for_the_fields_of_a_message_nested_in_var_data() -> TestResult {
    let catalogue = catalogue()?;
    let book = common::l2_book_sample()?.bytes;
    let mut bytes = common::app_message_sample(&book)?.bytes;
    bytes.extend_from_slice(&car_sample()?.bytes);
    let reading = Inspector::new(&catalogue)
        .with_framing(ergo_sbe_inspect::Framing::Single)
        .inspect(&bytes);
    let asked = std::cell::RefCell::new(Vec::new());
    // Text for every value, as an interpreter gives; a composite, group or
    // var data keeps its own output, so what is inside it is asked for.
    let hook = |path: &str, field: &ergo_sbe_inspect::Field<'_>| {
        use ergo_sbe_inspect::Value;
        if matches!(
            field.value,
            Value::Composite(_) | Value::Group(_) | Value::Data(_)
        ) {
            return None;
        }
        asked.borrow_mut().push(path.to_string());
        Some(format!("<{path}>"))
    };
    let line = reading.compact_with(&hook).to_string();
    assert!(
        line.contains("exchangeTimestamp: <payload/exchangeTimestamp>"),
        "{line}"
    );
    assert!(line.contains("serialNumber: <+/serialNumber>"), "{line}");
    let compact_paths = asked.take();
    let mut seen = std::collections::BTreeSet::new();
    assert!(
        compact_paths.iter().all(|p| seen.insert(p.clone())),
        "a path is asked for twice: {compact_paths:?}"
    );
    let text = reading.pretty_with(&hook).to_string();
    assert!(
        text.contains("exchangeTimestamp: <payload/exchangeTimestamp>\n"),
        "{text}"
    );
    assert!(
        text.contains("mantissa: <payload/bids[0].price.mantissa>\n"),
        "{text}"
    );
    assert!(text.contains("serialNumber: <+/serialNumber>\n"), "{text}");
    Ok(())
}

/// A field's foreign-namespace attributes are kept, by their local name,
/// whatever the prefix; the code generator and the XSD check accept them.
#[test]
fn a_fields_foreign_attributes_are_kept() -> TestResult {
    let xml = common::tiny_schema(
        "attrs",
        61,
        r#"<message name="Quote" id="1">
    <field name="px" id="1" type="int64" q:exponent="pxExp" xmlns:q="urn:example:quote"/>
    <field name="pxExp" id="2" type="int8"/>
  </message>"#,
    );
    ergo_sbe::validate_against_sbe_xsd(&xml)?;
    ergo_sbe::generate(
        ergo_sbe::SchemaSource::xml(&xml),
        ergo_sbe::GenerationConfig::new("attrs"),
    )?;
    let catalogue = ergo_sbe_inspect::Catalogue::builder()
        .xml("attrs", &xml)?
        .build()?;
    let mut bytes = common::header(9, 1, 61, 0);
    bytes.extend_from_slice(&12_345i64.to_le_bytes());
    bytes.push((-2i8).cast_unsigned());
    let reading = Inspector::new(&catalogue)
        .with_framing(ergo_sbe_inspect::Framing::Single)
        .inspect(&bytes);
    let ergo_sbe_inspect::Reading::Message(m) = reading else {
        return Err(format!("not a message: {reading:?}").into());
    };
    let px = m.fields.iter().find(|f| f.name == "px").ok_or("no px")?;
    let attrs: Vec<(&str, &str)> = px
        .schema
        .attributes
        .iter()
        .map(|a| (a.local_name.as_str(), a.value.as_str()))
        .collect();
    assert_eq!(attrs, [("exponent", "pxExp")]);
    assert_eq!(
        px.schema.attributes[0].namespace.as_deref(),
        Some("urn:example:quote")
    );
    // Reading a field does not copy its attributes.
    let again = Inspector::new(&catalogue)
        .with_framing(ergo_sbe_inspect::Framing::Single)
        .inspect(&bytes);
    let ergo_sbe_inspect::Reading::Message(again) = again else {
        return Err(format!("not a message: {again:?}").into());
    };
    let same = again
        .fields
        .iter()
        .find(|f| f.name == "px")
        .ok_or("no px")?;
    assert!(std::sync::Arc::ptr_eq(
        &px.schema.attributes,
        &same.schema.attributes
    ));
    Ok(())
}

#[test]
fn json_is_one_valid_object_per_record_line() -> TestResult {
    let catalogue = catalogue()?;
    let mut bytes = car_sample()?.bytes;
    bytes.extend_from_slice(&order_sample(Some(5))?.bytes);
    let text = Inspector::new(&catalogue)
        .inspect(&bytes)
        .json()
        .to_string();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    let car: serde_json::Value = serde_json::from_str(lines[0])?;
    assert_eq!(car["class"], "Exact");
    assert_eq!(car["message"], "Car");
    assert_eq!(car["schema"]["id"], 1);
    assert_eq!(car["fields"]["serialNumber"], 1234);
    assert_eq!(car["fields"]["vehicleCode"], "ABCDEF");
    assert_eq!(car["fields"]["fuelFigures"][1]["mpg"], 25.0);
    assert_eq!(car["fields"]["engine"]["maxRpm"], 9000);
    let order: serde_json::Value = serde_json::from_str(lines[1])?;
    assert_eq!(order["fields"]["qty"], 5);
    assert_eq!(order["fields"]["blob"], "0xff007f");
    assert_eq!(order["fields"]["side"], "Sell");
    Ok(())
}

#[test]
fn control_characters_in_payload_text_are_escaped() -> TestResult {
    let catalogue = catalogue()?;
    let mut bytes = order_sample(None)?.bytes;
    // The `text` var data (UTF-8) holds "héllo"; overwrite `h` with ESC.
    let at = bytes
        .windows(2)
        .position(|w| w == [b'h', 0xC3])
        .ok_or("text not found")?;
    bytes[at] = 0x1b;
    let reading = Inspector::new(&catalogue).inspect(&bytes);
    for out in [
        reading.compact().to_string(),
        reading.pretty().to_string(),
        reading.json().to_string(),
    ] {
        assert!(!out.contains('\u{1b}'), "{out:?}");
        assert!(out.contains("1b"), "{out:?}");
    }
    Ok(())
}
