//! Feature integration tests: null_as_option, DomainVarData variants, jiff,
//! compact_str/smol_str/bytes edge cases.
#![allow(clippy::all, clippy::pedantic, clippy::restriction, clippy::nursery)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::error::Error;

const MSG_HEADER_XML: &str = r#"<composite name="messageHeader">
    <type name="blockLength" primitiveType="uint16"/>
    <type name="templateId" primitiveType="uint16"/>
    <type name="schemaId" primitiveType="uint16"/>
    <type name="version" primitiveType="uint16"/>
</composite>"#;

fn generate_with_config(
    config: ergo_sbe::GenerationConfig,
    types_xml: &str,
    fields: &str,
) -> Result<String, Box<dyn Error>> {
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<sbe:messageSchema xmlns:sbe="http://fixprotocol.io/2024/sbe"
    package="test_pkg" id="1" version="0" byteOrder="littleEndian">
    <types>{MSG_HEADER_XML}{types_xml}</types>
    <sbe:message name="Msg" id="1">{fields}</sbe:message>
</sbe:messageSchema>"#
    );
    let ir = ergo_sbe::parse(ergo_sbe::SchemaSource::xml(&xml))?;
    let schema = ergo_sbe::Schema::from_ir(ir);
    let modules = ergo_sbe::Generator::new(config).generate(&schema)?;
    let source = modules
        .modules()
        .next()
        .ok_or("no module generated")?
        .source
        .clone();
    Ok(source)
}

// ── Null-as-option ────────────────────────────────────────────────────────

#[test]
fn null_as_option_individual_selector() -> Result<(), Box<dyn Error>> {
    let types = r#"<enum name="Side" encodingType="uint8">
        <validValue name="Buy">1</validValue><validValue name="Sell">2</validValue>
    </enum><enum name="Type" encodingType="uint8">
        <validValue name="Market">1</validValue>
    </enum>"#;
    let fields = r#"<field name="side" id="1" type="Side" offset="0"/>
        <field name="type" id="2" type="Type" offset="1"/>"#;
    let config = ergo_sbe::GenerationConfig::new("nao_ind")
        .with_null_as_option(ergo_sbe::ConversionSelector::named_type("Side"));
    let src = generate_with_config(config.clone(), types, fields)?;
    assert!(src.contains("-> Option<Side>"), "Side must be Option");
    assert!(
        !src.contains("-> Option<Type>"),
        "Type must NOT be Option (not selected)"
    );
    Ok(())
}

#[test]
fn null_as_option_blanket_catches_all() -> Result<(), Box<dyn Error>> {
    let types = r#"<enum name="Side" encodingType="uint8">
        <validValue name="Buy">1</validValue>
    </enum><enum name="Type" encodingType="uint8">
        <validValue name="Market">1</validValue>
    </enum>"#;
    let fields = r#"<field name="side" id="1" type="Side" offset="0"/>
        <field name="type" id="2" type="Type" offset="1"/>"#;
    let config = ergo_sbe::GenerationConfig::new("nao_all").with_all_enums_as_option();
    let src = generate_with_config(config.clone(), types, fields)?;
    assert!(src.contains("-> Option<Side>"), "Side must be Option");
    assert!(src.contains("-> Option<Type>"), "Type must be Option");
    let as_opt_count = src.matches("fn as_option").count();
    assert!(
        as_opt_count >= 2,
        "as_option must be on both enums, found {as_opt_count}"
    );
    Ok(())
}

#[test]
fn as_option_method_on_all_enums() -> Result<(), Box<dyn Error>> {
    let types = r#"<enum name="Status" encodingType="uint8" nullValue="99">
        <validValue name="Ok">0</validValue>
    </enum>"#;
    let fields = r#"<field name="status" id="1" type="Status" offset="0"/>"#;
    let config = ergo_sbe::GenerationConfig::new("asopt");
    let src = generate_with_config(config.clone(), types, fields)?;
    assert!(
        src.contains("fn as_option"),
        "as_option() must always be generated"
    );
    assert!(
        src.contains("NullVal = 99"),
        "custom NullVal = 99 must be present"
    );
    Ok(())
}

#[test]
fn null_as_option_generates_option_getter() -> Result<(), Box<dyn Error>> {
    let types = r#"<enum name="Side" encodingType="uint8">
        <validValue name="Buy">1</validValue><validValue name="Sell">2</validValue>
    </enum>"#;
    let fields = r#"<field name="side" id="1" type="Side" offset="0"/>"#;
    let config = ergo_sbe::GenerationConfig::new("nao_rt")
        .with_null_as_option(ergo_sbe::ConversionSelector::named_type("Side"));
    let src = generate_with_config(config.clone(), types, fields)?;
    assert!(
        src.contains("as_option()"),
        "getter must use as_option() for NullVal→None mapping"
    );
    assert!(
        src.contains("-> Option<Side>"),
        "getter must return Option<Side>"
    );
    Ok(())
}

// ── DomainVarData variants ───────────────────────────────────────────────

#[test]
fn domain_vardata_variants_all_compile() -> Result<(), Box<dyn Error>> {
    let _bytes =
        ergo_sbe::GenerationConfig::new("a").with_domain_objects(ergo_sbe::DomainVarData::Bytes);
    let _strings =
        ergo_sbe::GenerationConfig::new("b").with_domain_objects(ergo_sbe::DomainVarData::Strings);
    #[cfg(feature = "compact_str")]
    {
        let _c = ergo_sbe::GenerationConfig::new("c")
            .with_domain_objects(ergo_sbe::DomainVarData::CompactStrings);
    }
    #[cfg(feature = "smol_str")]
    {
        let _d = ergo_sbe::GenerationConfig::new("d")
            .with_domain_objects(ergo_sbe::DomainVarData::SmolStrings);
    }
    #[cfg(feature = "bytes")]
    {
        let _e = ergo_sbe::GenerationConfig::new("e")
            .with_domain_objects(ergo_sbe::DomainVarData::BytesCrate);
    }
    Ok(())
}

#[test]
#[cfg(feature = "jiff")]
fn jiff_converter_roundtrip() -> Result<(), Box<dyn Error>> {
    use ergo_sbe::jiff_converters::*;
    let now_ns: i64 = 1_720_000_000_000_000_000;
    let back = timestamp_to_i64_nanos(i64_nanos_to_timestamp(now_ns));
    assert_eq!(back, now_ns, "Timestamp roundtrip must be exact");
    let now_us: i64 = 1_720_000_000_000_000;
    assert_eq!(
        timestamp_to_i64_micros(i64_micros_to_timestamp(now_us)),
        now_us
    );
    Ok(())
}

#[test]
#[cfg(feature = "jiff")]
fn jiff_edge_cases() -> Result<(), Box<dyn Error>> {
    use ergo_sbe::jiff_converters::*;
    use jiff::Timestamp;

    let micro_epoch: i64 = -378_691_200_000_000;
    assert_eq!(
        timestamp_to_i64_micros(i64_micros_to_timestamp(micro_epoch)),
        micro_epoch
    );

    // Sub-second values before 1970 keep their place, they do not round to zero.
    assert_eq!(
        i64_nanos_to_timestamp(-1).to_string(),
        "1969-12-31T23:59:59.999999999Z"
    );
    assert_eq!(
        i64_micros_to_timestamp(-1).to_string(),
        "1969-12-31T23:59:59.999999Z"
    );
    assert_eq!(timestamp_to_i64_nanos(i64_nanos_to_timestamp(-1)), -1);
    // To microseconds, finer digits are dropped toward the past.
    for (nanos, micros) in [
        (999, 0),
        (-1, -1),
        (-999, -1),
        (-1_000, -1),
        (-1_001, -2),
        (-1_000_000_001, -1_000_001),
        (1_000_000_999, 1_000_000),
    ] {
        assert_eq!(
            timestamp_to_i64_micros(i64_nanos_to_timestamp(nanos)),
            micros,
            "{nanos} ns"
        );
    }

    // Every i64 of nanoseconds (1677 to 2262) is a Timestamp and comes back exactly.
    for nanos in [i64::MIN, i64::MIN + 1, i64::MAX - 1, i64::MAX] {
        assert_eq!(timestamp_to_i64_nanos(i64_nanos_to_timestamp(nanos)), nanos);
    }
    // i64 microseconds reach further than jiff's years -9999 to 9999: saturate.
    assert_eq!(i64_micros_to_timestamp(i64::MAX), Timestamp::MAX);
    assert_eq!(i64_micros_to_timestamp(i64::MIN), Timestamp::MIN);
    for edge in [Timestamp::MIN, Timestamp::MAX] {
        let micros = timestamp_to_i64_micros(edge);
        assert_eq!(i64_micros_to_timestamp(micros).as_microsecond(), micros);
    }
    // A Timestamp outside 1677 to 2262 saturates to the end on its own side.
    assert_eq!(timestamp_to_i64_nanos(Timestamp::MAX), i64::MAX);
    assert_eq!(timestamp_to_i64_nanos(Timestamp::MIN), i64::MIN);
    Ok(())
}

// ── Edge cases ────────────────────────────────────────────────────────────

#[test]
#[cfg(feature = "compact_str")]
fn compact_str_edge_cases() {
    assert!(compact_str::CompactString::new("").is_empty());
    assert_eq!(
        compact_str::CompactString::new("ABCDEFGHIJKLMNOPQRSTUVWX").len(),
        24
    );
    assert_eq!(
        compact_str::CompactString::new("ABCDEFGHIJKLMNOPQRSTUVWXY").len(),
        25
    );
}

#[test]
#[cfg(feature = "bytes")]
fn bytes_zero_copy_semantics() {
    let data: Vec<u8> = b"Hello, World!".to_vec();
    let b = bytes::Bytes::copy_from_slice(&data);
    let b2 = b.clone();
    assert_eq!(&b[..], &b2[..]);
    assert_eq!(&b.slice(0..5)[..], b"Hello");
}
