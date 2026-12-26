//! The built-in application types (`bool`, `rust_decimal::Decimal`,
//! `jiff::Timestamp`): which enums are booleans, and what happens to a field a
//! built-in type cannot serve.

#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]
#![allow(unused)]

mod common;
use common::{
    compile_and_run, compile_and_run_modules, compile_and_run_modules_with_deps,
    compile_and_run_with_deps,
};
use ergo_sbe::{
    ConversionSelector, DomainVarData, GenerationConfig, Generator, Schema, SchemaSource, parse,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn schema(id: u16, types: &str, message: &str) -> Result<Schema, Box<dyn std::error::Error>> {
    let xml = format!(
        r#"<messageSchema package="p{id}" id="{id}" version="0" byteOrder="littleEndian">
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
            {types}
          </types>
          {message}
        </messageSchema>"#
    );
    Ok(Schema::from_ir(parse(SchemaSource::xml(&xml))?))
}

fn generate(
    schema: &Schema,
    config: GenerationConfig,
) -> Result<String, Box<dyn std::error::Error>> {
    let set = Generator::new(config).generate(schema)?;
    Ok(set.modules().next().ok_or("no module")?.source.clone())
}

/// A boolean known only by its yes/no value pair has the same `_bool` accessors
/// on a message and in a group, to read and to write.
#[test]
fn a_yes_no_enum_has_bool_accessors_everywhere() -> TestResult {
    let schema = schema(
        1,
        r#"<enum name="boolEnum" encodingType="uint8">
             <validValue name="False">0</validValue>
             <validValue name="True">1</validValue>
           </enum>
           <enum name="Asked" encodingType="char">
             <validValue name="No">0</validValue>
             <validValue name="Yes">1</validValue>
           </enum>"#,
        r#"<message name="Trade" id="1">
             <field name="live" id="1" type="boolEnum"/>
             <field name="asked" id="2" type="Asked"/>
             <group name="fills" id="3" dimensionType="groupSizeEncoding">
               <field name="maker" id="4" type="boolEnum"/>
               <field name="asked" id="5" type="Asked"/>
             </group>
           </message>"#,
    )?;
    let src = generate(&schema, GenerationConfig::new("yes_no"))?;
    compile_and_run(
        "yes_no_everywhere",
        &src,
        r#"
        let mut buf = [0u8; 64];
        let mut enc = TradeEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&TradeFixedFields {
            live: BoolEnum::False,
            asked: Asked::Yes,
        });
        enc.live_bool(true).asked_bool(false);
        let len = enc
            .fills(2, |g| {
                g.add(|e| { e.maker_bool(true).asked_bool(true); Ok(()) })?;
                g.add(|e| { e.maker_bool(false).asked_bool(false); Ok(()) })
            })?
            .encoded_length_with_header();
        assert_eq!(&buf[8..len], [1, b'0', 2, 0, 2, 0, 1, b'1', 0, b'0']);
        let dec = TradeDecoder::try_decode(&buf[..len], 0)?;
        assert_eq!((dec.live_bool()?, dec.asked_bool()?), (true, false));
        let mut fills = Vec::new();
        for fill in dec.fills()? {
            fills.push((fill.maker_bool()?, fill.asked_bool()?));
        }
        assert_eq!(fills, [(true, true), (false, false)]);
        "#,
    );
    Ok(())
}

/// A declared boolean that is not written as 0 and 1 has no `bool` accessors: it
/// is read as the enum, in a DTO too, and the codec compiles.
#[test]
fn a_boolean_that_is_not_zero_and_one_stays_an_enum() -> TestResult {
    let schema = schema(
        1,
        r#"<enum name="BooleanType" encodingType="char">
             <validValue name="No">N</validValue>
             <validValue name="Yes">Y</validValue>
           </enum>
           <enum name="Flag" encodingType="uint8" semanticType="Boolean">
             <validValue name="Yes">1</validValue>
             <validValue name="No">2</validValue>
           </enum>"#,
        r#"<message name="Order" id="1">
             <field name="postOnly" id="1" type="BooleanType"/>
             <group name="legs" id="2" dimensionType="groupSizeEncoding">
               <field name="short" id="3" type="Flag"/>
             </group>
           </message>"#,
    )?;
    let src = generate(
        &schema,
        GenerationConfig::new("letters")
            .with_domain_objects(DomainVarData::Bytes)
            .with_bool_domain_type(true),
    )?;
    compile_and_run(
        "boolean_letters",
        &src,
        r#"
        let dto = OrderDomain {
            post_only: BooleanType::Yes,
            legs: vec![OrderLegsEntryDomain { short: Flag::No }],
        };
        let mut buf = [0u8; 64];
        let len = dto.encode(&mut buf)?;
        assert_eq!(&buf[8..len], [b'Y', 1, 0, 1, 0, 2]);
        assert_eq!(OrderDomain::try_from_slice_with_header(&buf[..len], 0)?, dto);
        "#,
    );
    Ok(())
}

/// `Yes` = 0 and `No` = 1 would read every value wrong as a `bool`, so neither a
/// yes/no enum nor a declared boolean written so gets one, and a mapping to
/// `bool` is refused.
#[test]
fn a_yes_that_is_zero_is_never_a_bool() -> TestResult {
    let schema = schema(
        1,
        r#"<enum name="Asked" encodingType="uint8">
             <validValue name="Yes">0</validValue>
             <validValue name="No">1</validValue>
           </enum>
           <enum name="BooleanType" encodingType="uint8">
             <validValue name="True">0</validValue>
             <validValue name="False">1</validValue>
           </enum>"#,
        r#"<message name="Order" id="1">
             <field name="asked" id="1" type="Asked"/>
             <field name="live" id="2" type="BooleanType"/>
           </message>"#,
    )?;
    let config = || GenerationConfig::new("m").with_domain_objects(DomainVarData::Bytes);
    let src = generate(&schema, config().with_bool_domain_type(true))?;
    for accessor in ["as_bool", "asked_bool", "live_bool"] {
        assert!(!src.contains(accessor), "generated `{accessor}`");
    }
    compile_and_run(
        "yes_is_zero",
        &src,
        r#"
        let dto = OrderDomain { asked: Asked::Yes, live: BooleanType::True };
        let mut buf = [0u8; 16];
        let len = dto.encode(&mut buf)?;
        assert_eq!(&buf[8..len], [0, 0]);
        assert_eq!(OrderDomain::try_from_slice_with_header(&buf[..len], 0)?, dto);
        "#,
    );
    for (name, field) in [("Asked", "Order.asked"), ("BooleanType", "Order.live")] {
        let mapped = config().with_domain_type(ConversionSelector::named_type(name), "bool");
        let error = match generate(&schema, mapped) {
            Err(error) => error.to_string(),
            Ok(_) => return Err(format!("`{name}` was mapped to `bool`").into()),
        };
        for part in [field, name, "`with_manual_domain_type("] {
            assert!(error.contains(part), "`{part}` missing from: {error}");
        }
    }
    Ok(())
}

/// `with_domain_type` to a built-in type asks for its built-in conversion. Where
/// that type has none for the field, generation says so and what to do; it never
/// writes a codec that does not compile. The way out it names generates.
#[test]
fn a_field_a_built_in_type_cannot_serve_is_a_generation_error() -> TestResult {
    let schema = schema(
        1,
        r#"<type name="Seconds" primitiveType="uint32"/>
           <enum name="Side" encodingType="uint8">
             <validValue name="Buy">0</validValue>
             <validValue name="Sell">1</validValue>
           </enum>
           <composite name="UTCTimestampNanos">
             <type name="time" primitiveType="uint64"/>
             <type name="unit" primitiveType="uint8" presence="constant">9</type>
           </composite>
           <composite name="Qty">
             <type name="mantissa" primitiveType="int32"/>
             <type name="exponent" primitiveType="int8" presence="constant">0</type>
           </composite>"#,
        r#"<message name="Order" id="1">
             <field name="at" id="1" type="UTCTimestampNanos" semanticType="UTCTimestamp"/>
             <field name="expires" id="2" type="Seconds" semanticType="UTCTimestamp"
                    timeUnit="second"/>
             <field name="side" id="3" type="Side"/>
             <group name="legs" id="4" dimensionType="groupSizeEncoding">
               <field name="at" id="5" type="uint32" semanticType="UTCTimestamp"/>
               <field name="qty" id="6" type="Qty"/>
             </group>
           </message>"#,
    )?;
    let new = || GenerationConfig::new("m");
    let path = ConversionSelector::field_path;
    let name = ConversionSelector::named_type;
    let tag = || ConversionSelector::semantic_type("UTCTimestamp");
    let (jiff, decimal) = ("jiff::Timestamp", "rust_decimal::Decimal");
    let mut accepted = Vec::new();
    for (selector, rust_type, field, wire) in [
        (tag(), jiff, "Order.at", "UTCTimestampNanos"),
        (
            name("UTCTimestampNanos"),
            jiff,
            "Order.at",
            "UTCTimestampNanos",
        ),
        (name("Seconds"), jiff, "Order.expires", "u32"),
        (path("Order.legs.at"), jiff, "Order.legs.at", "u32"),
        (name("Side"), "bool", "Order.side", "Side"),
        (name("Qty"), decimal, "Order.legs.qty", "Qty"),
    ] {
        let Err(error) = generate(&schema, new().with_domain_type(selector.clone(), rust_type))
        else {
            accepted.push(field);
            continue;
        };
        let error = error.to_string();
        let advice = format!(r#"`with_manual_domain_type(field_path("{field}"), "{rust_type}")`"#);
        for part in [
            field,
            wire,
            rust_type,
            &advice,
            "in place of this",
            "a type of your own",
        ] {
            assert!(error.contains(part), "`{part}` missing from: {error}");
        }
        let followed = new().with_manual_domain_type(path(field), rust_type);
        generate(&schema, followed).map_err(|e| format!("following `{advice}`: {e}"))?;
    }
    assert!(accepted.is_empty(), "no conversion exists for {accepted:?}");
    Ok(())
}

/// With several schemas, each module holds the conversions of the types it
/// defines, whether or not the schemas share a module.
#[test]
fn each_module_converts_the_types_it_defines() -> TestResult {
    let one = |id, enum_name: &str, message: &str| {
        schema(
            id,
            &format!(
                r#"<enum name="{enum_name}" encodingType="uint8">
                     <validValue name="False">0</validValue>
                     <validValue name="True">1</validValue>
                   </enum>"#
            ),
            &format!(
                r#"<message name="{message}" id="{id}">
                     <field name="on" id="1" type="{enum_name}"/>
                   </message>"#
            ),
        )
    };
    let (first, second) = (one(1, "FirstFlag", "Ping")?, one(2, "SecondFlag", "Pong")?);
    let config = || GenerationConfig::new("first").with_bool_domain_type(true);
    for (test, config) in [
        ("bool_two_modules", config()),
        ("bool_shared_module", config().with_shared_module("first")),
    ] {
        let set =
            Generator::new(config).generate_multi(&[(&first, "first"), (&second, "second")])?;
        let modules: Vec<_> = set.modules().collect();
        compile_and_run_modules(
            test,
            &[
                ("first", &modules[0].source),
                ("second", &modules[1].source),
            ],
            r#"
            let mut buf = [0u8; 16];
            let mut ping = first::PingEncoder::wrap_and_apply_header(&mut buf, 0)
                .fixed(&first::PingFixedFields { on: first::FirstFlag::False });
            ping.on(true)?;
            assert!(first::PingDecoder::try_decode(&buf, 0)?.on()?);
            let mut pong = second::PongEncoder::wrap_and_apply_header(&mut buf, 0)
                .fixed(&second::PongFixedFields { on: second::SecondFlag::False });
            pong.on(true)?;
            assert!(second::PongDecoder::try_decode(&buf, 0)?.on()?);
            "#,
        );
    }
    Ok(())
}

/// `On` and `Off` are a yes/no pair too, so a declared boolean with `On` = 0 is
/// not read backwards, and one with `On` = 1 is a boolean.
#[test]
fn an_on_that_is_zero_is_never_a_bool() -> TestResult {
    let schema = schema(
        1,
        r#"<enum name="BooleanType" encodingType="char">
             <validValue name="On">0</validValue>
             <validValue name="Off">1</validValue>
           </enum>
           <enum name="Lamp" encodingType="uint8">
             <validValue name="OFF">0</validValue>
             <validValue name="ON">1</validValue>
           </enum>"#,
        r#"<message name="Order" id="1">
             <field name="live" id="1" type="BooleanType"/>
             <field name="lamp" id="2" type="Lamp"/>
           </message>"#,
    )?;
    let src = generate(
        &schema,
        GenerationConfig::new("m").with_domain_objects(DomainVarData::Bytes),
    )?;
    assert!(!src.contains("live_bool"), "`On` = 0 is read as false");
    compile_and_run(
        "on_is_zero",
        &src,
        r#"
        let dto = OrderDomain { live: BooleanType::On, lamp: Lamp::ON };
        let mut buf = [0u8; 16];
        let len = dto.encode(&mut buf)?;
        assert_eq!(&buf[8..len], [b'0', 1]);
        let dec = OrderDecoder::try_decode(&buf[..len], 0)?;
        assert!(dec.lamp_bool()?);
        assert_eq!(OrderDomain::try_from_decoder(dec)?, dto);
        "#,
    );
    Ok(())
}

/// A declared boolean with a third value keeps it: the DTO field and the field
/// `with_bool_domain_type` leaves are the enum. `x_bool()` still reads the two.
#[test]
fn a_boolean_with_a_third_value_keeps_it() -> TestResult {
    let schema = schema(
        1,
        r#"<enum name="BooleanType" encodingType="uint8">
             <validValue name="No">0</validValue>
             <validValue name="Yes">1</validValue>
             <validValue name="Unknown">2</validValue>
           </enum>"#,
        r#"<message name="Order" id="1">
             <field name="live" id="1" type="BooleanType"/>
             <group name="legs" id="2" dimensionType="groupSizeEncoding">
               <field name="short" id="3" type="BooleanType"/>
             </group>
           </message>"#,
    )?;
    for (module, auto) in [("third_value", false), ("third_value_auto", true)] {
        let config = GenerationConfig::new(module)
            .with_domain_objects(DomainVarData::Bytes)
            .with_bool_domain_type(auto);
        compile_and_run(
            module,
            &generate(&schema, config)?,
            r#"
            let dto = OrderDomain {
                live: BooleanType::Unknown,
                legs: vec![OrderLegsEntryDomain { short: BooleanType::Unknown }],
            };
            let mut buf = [0u8; 32];
            let len = dto.encode(&mut buf)?;
            assert_eq!(&buf[8..len], [2, 1, 0, 1, 0, 2]);
            assert_eq!(OrderDomain::try_from_slice_with_header(&buf[..len], 0)?, dto);
            let dec = OrderDecoder::try_decode(&buf[..len], 0)?;
            assert_eq!(dec.live(), BooleanType::Unknown);
            assert!(dec.live_bool().is_err());
            buf[8] = 1;
            assert!(OrderDecoder::try_decode(&buf[..len], 0)?.live_bool()?);
            "#,
        );
    }
    Ok(())
}

/// Two schemas may declare one enum name with different values. Each is decided
/// by its own declaration, with and without a shared module.
#[test]
fn each_schema_decides_its_own_booleans() -> TestResult {
    let one = |id, no: u8, yes: u8| {
        schema(
            id,
            &format!(
                r#"<enum name="Flag" encodingType="uint8">
                     <validValue name="No">{no}</validValue>
                     <validValue name="Yes">{yes}</validValue>
                   </enum>"#
            ),
            &format!(
                r#"<message name="Msg{id}" id="{id}">
                     <field name="flag" id="1" type="Flag"/>
                   </message>"#
            ),
        )
    };
    let common = schema(
        3,
        "",
        r#"<message name="Ping" id="3"><field name="seq" id="1" type="uint8"/></message>"#,
    )?;
    let (straight, swapped) = (one(1, 0, 1)?, one(2, 1, 0)?);
    let config = || GenerationConfig::new("common");
    for (test, config) in [
        ("flag_apart", config()),
        ("flag_shared", config().with_shared_module("common")),
    ] {
        let schemas = [
            (&common, "common"),
            (&swapped, "swapped"),
            (&straight, "straight"),
        ];
        let set =
            Generator::new(config.clone().with_bool_domain_type(true)).generate_multi(&schemas)?;
        let modules: Vec<_> = set.modules().collect();
        compile_and_run_modules(
            test,
            &[
                ("common", &modules[0].source),
                ("swapped", &modules[1].source),
                ("straight", &modules[2].source),
            ],
            r#"
            let mut buf = [0u8; 16];
            let mut enc = straight::Msg1Encoder::wrap_and_apply_header(&mut buf, 0)
                .fixed(&straight::Msg1FixedFields { flag: straight::Flag::No });
            enc.flag(true)?;
            assert!(straight::Msg1Decoder::try_decode(&buf, 0)?.flag()?);
            let _ = swapped::Msg2Encoder::wrap_and_apply_header(&mut buf, 0)
                .fixed(&swapped::Msg2FixedFields { flag: swapped::Flag::Yes });
            assert_eq!(buf[8], 0);
            assert_eq!(swapped::Msg2Decoder::try_decode(&buf, 0)?.flag(), swapped::Flag::Yes);
            "#,
        );
        let mapped = config.with_domain_type(ConversionSelector::named_type("Flag"), "bool");
        let error = match Generator::new(mapped).generate_multi(&schemas) {
            Err(error) => error.to_string(),
            Ok(_) => return Err(format!("{test}: `Yes` = 0 was mapped to `bool`").into()),
        };
        assert!(error.contains("`Msg2.flag`"), "{error}");
    }
    Ok(())
}

/// Two schemas that share a module may each declare a `Price` of their own. Each
/// conversion builds the composite of its own schema.
#[test]
fn each_schema_converts_its_own_decimal() -> TestResult {
    let one = |id, exponent: &str| {
        schema(
            id,
            &format!(
                r#"<composite name="Price">
                     <type name="mantissa" primitiveType="int64"/>
                     <type name="exponent" primitiveType="int8"{exponent}
                   </composite>"#
            ),
            &format!(
                r#"<message name="Msg{id}" id="{id}">
                     <field name="price" id="1" type="Price"/>
                   </message>"#
            ),
        )
    };
    let common = schema(
        3,
        "",
        r#"<message name="Ping" id="3"><field name="seq" id="1" type="uint8"/></message>"#,
    )?;
    let (floating, fixed) = (one(1, "/>")?, one(2, r#" presence="constant">-2</type>"#)?);
    let config = GenerationConfig::new("common")
        .with_shared_module("common")
        .with_domain_type(
            ConversionSelector::named_type("Price"),
            "rust_decimal::Decimal",
        );
    let set = Generator::new(config).generate_multi(&[
        (&common, "common"),
        (&floating, "floating"),
        (&fixed, "fixed"),
    ])?;
    let modules: Vec<_> = set.modules().collect();
    compile_and_run_modules_with_deps(
        "decimal_two_shapes",
        &[
            ("common", &modules[0].source),
            ("floating", &modules[1].source),
            ("fixed", &modules[2].source),
        ],
        r#"
        let price = rust_decimal::Decimal::new(125, 1);
        let mut buf = [0u8; 32];
        let mut enc = floating::Msg1Encoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&floating::Msg1FixedFields { price: floating::Price::new(0, 0) });
        enc.price(price)?;
        assert_eq!(&buf[8..17], [125, 0, 0, 0, 0, 0, 0, 0, 0xff]);
        assert_eq!(floating::Msg1Decoder::try_decode(&buf, 0)?.price()?, price);
        let mut enc = fixed::Msg2Encoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&fixed::Msg2FixedFields { price: fixed::Price::new(0) });
        enc.price(price)?;
        assert_eq!(&buf[8..16], 1250i64.to_le_bytes());
        assert_eq!(fixed::Msg2Decoder::try_decode(&buf, 0)?.price()?, price);
        "#,
        "rust_decimal = \"1\"\n",
    );
    Ok(())
}

/// A constant exponent is not on the wire, so any integer type that fits an
/// `i32` can hold it.
#[test]
fn a_constant_exponent_may_be_wider_than_int8() -> TestResult {
    let schema = schema(
        1,
        r#"<composite name="Price">
             <type name="mantissa" primitiveType="int64"/>
             <type name="exponent" primitiveType="int16" presence="constant">-2</type>
           </composite>"#,
        r#"<message name="Order" id="1"><field name="price" id="1" type="Price"/></message>"#,
    )?;
    let config = GenerationConfig::new("m").with_domain_type(
        ConversionSelector::named_type("Price"),
        "rust_decimal::Decimal",
    );
    compile_and_run_with_deps(
        "wide_exponent",
        &generate(&schema, config)?,
        r#"
        let price = rust_decimal::Decimal::new(125, 1);
        let mut buf = [0u8; 16];
        let mut enc = OrderEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&OrderFixedFields { price: Price::new(0) });
        enc.price(price)?;
        assert_eq!(&buf[8..16], 1250i64.to_le_bytes());
        assert_eq!(OrderDecoder::try_decode(&buf, 0)?.price()?, price);
        "#,
        "rust_decimal = \"1\"\n",
    );
    Ok(())
}

/// An exponent or a value that `rust_decimal` cannot hold is an error, never a
/// panic: a sender may write any byte.
#[test]
fn a_decimal_out_of_range_is_an_error() -> TestResult {
    let schema = schema(
        1,
        r#"<composite name="Price">
             <type name="mantissa" primitiveType="int64"/>
             <type name="exponent" primitiveType="int8"/>
           </composite>"#,
        r#"<message name="Order" id="1">
             <field name="price" id="1" type="Price"/>
             <group name="legs" id="2" dimensionType="groupSizeEncoding">
               <field name="price" id="3" type="Price"/>
             </group>
           </message>"#,
    )?;
    let config = GenerationConfig::new("m")
        .with_domain_objects(DomainVarData::Bytes)
        .with_domain_type(
            ConversionSelector::named_type("Price"),
            "rust_decimal::Decimal",
        );
    compile_and_run_with_deps(
        "decimal_out_of_range",
        &generate(&schema, config)?,
        r#"
        let frame = |mantissa: i64, exponent: i8| {
            let mut buf = vec![9u8, 0, 1, 0, 1, 0, 0, 0];
            for tail in [&[9u8, 0, 1, 0][..], &[]] {
                buf.extend(mantissa.to_le_bytes());
                buf.extend(exponent.to_le_bytes());
                buf.extend(tail);
            }
            buf
        };
        for (mantissa, exponent) in [(1, -128), (0, -29), (1, 29), (i64::MAX, 12), (1, 127)] {
            let buf = frame(mantissa, exponent);
            let dec = OrderDecoder::try_decode(&buf, 0)?;
            assert!(dec.price().is_err(), "{mantissa}e{exponent}");
            let leg = dec.legs()?.next().ok_or("no leg")?;
            assert!(leg.price().is_err(), "{mantissa}e{exponent} in a group");
            assert!(OrderDomain::try_from_slice_with_header(&buf, 0).is_err());
        }
        for (mantissa, exponent, text) in [
            (1, -28, "0.0000000000000000000000000001"),
            (-5, -2, "-0.05"),
            (7, 28, "70000000000000000000000000000"),
            (i64::MAX, 9, "9223372036854775807000000000"),
        ] {
            let price = OrderDecoder::try_decode(&frame(mantissa, exponent), 0)?.price()?;
            assert_eq!(price.to_string(), text);
        }
        "#,
        "rust_decimal = \"1\"\n",
    );
    Ok(())
}

/// The `bool` accessors of a yes/no enum are a convenience: where the schema has
/// a field of that name, the field keeps it.
#[test]
fn a_bool_accessor_yields_to_a_field_of_its_name() -> TestResult {
    let fields = r#"<field name="active" id="1" type="Flag"/>
                    <field name="activeBool" id="2" type="uint8"/>
                    <field name="live" id="3" type="Flag"/>"#;
    let schema = schema(
        1,
        r#"<enum name="Flag" encodingType="uint8">
             <validValue name="No">0</validValue>
             <validValue name="Yes">1</validValue>
           </enum>"#,
        &format!(
            r#"<message name="Order" id="1">
                 {fields}
                 <group name="legs" id="4" dimensionType="groupSizeEncoding">{fields}</group>
               </message>"#
        ),
    )?;
    compile_and_run(
        "bool_accessor_yields",
        &generate(&schema, GenerationConfig::new("m"))?,
        r#"
        let mut buf = [0u8; 32];
        let mut enc = OrderEncoder::wrap_and_apply_header(&mut buf, 0).fixed(&OrderFixedFields {
            active: Flag::Yes, active_bool: 7, live: Flag::No,
        });
        enc.active_bool(9).live_bool(true);
        let len = enc
            .legs(1, |g| g.add(|e| {
                e.active(Flag::Yes).active_bool(8).live_bool(true);
                Ok(())
            }))?
            .encoded_length_with_header();
        assert_eq!(&buf[8..len], [1, 9, 1, 3, 0, 1, 0, 1, 8, 1]);
        let dec = OrderDecoder::try_decode(&buf[..len], 0)?;
        assert_eq!((dec.active_bool(), dec.live_bool()?), (9, true));
        let leg = dec.legs()?.next().ok_or("no leg")?;
        assert_eq!((leg.active_bool(), leg.live_bool()?), (8, true));
        "#,
    );
    Ok(())
}
