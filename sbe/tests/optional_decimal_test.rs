//! Prices as `rust_decimal::Decimal` in a real message: a built-in setter with
//! `?` in encode code, a price that can be absent as an `Option`, and the reason
//! a DTO gives when it refuses one.

#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]
#![allow(unused)]

mod common;
use common::compile_and_run_with_deps;
use ergo_sbe::{
    ConversionSelector, DomainVarData, EnumMapping, GenerateError, GenerationConfig, Generator,
    Schema, SchemaSource, parse,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DEPS: &str = "rust_decimal = \"1\"\n";
const DECIMAL: &str = "rust_decimal::Decimal";
const OPTION: &str = "Option<rust_decimal::Decimal>";

const XML: &str = r#"<messageSchema package="p" id="1" version="2" byteOrder="littleEndian">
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
    <composite name="PriceNull">
      <type name="mantissa" primitiveType="int64" presence="optional"/>
      <type name="exponent" primitiveType="int8"/>
    </composite>
    <composite name="PriceNull9">
      <type name="mantissa" primitiveType="int64" presence="optional" nullValue="9223372036854775807"/>
      <type name="exponent" primitiveType="int8" presence="constant">-9</type>
    </composite>
    <enum name="Side" encodingType="uint8">
      <validValue name="Buy">1</validValue>
      <validValue name="Sell">2</validValue>
    </enum>
  </types>
  <message name="Order" id="1">
    <field name="price" id="1" type="Decimal"/>
    <field name="stop" id="2" type="PriceNull" presence="optional"/>
    <field name="limit" id="3" type="PriceNull9" presence="optional"/>
    <field name="side" id="4" type="Side"/>
    <field name="late" id="8" type="PriceNull" presence="optional" sinceVersion="2"/>
    <group name="legs" id="5">
      <field name="price" id="6" type="Decimal"/>
      <field name="stop" id="7" type="PriceNull" presence="optional"/>
    </group>
  </message>
</messageSchema>"#;

fn generate(config: GenerationConfig) -> Result<String, GenerateError> {
    generate_from(XML, config)
}

fn generate_from(xml: &str, config: GenerationConfig) -> Result<String, GenerateError> {
    let schema = Schema::from_ir(parse(SchemaSource::xml(xml)).expect("schema parses"));
    let set = Generator::new(config).generate(&schema)?;
    Ok(set.modules().next().expect("one module").source.clone())
}

fn map(config: GenerationConfig, types: &[(&str, &str)]) -> GenerationConfig {
    types.iter().fold(config, |config, (name, path)| {
        config.with_domain_type(ConversionSelector::named_type(*name), *path)
    })
}

/// `?` works on a built-in setter, on a message and in a group, in a function
/// that returns `EncodeError`, and the error still says why.
#[test]
fn a_built_in_setter_works_with_the_question_mark() -> TestResult {
    let src = generate(map(
        GenerationConfig::new("question_mark"),
        &[("Decimal", DECIMAL)],
    ))?;
    compile_and_run_with_deps(
        "question_mark",
        &src,
        r#"
        use rust_decimal::Decimal as Rd;
        fn write(buf: &mut [u8], price: Rd, leg: Rd) -> Result<usize, sbe_rt::EncodeError> {
            let mut order = OrderEncoder::try_wrap_and_apply_header(buf, 0)?.fixed(&OrderFixedFields {
                price: Decimal::new(0, 0),
                stop: None,
                limit: None,
                side: Side::Buy,
                late: None,
            });
            order.price(price)?;
            let order = order.legs(1, |legs| legs.add(|e| { e.price(leg)?; Ok(()) }))?;
            Ok(order.encoded_length_with_header())
        }
        let mut buf = [0u8; 128];
        let (price, leg) = (Rd::new(12345, 2), Rd::new(5, 1));
        let len = write(&mut buf, price, leg)?;
        let order = OrderDecoder::try_decode(&buf[..len], 0)?;
        assert_eq!(order.price()?, price);
        assert_eq!(order.legs()?.next().ok_or("no leg")?.price()?, leg);

        let refused = Err(sbe_rt::EncodeError::Conversion {
            at: None,
            error: sbe_rt::ConversionError::Reason("Decimal mantissa overflow i64"),
        });
        assert_eq!(write(&mut buf, Rd::MAX, leg), refused);
        assert_eq!(write(&mut buf, price, Rd::MAX), refused);
        "#,
        DEPS,
    );
    Ok(())
}

/// `Option<rust_decimal::Decimal>` is built in for a composite with an optional
/// mantissa: `None` is the null the plain codec writes, everywhere.
#[test]
fn an_optional_price_is_an_option_of_a_decimal() -> TestResult {
    let config = GenerationConfig::new("optional_price").with_domain_objects(DomainVarData::Bytes);
    let mapped = [
        ("Decimal", DECIMAL),
        ("PriceNull", OPTION),
        ("PriceNull9", OPTION),
    ];
    let src = generate(map(config, &mapped))?;
    compile_and_run_with_deps(
        "optional_price",
        &src,
        r#"
        use rust_decimal::Decimal as Rd;
        let fixed = OrderFixedFields {
            price: Decimal::new(5, 0), stop: None, limit: None, side: Side::Sell, late: None,
        };
        // The null image of `fixed()`, over a buffer with old bytes in it.
        let mut nulls = [0xAAu8; 128];
        let len = OrderEncoder::try_wrap_and_apply_header(&mut nulls, 0)?
            .fixed(&fixed)
            .legs(1, |g| g.add(|e| { e.price(Rd::new(7, 0))?; Ok(()) }))?
            .encoded_length_with_header();
        let order = OrderDecoder::try_decode(&nulls[..len], 0)?;
        let stop: Option<Rd> = order.stop()?;
        assert_eq!((stop, order.limit()?), (None, None));
        // The outer `Option` is for a message from before the field.
        assert_eq!(order.late()?, Some(None));

        let absent = OrderDomain {
            price: Rd::new(5, 0),
            stop: None,
            limit: None,
            side: Side::Sell,
            late: Some(None),
            legs: vec![OrderLegsEntryDomain { price: Rd::new(7, 0), stop: None }],
        };
        assert_eq!(OrderDomain::try_from_decoder(order)?, absent);
        let mut buf = [0x55u8; 128];
        assert_eq!(absent.encode(&mut buf[..len])?, len);
        assert_eq!(buf[..len], nulls[..len]);

        let present = OrderDomain {
            stop: Some(Rd::new(125, 1)),
            limit: Some(Rd::new(99, 0)),
            legs: vec![OrderLegsEntryDomain { price: Rd::new(7, 0), stop: Some(Rd::new(3, 2)) }],
            ..absent.clone()
        };
        present.encode(&mut buf[..len])?;
        assert_eq!(OrderDomain::try_from_slice_with_header(&buf[..len], 0)?, present);

        // The setters take the `Option` too.
        let mut order = OrderEncoder::try_wrap_and_apply_header(&mut buf, 0)?.fixed(&fixed);
        order.stop(Some(Rd::new(125, 1)))?.limit(None)?;
        let order = OrderDecoder::try_decode(&buf[..len], 0)?;
        assert_eq!((order.stop()?, order.limit()?), (Some(Rd::new(125, 1)), None));
        let mut order = OrderEncoder::try_wrap_and_apply_header(&mut buf, 0)?.fixed(&fixed);
        let refused = order.limit(Some(Rd::new(1, 10))).err();
        assert_eq!(refused, Some("Decimal has more digits than the constant exponent allows"));
        "#,
        DEPS,
    );
    Ok(())
}

/// A sender may write any exponent. One that `rust_decimal` cannot hold, which
/// has 28 decimal places and 96 bits, is an error, never a panic.
#[test]
fn a_price_from_the_wire_never_panics() -> TestResult {
    let config = GenerationConfig::new("any_exponent").with_domain_objects(DomainVarData::Bytes);
    let src = generate(map(config, &[("Decimal", DECIMAL), ("PriceNull", OPTION)]))?;
    compile_and_run_with_deps(
        "any_exponent",
        &src,
        r#"
        use rust_decimal::Decimal as Rd;
        for exponent in i8::MIN..=i8::MAX {
            for mantissa in [0, 1, -1, i64::MAX, -i64::MAX] {
                let mut buf = [0u8; 128];
                let len = OrderEncoder::try_wrap_and_apply_header(&mut buf, 0)?
                    .fixed(&OrderFixedFields {
                        price: Decimal::new(mantissa, exponent),
                        stop: Some(PriceNull::new(Some(mantissa), exponent)),
                        limit: None, side: Side::Buy, late: None,
                    })
                    .legs(0, |_| Ok(()))?
                    .encoded_length_with_header();
                let order = OrderDecoder::try_decode(&buf[..len], 0)?;
                let price = order.price();
                assert_eq!(order.stop(), price.map(Some), "{mantissa}e{exponent}");
                match exponent {
                    -28..=0 => {
                        let scale = u32::from(exponent.unsigned_abs());
                        assert_eq!(price, Ok(Rd::new(mantissa, scale)), "{mantissa}e{exponent}");
                    }
                    ..-28 => assert_eq!(price, Err("Decimal overflow"), "{mantissa}e{exponent}"),
                    // 10^29 needs 97 bits.
                    29.. if mantissa != 0 => assert!(price.is_err(), "{mantissa}e{exponent}"),
                    _ => {}
                }
                if exponent < -28 {
                    let refused = OrderDomain::try_from_decoder(order).err().ok_or("the DTO took it")?;
                    assert_eq!(refused.to_string(), "field 'price': domain conversion failed: Decimal overflow");
                }
            }
        }
        "#,
        DEPS,
    );
    Ok(())
}

/// Where the schema takes a mantissa of 0 for "no price", a price of 0 would read
/// back as absent: the setter refuses it, as a generated composite mapping does.
#[test]
fn a_price_that_is_the_null_is_refused() -> TestResult {
    let null = |value: &str| format!(r#"presence="optional" nullValue="{value}""#);
    let xml = XML
        .replace(&null("9223372036854775807"), &null("0"))
        .replace(r#"presence="optional"/>"#, &format!("{}/>", null("0")));
    for (module, path) in [("zero_is_null", OPTION), ("zero_is_null_plain", DECIMAL)] {
        let mapped = [("PriceNull", path), ("PriceNull9", path)];
        let src = generate_from(&xml, map(GenerationConfig::new(module), &mapped))?;
        let some = if path == OPTION { "Some" } else { "" };
        let code = r#"
        use rust_decimal::Decimal as Rd;
        let mut buf = [0u8; 128];
        let mut order = OrderEncoder::try_wrap_and_apply_header(&mut buf, 0)?.fixed(&OrderFixedFields {
            price: Decimal::new(5, 0), stop: None, limit: None, side: Side::Buy, late: None,
        });
        let refused = Some("the price is the null value of its mantissa");
        // The exponent is on the wire for `stop`, and constant for `limit`.
        assert_eq!(order.stop(SOME(Rd::ZERO)).err(), refused);
        assert_eq!(order.stop(SOME(Rd::new(0, 5))).err(), refused);
        assert_eq!(order.limit(SOME(Rd::ZERO)).err(), refused);
        order.stop(SOME(Rd::new(1, 2)))?.limit(SOME(Rd::new(-1, 9)))?;
        let _ = order.legs(0, |_| Ok(()))?;
        let order = OrderDecoder::try_decode(&buf, 0)?;
        assert_eq!((order.stop()?, order.limit()?), (SOME(Rd::new(1, 2)), SOME(Rd::new(-1, 9))));
        "#;
        compile_and_run_with_deps(module, &src, &code.replace("SOME", some), DEPS);
    }
    Ok(())
}

/// A leading `::` names the same crate inside the `Option` too, as it does for a
/// plain `::rust_decimal::Decimal`.
#[test]
fn an_optional_price_may_be_spelt_from_the_crate_root() -> TestResult {
    let mapped = [("PriceNull", "Option<::rust_decimal::Decimal>")];
    compile_and_run_with_deps(
        "crate_root",
        &generate(map(GenerationConfig::new("crate_root"), &mapped))?,
        r#"
        use rust_decimal::Decimal as Rd;
        let mut buf = [0u8; 128];
        let mut order = OrderEncoder::try_wrap_and_apply_header(&mut buf, 0)?.fixed(&OrderFixedFields {
            price: Decimal::new(5, 0), stop: None, limit: None, side: Side::Buy, late: None,
        });
        order.stop(Some(Rd::new(15, 1)))?;
        let _ = order.legs(0, |_| Ok(()))?;
        let order = OrderDecoder::try_decode(&buf, 0)?;
        assert_eq!((order.stop()?, order.late()?), (Some(Rd::new(15, 1)), Some(None)));
        "#,
        DEPS,
    );
    Ok(())
}

/// A field picked by its path gets the conversion too.
#[test]
fn an_optional_price_can_be_mapped_by_field() -> TestResult {
    let by_path = ConversionSelector::field_path;
    let config = GenerationConfig::new("by_field")
        .with_domain_type(by_path("Order.stop"), OPTION)
        .with_domain_type(by_path("Order.legs.stop"), OPTION);
    compile_and_run_with_deps(
        "by_field",
        &generate(config)?,
        r#"
        use rust_decimal::Decimal as Rd;
        let mut buf = [0u8; 128];
        let mut order = OrderEncoder::try_wrap_and_apply_header(&mut buf, 0)?.fixed(&OrderFixedFields {
            price: Decimal::new(5, 0), stop: None, limit: None, side: Side::Buy, late: None,
        });
        order.stop(Some(Rd::new(15, 1)))?;
        let _ = order.legs(1, |g| g.add(|e| { e.price(Decimal::new(7, 0)).stop(Some(Rd::new(3, 0)))?; Ok(()) }))?;
        let order = OrderDecoder::try_decode(&buf, 0)?;
        assert_eq!(order.stop()?, Some(Rd::new(15, 1)));
        assert_eq!(order.legs()?.next().ok_or("no leg")?.stop()?, Some(Rd::new(3, 0)));
        // `late` has the same composite and is not mapped.
        assert_eq!(order.late_value().and_then(|late| late.mantissa()), None);
        "#,
        DEPS,
    );
    Ok(())
}

/// Without an optional mantissa there is no null, so the mapping is refused with
/// what it needs.
#[test]
fn an_option_needs_a_mantissa_that_can_be_null() -> TestResult {
    let error = match generate(map(GenerationConfig::new("m"), &[("Decimal", OPTION)])) {
        Err(error) => error.to_string(),
        Ok(_) => return Err("`Decimal` has no null".into()),
    };
    for part in ["`Order.price`", OPTION, "optional `int64` mantissa"] {
        assert!(error.contains(part), "`{part}` missing from: {error}");
    }
    Ok(())
}

/// A DTO that refuses a wire value says why, as the getter does.
#[test]
fn a_dto_keeps_the_getters_reason() -> TestResult {
    let config = GenerationConfig::new("dto_reason")
        .with_domain_objects(DomainVarData::Bytes)
        .with_enum_mapping(EnumMapping::new("Side", "Way"));
    let src = generate(map(config, &[("PriceNull", DECIMAL)]))?
        + "#[derive(Debug, Clone, Copy, PartialEq)] pub enum Way { Buy, Sell }";
    compile_and_run_with_deps(
        "dto_reason",
        &src,
        r#"
        let mut write = |stop: Option<i64>, side: Side| -> Result<String, Box<dyn std::error::Error>> {
            let mut buf = [0u8; 128];
            let len = OrderEncoder::try_wrap_and_apply_header(&mut buf, 0)?
                .fixed(&OrderFixedFields {
                    price: Decimal::new(5, 0), stop: Some(PriceNull::new(stop, 0)), limit: None, side, late: None,
                })
                .legs(0, |_| Ok(()))?
                .encoded_length_with_header();
            let refused = OrderDomain::try_from_slice_with_header(&buf[..len], 0);
            Ok(refused.err().ok_or("the DTO took it")?.to_string())
        };
        assert_eq!(write(None, Side::Buy)?, "field 'stop': domain conversion failed: null Decimal mantissa");
        assert_eq!(
            write(Some(1), Side::NullVal)?,
            "field 'side': domain conversion failed: NullVal has no application value"
        );
        "#,
        DEPS,
    );
    Ok(())
}
