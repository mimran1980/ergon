//! Compile and execute cross-schema dispatch with real generated codecs.
mod common;

use ergo_sbe::{GenerateError, GenerationConfig, Generator, Schema, SchemaSource, parse};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn schema(id: u16, order: &str, custom: bool) -> Result<Schema, Box<dyn std::error::Error>> {
    schema_with_header(id, order, custom, "messageHeader")
}

fn schema_with_header(
    id: u16,
    order: &str,
    custom: bool,
    name: &str,
) -> Result<Schema, Box<dyn std::error::Error>> {
    let header = if custom {
        r#"<type name="version" primitiveType="uint16"/>
           <type name="schemaId" primitiveType="uint16"/>
           <type name="templateId" primitiveType="uint16"/>
           <type name="blockLength" primitiveType="uint16"/>"#
    } else {
        r#"<type name="blockLength" primitiveType="uint16"/>
           <type name="templateId" primitiveType="uint16"/>
           <type name="schemaId" primitiveType="uint16"/>
           <type name="version" primitiveType="uint16"/>"#
    };
    Ok(Schema::from_ir(parse(SchemaSource::xml(&format!(
        r#"<messageSchema package="dispatch" id="{id}" version="0" byteOrder="{order}" headerType="{name}">
        <types><composite name="{name}">{header}</composite></types>
        <message name="Ping" id="1"><field name="value" id="1" type="uint32"/></message>
        </messageSchema>"#
    )))?))
}

#[test]
fn dispatch_compiles_with_standalone_shared_and_custom_headers() -> TestResult {
    for (case, order, custom, shared, name) in [
        ("renamed", "littleEndian", false, false, "foo"),
        ("standalone", "littleEndian", false, false, "messageHeader"),
        ("shared", "littleEndian", false, true, "messageHeader"),
        ("custom_le", "littleEndian", true, false, "messageHeader"),
        ("custom_be", "bigEndian", true, false, "messageHeader"),
    ] {
        let a = schema_with_header(11, order, custom, name)?;
        let b = schema_with_header(22, order, custom, name)?;
        let config = if shared {
            GenerationConfig::new("a").with_shared_module("a")
        } else {
            GenerationConfig::new("a")
        };
        let generator = Generator::new(config);
        let schemas = [(&a, "a"), (&b, "b")];
        let set = generator.generate_multi(&schemas)?;
        let dispatch = generator.generate_schema_dispatch(&schemas, "all")?;
        let mut modules: Vec<_> = set
            .modules()
            .map(|m| (m.path.trim_end_matches(".rs"), m.source.as_str()))
            .collect();
        modules.push(("all", &dispatch.source));
        common::compile_and_run_modules(
            &format!("schema_dispatch_{case}"),
            &modules,
            &(format!(
                "let wire = u16::to_{}_bytes; let (ti, si, bl) = ({}, {}, {});\n",
                if order == "bigEndian" { "be" } else { "le" },
                if custom { 4 } else { 2 },
                if custom { 2 } else { 4 },
                if custom { 6 } else { 0 }
            ) + r#"
            use all::{AnySchemaMessage, SchemaDecodeError};
            const LEN: usize = a::PingEncoder::compute_length_with_header();
            const HEADER: usize = LEN - 4;
            let mut first = [0u8; LEN];
            a::PingEncoder::wrap_and_apply_header(&mut first, 0)
                .fixed(&a::PingFixedFields { value: 10 }).encoded_length_with_header();
            let mut second = [0u8; LEN];
            b::PingEncoder::wrap_and_apply_header(&mut second, 0)
                .fixed(&b::PingFixedFields { value: 20 }).encoded_length_with_header();
            let decoded = AnySchemaMessage::decode(&first, 0)?;
            assert_eq!(decoded.schema_id(), 11);
            assert_eq!(decoded.as_bytes(), first);
            match decoded {
                AnySchemaMessage::A(a::AnyMessage::Ping(ping), _) => assert_eq!(ping.value(), 10),
                _ => return Err("wrong first schema".into()),
            }
            match AnySchemaMessage::decode(&second, 0)? {
                AnySchemaMessage::B(b::AnyMessage::Ping(ping), _) => assert_eq!(ping.value(), 20),
                _ => return Err("wrong second schema".into()),
            }
            let mut offset_frame = [0u8; LEN + 3];
            offset_frame[3..].copy_from_slice(&second);
            assert_eq!(AnySchemaMessage::decode(&offset_frame, 3)?.as_bytes(), second);
            for offset in [LEN, usize::MAX] {
                assert!(matches!(AnySchemaMessage::decode(&first, offset),
                    Err(SchemaDecodeError::BufferTooShort { available: 0, .. })));
            }
            for end in 0..HEADER {
                assert!(matches!(AnySchemaMessage::decode(&first[..end], 0),
                    Err(SchemaDecodeError::BufferTooShort { .. })));
            }
            assert!(matches!(AnySchemaMessage::decode(&first[..LEN-1], 0),
                Err(SchemaDecodeError::A(_))));
            let mut unknown = [0u8; HEADER + 2];
            unknown[..HEADER].copy_from_slice(&first[..HEADER]);
            unknown[bl..bl+2].copy_from_slice(&wire(0));
            unknown[ti..ti+2].copy_from_slice(&wire(77));
            unknown[si..si+2].copy_from_slice(&wire(99));
            let decoded = AnySchemaMessage::decode(&unknown, 0)?;
            assert_eq!(decoded.schema_id(), 99);
            assert_eq!(decoded.as_bytes(), unknown);
            assert!(matches!(decoded, AnySchemaMessage::Other { template_id: 77, .. }));
            unknown[si..si+2].copy_from_slice(&wire(11));
            let decoded = AnySchemaMessage::decode(&unknown, 0)?;
            assert!(matches!(decoded, AnySchemaMessage::A(a::AnyMessage::Unknown { .. }, _)));
            assert_eq!(decoded.as_bytes(), unknown);
            "#),
        );
    }
    Ok(())
}

/// Two headers with their fields in other places, and schemas that select one.
/// `MessageHeader` and its helpers read the header the module's schema selects,
/// also when another schema owns the type and selects the other header.
#[test]
fn each_schema_peeks_at_the_header_it_selects() -> TestResult {
    let headers = r#"<types>
        <composite name="messageHeader">
          <type name="blockLength" primitiveType="uint16"/>
          <type name="templateId" primitiveType="uint16"/>
          <type name="schemaId" primitiveType="uint16"/>
          <type name="version" primitiveType="uint16"/>
        </composite>
        <composite name="longHeader">
          <type name="sequence" primitiveType="uint32"/>
          <type name="schemaId" primitiveType="uint16"/>
          <type name="templateId" primitiveType="uint16"/>
          <type name="version" primitiveType="uint16"/>
          <type name="blockLength" primitiveType="uint16"/>
        </composite></types>"#;
    let schema = |id: u16, header: &str| -> Result<Schema, Box<dyn std::error::Error>> {
        Ok(Schema::from_ir(parse(SchemaSource::xml(&format!(
            r#"<messageSchema package="p{id}" id="{id}" version="0" headerType="{header}">{headers}
            <message name="Ping" id="7"><field name="value" id="1" type="uint32"/></message>
            </messageSchema>"#
        )))?))
    };
    let (short, long, long_too) = (
        schema(11, "messageHeader")?,
        schema(22, "longHeader")?,
        schema(33, "longHeader")?,
    );
    // `MessageHeader` is the selected header, but not in a module that declares
    // the schema's own type of that name.
    let check = |(module, id, len): (&str, u16, usize), header: &str| {
        format!(
            r#"{{
            use {module}::*;
            let mut frame = [0u8; 64];
            PingEncoder::wrap_and_apply_header(&mut frame, 0).fixed(&PingFixedFields {{ value: 1 }});
            assert_eq!(MESSAGE_HEADER_ENCODED_LENGTH, {len}, "{module}");
            let peeked = {header}::peek_header(&frame);
            assert_eq!(peeked, Some(PeekedHeader {{ template_id: 7, schema_id: {id} }}), "{module}");
            assert_eq!({header}::peek_template_id(&frame), Some(7), "{module}");
            assert_eq!({header}::peek_for_schema(&frame, {id}), Some(7), "{module}");
            }}"#
        )
    };
    let (alias, own) = ("MessageHeader", "LongHeader");
    for (case, order, names) in [
        ("short_owner", [0, 1, 2], [alias, alias, alias]),
        ("long_owner", [1, 0, 2], [alias, own, alias]),
        ("separate", [0, 1, 2], [alias, own, own]),
    ] {
        let checks = [("a", 11, 8), ("b", 22, 12), ("c", 33, 12)];
        let checks: Vec<_> = checks
            .into_iter()
            .zip(names)
            .map(|(c, name)| check(c, name))
            .collect();
        let all = [(&short, "a"), (&long, "b"), (&long_too, "c")];
        let schemas = order.map(|i| all[i]);
        let mut config = GenerationConfig::new(schemas[0].1);
        if case != "separate" {
            config = config.with_shared_module(schemas[0].1);
        }
        let set = Generator::new(config).generate_multi(&schemas)?;
        let modules: Vec<_> = set
            .modules()
            .map(|m| (m.path.trim_end_matches(".rs"), m.source.as_str()))
            .collect();
        common::compile_and_run_modules(
            &format!("selected_header_{case}"),
            &modules,
            &checks.concat(),
        );
    }
    Ok(())
}

/// A message that carries another message's header has a `messageHeader` field.
/// Its module may select the shared module's other header for its own frames, and
/// `MessageHeader` is then the field's type, as in a module that shares nothing.
#[test]
fn a_shared_header_is_a_field_type_beside_the_selected_one() -> TestResult {
    let schema = |id: u16,
                  header: &str,
                  field: &str|
     -> Result<Schema, Box<dyn std::error::Error>> {
        Ok(Schema::from_ir(parse(SchemaSource::xml(&format!(
            r#"<messageSchema package="p{id}" id="{id}" version="0" headerType="{header}"><types>
            <composite name="messageHeader">
              <type name="blockLength" primitiveType="uint16"/>
              <type name="templateId" primitiveType="uint16"/>
              <type name="schemaId" primitiveType="uint16"/>
              <type name="version" primitiveType="uint16"/>
            </composite>
            <composite name="longHeader">
              <type name="sequence" primitiveType="uint32"/>
              <type name="schemaId" primitiveType="uint16"/>
              <type name="templateId" primitiveType="uint16"/>
              <type name="version" primitiveType="uint16"/>
              <type name="blockLength" primitiveType="uint16"/>
            </composite></types>
            <message name="Forward" id="7"><field name="inner" id="1" type="{field}"/></message>
            </messageSchema>"#
        )))?))
    };
    let owner = schema(11, "messageHeader", "uint32")?;
    let consumer = schema(22, "longHeader", "messageHeader")?;
    let set = Generator::new(GenerationConfig::new("a").with_shared_module("a"))
        .generate_multi(&[(&owner, "a"), (&consumer, "b")])?;
    let modules: Vec<_> = set
        .modules()
        .map(|m| (m.path.trim_end_matches(".rs"), m.source.as_str()))
        .collect();
    common::compile_and_run_modules(
        "shared_header_as_field",
        &modules,
        r"
        use b::*;
        let mut frame = [0u8; 20];
        let inner = MessageHeader::new(4, 5, 6, 0);
        let len = ForwardEncoder::wrap_and_apply_header(&mut frame, 0)
            .fixed(&ForwardFixedFields { inner })
            .encoded_length_with_header();
        assert_eq!((len, MESSAGE_HEADER_ENCODED_LENGTH), (20, 12));
        assert_eq!(LongHeader::peek_template_id(&frame), Some(7));
        assert_eq!(ForwardDecoder::try_decode(&frame, 0)?.inner_value(), inner);
        ",
    );
    Ok(())
}

#[test]
fn ambiguous_dispatch_sets_are_rejected() -> TestResult {
    let a = schema(11, "littleEndian", false)?;
    let same_id = schema(11, "littleEndian", false)?;
    let b = schema(22, "littleEndian", false)?;
    let be = schema(22, "bigEndian", false)?;
    let custom = schema(22, "littleEndian", true)?;
    let generator = Generator::new(GenerationConfig::new("a"));
    for schemas in [
        vec![],
        vec![(&a, "a"), (&same_id, "b")],
        vec![(&a, "a"), (&b, "a")],
        vec![(&a, "foo_bar"), (&b, "fooBar")],
        vec![(&a, "other")],
        vec![(&a, "bad/name")],
        vec![(&a, "a"), (&be, "b")],
        vec![(&a, "a"), (&custom, "b")],
    ] {
        assert!(matches!(
            generator.generate_schema_dispatch(&schemas, "all"),
            Err(GenerateError::InvalidConfiguration { .. })
        ));
    }
    for name in ["a", "../all", "mod", ""] {
        assert!(
            generator
                .generate_schema_dispatch(&[(&a, "a")], name)
                .is_err()
        );
    }
    assert!(
        Generator::new(GenerationConfig::new("a").with_dispatch(false))
            .generate_schema_dispatch(&[(&a, "a")], "all")
            .is_err()
    );
    Ok(())
}

#[test]
fn forwarding_retains_a_new_versions_trailing_fields() -> TestResult {
    let old = schema(11, "littleEndian", false)?;
    let future = Schema::from_ir(parse(SchemaSource::xml(
        r#"
        <messageSchema package="dispatch" id="11" version="1" byteOrder="littleEndian">
        <types>
          <composite name="messageHeader">
            <type name="blockLength" primitiveType="uint16"/>
            <type name="templateId" primitiveType="uint16"/>
            <type name="schemaId" primitiveType="uint16"/>
            <type name="version" primitiveType="uint16"/>
          </composite>
          <composite name="varString">
            <type name="length" primitiveType="uint16"/>
            <type name="varData" primitiveType="uint8" length="0"/>
          </composite>
        </types>
        <message name="Ping" id="1">
          <field name="value" id="1" type="uint32"/>
          <data name="extra" id="2" type="varString" sinceVersion="1"/>
        </message>
        </messageSchema>"#,
    ))?);
    let generator = Generator::new(GenerationConfig::new("a"));
    let set = generator.generate_multi(&[(&old, "a"), (&future, "future")])?;
    let dispatcher = generator.generate_schema_dispatch(&[(&old, "a")], "all")?;
    let mut modules: Vec<_> = set
        .modules()
        .map(|m| (m.path.trim_end_matches(".rs"), m.source.as_str()))
        .collect();
    modules.push(("all", &dispatcher.source));
    common::compile_and_run_modules(
        "schema_dispatch_future_tail",
        &modules,
        r#"
        let mut frame = [0u8; future::PingEncoder::compute_length_with_header(3)];
        let len = future::PingEncoder::wrap_and_apply_header(&mut frame, 0)
            .fixed(&future::PingFixedFields { value: 10 })
            .extra(b"new")?.encoded_length_with_header();
        assert_eq!(len, frame.len());
        let message = all::AnySchemaMessage::decode(&frame, 0)?;
        assert_eq!(message.as_bytes(), frame);
        match message {
            all::AnySchemaMessage::A(a::AnyMessage::Ping(ping), _) => {
                assert_eq!(ping.value(), 10);
                assert!(ping.as_bytes_with_header()?.len() < frame.len());
            }
            _ => return Err("wrong old schema variant".into()),
        }
        // Without the dispatcher, each decoded frame holds its own received bytes.
        let mut longer = [0u8; future::PingEncoder::compute_length_with_header(6)];
        future::PingEncoder::wrap_and_apply_header(&mut longer, 0)
            .fixed(&future::PingFixedFields { value: 20 })
            .extra(b"longer")?;
        let sent = [(10, &frame[..]), (20, &longer[..])];
        let mut stream = Vec::new();
        for (_, bytes) in sent {
            stream.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
            stream.extend_from_slice(bytes);
        }
        let mut cursor = a::FrameCursor::new(&stream, a::FramingPolicy::LengthPrefixU16Le);
        for (value, bytes) in sent {
            let decoded = cursor.next().ok_or("a frame is missing")??;
            assert_eq!(decoded.as_bytes(), bytes);
            assert_eq!(&stream[decoded.range.clone()], bytes);
            match decoded.message {
                a::AnyMessage::Ping(ping) => assert_eq!(ping.value(), value),
                _ => return Err("wrong old schema variant".into()),
            }
        }
        assert!(cursor.next().is_none());
        // A caller with its own framing builds the frame over a whole batch.
        let batch = [&frame[..], &longer[..]].concat();
        let mut offset = 0;
        for (_, bytes) in sent {
            let len = bytes.len();
            let message = a::AnyMessage::try_decode(&batch, offset)?;
            let decoded = a::DecodedFrame { message, range: offset..offset + len, len };
            assert_eq!(decoded.as_bytes(), bytes);
            offset += len;
        }
    "#,
    );
    Ok(())
}

#[test]
fn constant_schema_id_is_rejected() -> TestResult {
    let schema = Schema::from_ir(parse(SchemaSource::xml(
        r#"
        <messageSchema package="dispatch" id="11" version="0" byteOrder="littleEndian">
        <types><composite name="messageHeader">
          <type name="blockLength" primitiveType="uint16"/>
          <type name="templateId" primitiveType="uint16"/>
          <type name="schemaId" primitiveType="uint16" presence="constant">11</type>
          <type name="version" primitiveType="uint16"/>
        </composite></types>
        <message name="Ping" id="1"><field name="value" id="1" type="uint32"/></message>
        </messageSchema>"#,
    ))?);
    let generator = Generator::new(GenerationConfig::new("a"));
    assert!(matches!(
        generator.generate_schema_dispatch(&[(&schema, "a")], "all"),
        Err(GenerateError::InvalidConfiguration { .. })
    ));
    Ok(())
}

#[test]
fn wide_header_identity_is_checked_without_truncation() -> TestResult {
    let schema = Schema::from_ir(parse(SchemaSource::xml(
        r#"
        <messageSchema package="dispatch" id="11" version="0" byteOrder="littleEndian">
        <types><composite name="messageHeader">
          <type name="blockLength" primitiveType="uint16"/>
          <type name="templateId" primitiveType="uint32"/>
          <type name="schemaId" primitiveType="uint32"/>
          <type name="version" primitiveType="uint16"/>
        </composite></types>
        <message name="Ping" id="1"><field name="value" id="1" type="uint32"/></message>
        </messageSchema>"#,
    ))?);
    let generator = Generator::new(GenerationConfig::new("a"));
    let set = generator.generate(&schema)?;
    let module = set.modules().next().ok_or("missing schema module")?;
    let dispatcher = generator.generate_schema_dispatch(&[(&schema, "a")], "all")?;
    common::compile_and_run_modules(
        "schema_dispatch_wide_header",
        &[("a", &module.source), ("all", &dispatcher.source)],
        r"
        let mut frame = [0u8; a::PingEncoder::compute_length_with_header()];
        a::PingEncoder::wrap_and_apply_header(&mut frame, 0)
            .fixed(&a::PingFixedFields { value: 10 }).encoded_length_with_header();
        assert_eq!(all::AnySchemaMessage::decode(&frame, 0)?.schema_id(), 11);
        frame[6..10].copy_from_slice(&65536u32.to_le_bytes());
        assert!(matches!(all::AnySchemaMessage::decode(&frame, 0),
            Err(all::SchemaDecodeError::InvalidHeader)));
        frame[6..10].copy_from_slice(&11u32.to_le_bytes());
        frame[2..6].copy_from_slice(&65536u32.to_le_bytes());
        assert!(matches!(all::AnySchemaMessage::decode(&frame, 0),
            Err(all::SchemaDecodeError::InvalidHeader)));
    ",
    );
    Ok(())
}
