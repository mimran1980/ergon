//! A number array that an older message does not have reads as the null of its
//! type in each element, as sbe-tool gives it, and a DTO writes that null again.

#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]
#![allow(unused)]

mod common;
use common::compile_and_run;
use ergo_sbe::{DomainVarData, GenerationConfig, SchemaSource, generate};

const XML: &str = r#"<messageSchema package="t" id="1" version="1" byteOrder="littleEndian">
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
  <type name="Uuid" primitiveType="int64" length="2" presence="optional"/>
  <type name="Quantity128" primitiveType="uint8" length="16"/>
  <type name="Rates" primitiveType="double" length="2"/>
  <type name="Lots" primitiveType="uint16" length="2" presence="optional" nullValue="7"/>
  <type name="Code" primitiveType="char" length="3"/>
  <type name="Note" primitiveType="uint8" length="4" characterEncoding="UTF-8"/>
</types>
<message name="Order" id="1">
  <field name="id" id="1" type="uint32"/>
  <field name="uuid" id="2" type="Uuid" sinceVersion="1"/>
  <field name="quantity" id="3" type="Quantity128" sinceVersion="1"/>
  <field name="rates" id="4" type="Rates" sinceVersion="1"/>
  <field name="lots" id="5" type="Lots" sinceVersion="1"/>
  <field name="code" id="6" type="Code" sinceVersion="1"/>
  <field name="note" id="7" type="Note" sinceVersion="1"/>
  <group name="fills" id="8">
    <field name="qty" id="9" type="uint8"/>
    <field name="uuid" id="10" type="Uuid" sinceVersion="1"/>
    <field name="code" id="11" type="Code" sinceVersion="1"/>
  </group>
</message>
</messageSchema>"#;

#[test]
fn an_absent_number_array_is_null_and_stays_so_in_a_dto() -> Result<(), Box<dyn std::error::Error>>
{
    let config = GenerationConfig::new("absent_array").with_domain_objects(DomainVarData::Bytes);
    let set = generate(SchemaSource::xml(XML), config)?;
    let source = &set.modules().next().ok_or("no module")?.source;
    compile_and_run(
        "absent_array",
        source,
        r#"
        fn check(order: OrderDecoder<'_>) -> Result<(), Box<dyn std::error::Error>> {
            assert_eq!(order.id(), 5);
            assert_eq!(order.uuid(), [i64::MIN; 2]);
            assert_eq!(order.quantity(), [u8::MAX; 16]);
            assert!(order.rates().iter().all(|rate| rate.is_nan()));
            assert_eq!(order.lots(), [7, 7]);
            // Text is empty.
            assert_eq!((order.code(), order.note()), ([0; 3], [0; 4]));
            assert_eq!((order.code_as_str()?, order.note_as_str()?), ("", ""));
            for fill in order.fills()? {
                assert_eq!((fill.qty(), fill.uuid(), fill.code()), (9, [i64::MIN; 2], [0; 3]));
            }
            Ok(())
        }
        // Version 0: `id`, and one fill with its `qty`.
        let old = [4, 0, 1, 0, 1, 0, 0, 0, 5, 0, 0, 0, 1, 0, 1, 0, 9];
        check(OrderDecoder::try_decode(&old, 0)?)?;

        let dto = OrderDomain::try_from_slice_with_header(&old, 0)?;
        let mut new = vec![0u8; dto.encoded_length_with_header()?];
        dto.encode(&mut new)?;
        assert_eq!(new[6], 1, "written as version 1");
        check(OrderDecoder::try_decode(&new, 0)?)?;

        // The null `fixed()` writes for `None` reads the same.
        let mut buf = [0u8; 128];
        let len = OrderEncoder::try_wrap_and_apply_header(&mut buf, 0)?
            .fixed(&OrderFixedFields {
                id: 5, uuid: None, quantity: [1; 16], rates: [1.0; 2], lots: None,
                code: *b"abc", note: *b"note",
            })
            .fills(0, |_| Ok(()))?
            .encoded_length_with_header();
        let order = OrderDecoder::try_decode(&buf[..len], 0)?;
        assert_eq!((order.uuid(), order.lots()), ([i64::MIN; 2], [7, 7]));
        "#,
    );
    Ok(())
}

/// The getter cannot return `None`, so its documentation says what it does.
#[test]
fn the_getter_says_what_an_absent_array_is() -> Result<(), Box<dyn std::error::Error>> {
    let set = generate(SchemaSource::xml(XML), GenerationConfig::new("t"))?;
    let source = &set.modules().next().ok_or("no module")?.source;
    let says =
        "Each element is the null value of its type when the message does not have the field.";
    // `uuid`, `quantity`, `rates` and `lots`, and `uuid` of a fill: not the texts.
    assert_eq!(source.matches(says).count(), 5);
    Ok(())
}
