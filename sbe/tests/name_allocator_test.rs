//! Generated names never clash with each other or with schema names.
//!
//! The rule: a schema whose module compiled before the 0.1.47 holders and
//! `<group>_from` methods still generates and compiles with the same names;
//! a name 0.1.47 added steps aside when taken; a clash between names the
//! release before already emitted is refused at generation with
//! `GenerateError::NameClash` instead of a module that fails in rustc.

#![allow(clippy::all)]
#![allow(clippy::pedantic)]
#![allow(clippy::restriction)]
#![allow(unused)]

mod common;
use common::{compile_and_run_modules, generate_inline};
use ergo_sbe::{GenerateError, GenerationConfig, Generator, Schema, SchemaSource, parse};
use std::error::Error;

const HEADER_TYPES: &str = r#"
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
    <composite name="bytesData">
      <type name="length" primitiveType="uint8"/>
      <type name="varData" primitiveType="uint8" length="0"/>
    </composite>"#;

/// A schema with the shared header types plus `types` and `messages`.
fn schema_xml(types: &str, messages: &str) -> String {
    format!(
        r#"<messageSchema package="names" id="77" version="0" byteOrder="littleEndian">
  <types>{HEADER_TYPES}{types}
  </types>
{messages}
</messageSchema>"#
    )
}

/// `Book`: a fixed group `levels` and a var-data `note`, so it has a holder.
/// `Feed`: a group whose entries carry var-data, the other `_from` shape. Both
/// group encoder shapes' trait bounds appear.
const BOOK: &str = r#"<message name="Book" id="1">
    <field name="id" id="1" type="uint64"/>
    <group name="levels" id="2" dimensionType="groupSizeEncoding">
      <field name="px" id="3" type="int64"/>
    </group>
    <data name="note" id="5" type="bytesData"/>
  </message>
  <message name="Feed" id="2">
    <group name="tags" id="6" dimensionType="groupSizeEncoding">
      <field name="k" id="7" type="uint8"/>
      <data name="v" id="8" type="bytesData"/>
    </group>
  </message>"#;

/// A composite type with one `uint8` member.
fn composite(name: &str) -> String {
    format!(r#"<composite name="{name}"><type name="x" primitiveType="uint8"/></composite>"#)
}

fn generate(module: &str, xml: &str) -> Result<String, GenerateError> {
    generate_inline(xml, GenerationConfig::new(module))
}

fn refused(module: &str, xml: &str) -> Result<String, Box<dyn Error>> {
    match generate(module, xml) {
        Err(GenerateError::NameClash { name, .. }) => Ok(name),
        Err(other) => Err(format!("{module}: wrong error {other}").into()),
        Ok(_) => Err(format!("{module}: generated, but the module cannot compile").into()),
    }
}

/// `Book`'s stage after its tail `updateMessage` is
/// `BookAfterUpdateMessage`, the name a fixed-only message `BookAfterUpdate`
/// would give its holder. The stage keeps its name; the holder steps aside.
#[test]
fn holder_steps_past_an_encoder_stage() -> Result<(), Box<dyn Error>> {
    let xml = schema_xml(
        "",
        r#"<message name="Book" id="1">
    <field name="id" id="1" type="uint64"/>
    <data name="updateMessage" id="2" type="bytesData"/>
    <data name="note" id="3" type="bytesData"/>
  </message>
  <message name="BookAfterUpdate" id="2">
    <field name="seq" id="1" type="uint32"/>
  </message>"#,
    );
    compile_and_run_modules(
        "names_holder_stage",
        &[("names", &generate("names", &xml)?)],
        r#"
        use names::*;
        let mut buf = [0u8; 64];
        let stage: BookAfterUpdateMessage<'_> = BookEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&BookFixedFields { id: 1 })
            .update_message(b"u")
            .unwrap();
        let n = stage.note(b"n").unwrap().encoded_length_with_header();
        let holder = BookAfterUpdateMessageMessage { fixed: BookAfterUpdateFixedFields { seq: 4 } };
        let len = holder.len();
        assert_eq!(holder.encode(&mut buf).unwrap(), len);
        assert!(n > 0);
        "#,
    );
    Ok(())
}

/// Fields named like helpers a decoder could have for its strings and groups keep
/// their getters: the names compiled before the entry kept where its tails are.
#[test]
fn fields_named_like_tail_helpers_keep_their_getters() -> Result<(), Box<dyn Error>> {
    let xml = schema_xml(
        "",
        r#"<message name="Book" id="1">
    <field name="span_tail_0" id="1" type="uint32"/>
    <field name="walkTails" id="2" type="uint32"/>
    <group name="rows" id="3" dimensionType="groupSizeEncoding">
      <field name="walkTails" id="4" type="uint32"/>
      <field name="span_tail_0" id="5" type="uint32"/>
      <field name="tails" id="6" type="uint32"/>
      <data name="text" id="7" type="bytesData"/>
    </group>
    <data name="note" id="8" type="bytesData"/>
  </message>"#,
    );
    compile_and_run_modules(
        "names_tail_helpers",
        &[("names", &generate("names", &xml)?)],
        r#"
        use names::*;
        let mut buf = [0u8; 64];
        let n = BookEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&BookFixedFields { span_tail_0: 1, walk_tails: 2 })
            .rows(1, |g| g.add(|mut e| {
                e.walk_tails(3).span_tail_0(4).tails(5);
                e.text(b"text")
            }))
            .unwrap()
            .note(b"note")
            .unwrap()
            .encoded_length_with_header();
        let book = BookDecoder::try_decode(&buf[..n], 0).unwrap();
        assert_eq!((book.span_tail_0(), book.walk_tails()), (1, 2));
        assert_eq!(book.note().unwrap(), b"note");
        for row in book.rows().unwrap() {
            let row = row.unwrap();
            assert_eq!((row.walk_tails(), row.span_tail_0(), row.tails()), (3, 4, 5));
            assert_eq!(row.text().unwrap(), b"text");
        }
        "#,
    );
    Ok(())
}

/// A schema type named `IntoIterator` compiled before `<group>_from`
/// existed, so the methods must not name the trait by its bare name.
#[test]
fn schema_type_named_into_iterator_keeps_group_from() -> Result<(), Box<dyn Error>> {
    let xml = schema_xml(&composite("IntoIterator"), BOOK);
    compile_and_run_modules(
        "names_into_iterator",
        &[("names", &generate("names", &xml)?)],
        r#"
        use names::*;
        let _own = IntoIterator::new(3);
        let mut buf = [0u8; 128];
        let n = BookEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&BookFixedFields { id: 1 })
            .levels_from([BookLevelsEntry { px: 5 }])
            .unwrap()
            .note(b"n")
            .unwrap()
            .encoded_length_with_header();
        assert!(n > 0);
        "#,
    );
    Ok(())
}

/// Base clash: a message field `wrap` is renamed past the reserved `wrap` to
/// `wrap_field`, which a field `wrapField` already spells. Refused.
#[test]
fn fields_wrap_and_wrap_field_are_refused() -> Result<(), Box<dyn Error>> {
    let xml = schema_xml(
        "",
        r#"<message name="Book" id="1">
    <field name="wrap" id="1" type="uint64"/>
    <field name="wrapField" id="2" type="uint64"/>
  </message>"#,
    );
    let name = refused("names", &xml)?;
    assert!(name.contains("wrap_field"), "clash names `{name}`");
    Ok(())
}

/// Base clash: message `Book` emits `BookEncoder`, the name of a schema
/// composite. Refused, never renamed.
#[test]
fn message_codec_named_like_a_schema_type_is_refused() -> Result<(), Box<dyn Error>> {
    let xml = schema_xml(&composite("BookEncoder"), BOOK);
    let name = refused("names", &xml)?;
    assert!(name.contains("BookEncoder"), "clash names `{name}`");
    Ok(())
}

/// Methods of one name on two typestates of one encoder are legal; the
/// refusal must not mistake them for a clash. `legs` and `note` are later
/// tails, so their methods sit on later stages than the field setters.
#[test]
fn same_method_on_two_stages_still_compiles() -> Result<(), Box<dyn Error>> {
    let xml = schema_xml(
        "",
        r#"<message name="Msg" id="1">
    <field name="noteWith" id="1" type="uint32"/>
    <field name="noteUnchecked" id="2" type="uint32"/>
    <field name="legsUnknownSize" id="3" type="uint32"/>
    <group name="first" id="7" dimensionType="groupSizeEncoding">
      <field name="q" id="8" type="uint8"/>
    </group>
    <group name="legs" id="4" dimensionType="groupSizeEncoding">
      <field name="px" id="5" type="int64"/>
    </group>
    <data name="note" id="6" type="bytesData"/>
  </message>"#,
    );
    compile_and_run_modules(
        "names_two_stages",
        &[("names", &generate("names", &xml)?)],
        "use names::*;",
    );
    Ok(())
}

/// A lone message with a group of its own name.
const ORDER_IN_ORDER: &str = r#"<message name="Order" id="1">
    <field name="seq" id="1" type="uint32"/>
    <group name="order" id="2" dimensionType="groupSizeEncoding">
      <field name="px" id="3" type="int64"/>
      <data name="note" id="4" type="bytesData"/>
    </group>
  </message>"#;

/// A lone message named like the path of its nested group.
const ORDER_LEG: &str = r#"<message name="OrderLeg" id="1">
    <field name="seq" id="1" type="uint32"/>
    <group name="order" id="2" dimensionType="groupSizeEncoding">
      <field name="px" id="3" type="int64"/>
      <group name="leg" id="4" dimensionType="groupSizeEncoding">
        <field name="qty" id="5" type="int64"/>
      </group>
    </group>
  </message>"#;

/// A lone message named like the entry of its group.
const QUOTE_ENTRY: &str = r#"<message name="QuoteEntry" id="1">
    <field name="seq" id="1" type="uint32"/>
    <group name="quote" id="2" dimensionType="groupSizeEncoding">
      <field name="px" id="3" type="int64"/>
    </group>
  </message>"#;

/// A group whose types would take the names of its message's types carries the
/// message's name in front, as every group does beside a second message.
#[test]
fn group_named_like_its_message_round_trips() -> Result<(), Box<dyn Error>> {
    compile_and_run_modules(
        "names_group_like_message",
        &[
            ("same", &generate("same", &schema_xml("", ORDER_IN_ORDER))?),
            ("nested", &generate("nested", &schema_xml("", ORDER_LEG))?),
            ("entry", &generate("entry", &schema_xml("", QUOTE_ENTRY))?),
        ],
        r#"
        let mut buf = [0u8; 128];
        {
            use same::*;
            let n = OrderEncoder::wrap_and_apply_header(&mut buf, 0)
                .fixed(&OrderFixedFields { seq: 1 })
                .order(1, |g| {
                    g.add(|mut e: OrderOrderEntryEncoder<'_>| {
                        e.px(5);
                        e.note(b"n")
                    })
                })?
                .encoded_length_with_header();
            let d = OrderDecoder::try_decode(&buf[..n], 0)?;
            let mut orders: OrderOrderDecoder<'_, _> = d.order()?;
            let e = orders.next().ok_or("no entry")??;
            assert_eq!((d.seq(), e.px(), e.note()?), (1, 5, &b"n"[..]));
        }
        {
            use nested::*;
            let n = OrderLegEncoder::wrap_and_apply_header(&mut buf, 0)
                .fixed(&OrderLegFixedFields { seq: 2 })
                .order(1, |g| {
                    g.add(|mut e| {
                        e.px(6);
                        e.leg(1, |l| l.add_struct(&OrderLegOrderLegEntry { qty: 7 }))
                    })
                })?
                .encoded_length_with_header();
            let d = OrderLegDecoder::try_decode(&buf[..n], 0)?;
            let e = d.order()?.next().ok_or("no entry")??;
            let leg = e.leg()?.next().ok_or("no leg")?;
            assert_eq!((d.seq(), e.px(), leg.qty()), (2, 6, 7));
        }
        {
            use entry::*;
            let n = QuoteEntryEncoder::wrap_and_apply_header(&mut buf, 0)
                .fixed(&QuoteEntryFixedFields { seq: 3 })
                .quote_from([QuoteEntryQuoteEntry { px: 8 }])?
                .encoded_length_with_header();
            let d = QuoteEntryDecoder::try_decode(&buf[..n], 0)?;
            let e = d.quote()?.next().ok_or("no entry")?;
            assert_eq!((d.seq(), e.px()), (3, 8));
        }
        "#,
    );
    Ok(())
}

/// What a row of [`adversarial_name_table`] must do.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Expect {
    Compiles,
    Refused,
    RustcError(&'static [&'static str]),
}

/// Adversarial name combinations at message, group-entry and nested-entry
/// level, each pinned to its outcome. Property: `generate` is `Ok` and the
/// module compiles, or it is `Err(NameClash)`; never `Ok` with Rust that
/// fails. All `Ok` modules build in one crate.
#[test]
fn adversarial_name_table() {
    run_table(
        "names_table",
        |m| GenerationConfig::new(m),
        Expect::Compiles,
        "",
    );
}

/// The same rows with every optional surface that adds items or paths
/// (domain objects, validation, display, meta attributes, source traits,
/// enums as `Option`). The composite `Sized` shadows the trait in the source
/// traits' `?Sized` bounds. The `fixed` row's domain object round-trips.
#[test]
fn adversarial_name_table_every_feature() {
    run_table(
        "names_table_full",
        |m| {
            GenerationConfig::new(m)
                .with_source_traits(true)
                .with_domain_objects(ergo_sbe::DomainVarData::Bytes)
                .with_validate(true)
                .with_display_debug(true)
                .with_meta_attributes(true)
                .with_all_enums_as_option()
        },
        Expect::RustcError(&["E0404", "expected trait, found struct `Sized`"]),
        r#"
        use m_message_from_names::*;
        let mut buf = [0u8; 128];
        let enc = BookEncoder::wrap_and_apply_header(&mut buf, 0)
            .fixed(&BookFixedFields { levels_from: 1, note_from: 2, fixed: 3 })
            .levels(0, |_| -> Result<(), sbe_rt::EncodeError> { Ok(()) })?
            .note(b"n")?;
        let wire = enc.as_bytes_with_header().to_vec();
        let d = BookDomain::try_from_slice_with_header(&wire, 0)?;
        assert_eq!((d.levels_from, d.note_from, d.fixed), (1, 2, 3));
        let mut out = vec![0u8; wire.len()];
        assert_eq!(d.encode(&mut out)?, wire.len());
        assert_eq!(out, wire);
        "#,
    );
}

/// Check each row against its pinned outcome and run `code` with the generated modules.
fn run_table(crate_name: &str, config: fn(&str) -> GenerationConfig, sized: Expect, code: &str) {
    let mut modules: Vec<(String, String)> = Vec::new();
    let mut wrong = Vec::new();
    for (label, xml, expect) in table_rows(sized) {
        let module = format!("m_{}", label.to_lowercase());
        let schema = Schema::from_ir(parse(SchemaSource::xml(&xml)).expect("schema parses"));
        let out = Generator::new(config(&module))
            .generate(&schema)
            .map(|set| set.modules().next().expect("one module").source.clone());
        match (out, expect) {
            (Ok(src), Expect::Compiles) => modules.push((module, src)),
            (Ok(src), Expect::RustcError(diagnostics)) => {
                common::compile_fails_with_diagnostics(&module, &src, "", diagnostics);
            }
            (Err(GenerateError::NameClash { .. }), Expect::Refused) => {}
            (Ok(_), Expect::Refused) => wrong.push(format!("{label}: generated, pinned Refused")),
            (Err(e), _) => wrong.push(format!("{label}: {e}")),
        }
    }
    assert!(
        wrong.is_empty(),
        "rows off their expectation:\n{}",
        wrong.join("\n")
    );
    let refs: Vec<(&str, &str)> = modules
        .iter()
        .map(|(m, s)| (m.as_str(), s.as_str()))
        .collect();
    compile_and_run_modules(crate_name, &refs, code);
}

fn table_rows(sized: Expect) -> Vec<(String, String, Expect)> {
    use Expect::*;
    let book_tail_stage = r#"<message name="Book" id="1">
    <field name="id" id="1" type="uint64"/>
    <group name="updateMessage" id="2" dimensionType="groupSizeEncoding">
      <field name="px" id="3" type="int64"/>
    </group>
    <data name="note" id="5" type="bytesData"/>
  </message>
  <message name="BookAfterUpdate" id="2"><field name="seq" id="1" type="uint32"/></message>"#;
    let fields = |level: &str, names: &[&str]| -> String {
        let f: String = names
            .iter()
            .enumerate()
            .map(|(i, n)| format!(r#"<field name="{n}" id="{}" type="uint32"/>"#, 10 + i))
            .collect();
        match level {
            "message" => format!(r#"<message name="Book" id="1">{f}</message>"#),
            "group" => format!(
                r#"<message name="Book" id="1"><group name="g" id="2" dimensionType="groupSizeEncoding">{f}</group></message>"#
            ),
            _ => format!(
                r#"<message name="Book" id="1"><group name="g" id="2" dimensionType="groupSizeEncoding"><field name="a" id="3" type="uint8"/><group name="n" id="4" dimensionType="groupSizeEncoding">{f}</group></group></message>"#
            ),
        }
    };
    let mut rows = vec![
        (
            "stage_vs_holder".into(),
            schema_xml("", book_tail_stage),
            Compiles,
        ),
        (
            "holder_vs_composite".into(),
            schema_xml(
                &format!(
                    "{}{}",
                    composite("BookMessage"),
                    composite("BookMessageMessage")
                ),
                BOOK,
            ),
            Compiles,
        ),
        (
            "holder_vs_message_holder".into(),
            schema_xml(
                "",
                &format!(
                    r#"{BOOK}<message name="BookMessage" id="9"><field name="s" id="1" type="uint8"/></message>"#
                ),
            ),
            Compiles,
        ),
        (
            "into_iterator_type".into(),
            schema_xml(&composite("IntoIterator"), BOOK),
            Compiles,
        ),
        (
            "codec_encoder".into(),
            schema_xml(&composite("BookEncoder"), BOOK),
            Refused,
        ),
        (
            "codec_decoder".into(),
            schema_xml(&composite("BookDecoder"), BOOK),
            Refused,
        ),
        (
            "codec_fixed_fields".into(),
            schema_xml(&composite("BookFixedFields"), BOOK),
            Refused,
        ),
        (
            "message_wrap_wrap_field".into(),
            schema_xml("", &fields("message", &["wrap", "wrapField"])),
            Refused,
        ),
        (
            "first_tail_unknown_size".into(),
            schema_xml(
                "",
                r#"<message name="Book" id="1"><field name="legsUnknownSize" id="1" type="uint32"/><group name="legs" id="2" dimensionType="groupSizeEncoding"><field name="px" id="3" type="int64"/></group></message>"#,
            ),
            Refused,
        ),
        // An entry decoder keeps a private `wrap` (since 0.1.35) and entry fields
        // are not renamed, so an entry field `wrap` never compiled.
        (
            "group_wrap".into(),
            schema_xml("", &fields("group", &["wrap", "wrapField"])),
            Refused,
        ),
        (
            "nested_wrap".into(),
            schema_xml("", &fields("nested", &["wrap", "wrapField"])),
            Refused,
        ),
        (
            "group_wrap_field".into(),
            schema_xml("", &fields("group", &["wrapField", "tryWrap"])),
            Compiles,
        ),
        (
            "message_from_names".into(),
            schema_xml(
                "",
                r#"<message name="Book" id="1">
    <field name="levelsFrom" id="1" type="uint8"/>
    <field name="noteFrom" id="2" type="uint8"/>
    <field name="fixed" id="3" type="uint8"/>
    <group name="levels" id="4" dimensionType="groupSizeEncoding"><field name="px" id="5" type="int64"/></group>
    <data name="note" id="6" type="bytesData"/>
  </message>"#,
            ),
            Compiles,
        ),
        (
            "group_count_names".into(),
            schema_xml("", &fields("group", &["gCount", "count", "next"])),
            Compiles,
        ),
        (
            "group_like_message".into(),
            schema_xml("", ORDER_IN_ORDER),
            Compiles,
        ),
        (
            "nested_group_like_message".into(),
            schema_xml("", ORDER_LEG),
            Compiles,
        ),
        (
            "group_entry_like_message".into(),
            schema_xml("", QUOTE_ENTRY),
            Compiles,
        ),
    ];
    // Prelude names and generic-parameter names as schema types, beside a
    // message that uses every generated shape.
    for t in [
        "Box",
        "String",
        "Default",
        "Into",
        "Fn",
        "Clone",
        "Copy",
        "PartialEq",
        "Eq",
        "Send",
        "Sync",
        "Sized",
        "AsRef",
        "Drop",
        "Extend",
        "FromIterator",
        "ToString",
        "I",
        "F",
        "H",
        "S",
        "T",
    ] {
        let expect = if t == "Sized" { sized } else { Compiles };
        rows.push((format!("type_{t}"), schema_xml(&composite(t), BOOK), expect));
    }
    rows
}

/// The generated code names the `IntoIterator` trait by absolute path, so
/// a shared composite of the same name compiles alongside it.
#[test]
fn shared_types_named_like_core_items() -> Result<(), Box<dyn Error>> {
    let types = composite("IntoIterator");
    let mods = generate_pair(&schema_xml(&types, PING), &schema_xml(&types, BOOK))?;
    let refs: Vec<(&str, &str)> = mods.iter().map(|(m, s)| (m.as_str(), s.as_str())).collect();
    compile_and_run_modules("names_shared_core", &refs, "");
    Ok(())
}

/// A shared module's type is glob-imported; a local holder of that name would
/// shadow it silently, so the holder steps aside there too.
#[test]
fn holder_steps_past_a_shared_type() -> Result<(), Box<dyn Error>> {
    let shared = schema_xml(
        &composite("BookMessage"),
        r#"<message name="Ping" id="1"><field name="s" id="1" type="uint8"/></message>"#,
    );
    let market = schema_xml(&composite("BookMessage"), BOOK);
    let a = Schema::from_ir(parse(SchemaSource::xml(&shared))?);
    let b = Schema::from_ir(parse(SchemaSource::xml(&market))?);
    let set = Generator::new(GenerationConfig::new("multi").with_shared_module("common_types"))
        .generate_multi(&[(&a, "common_types"), (&b, "market")])?;
    let mods: Vec<(String, String)> = set
        .modules()
        .map(|m| (m.path.trim_end_matches(".rs").to_owned(), m.source.clone()))
        .collect();
    let refs: Vec<(&str, &str)> = mods.iter().map(|(m, s)| (m.as_str(), s.as_str())).collect();
    compile_and_run_modules(
        "names_shared",
        &refs,
        r#"
        let _shared = market::BookMessage::new(1);
        let _holder: fn(&market::BookMessageMessage<std::vec::IntoIter<market::BookLevelsEntry>, &'static [u8]>) -> usize =
            market::BookMessageMessage::len;
        "#,
    );
    Ok(())
}

/// `config` with a hook that emits `items` once, on `Book`'s decoder.
fn on_book_decoder(config: GenerationConfig, items: &'static str) -> GenerationConfig {
    config.with_hook(move |ctx: &ergo_sbe::ItemContext| match ctx {
        ergo_sbe::ItemContext::MessageDecoder { name, .. } if name == "BookDecoder" => {
            vec![items.parse().expect("hook items parse")]
        }
        _ => vec![],
    })
}

fn generate_with(config: GenerationConfig, xml: &str) -> Result<String, GenerateError> {
    generate_inline(xml, config)
}

fn refused_with(config: GenerationConfig, xml: &str) -> Result<String, Box<dyn Error>> {
    match generate_with(config, xml) {
        Err(GenerateError::NameClash { name, .. }) => Ok(name),
        Err(other) => Err(format!("wrong error {other}").into()),
        Ok(_) => Err("generated, but the module cannot compile".into()),
    }
}

#[test]
fn holder_steps_past_a_hook_declared_type() -> Result<(), Box<dyn Error>> {
    let config = on_book_decoder(GenerationConfig::new("names"), "pub struct BookMessage;");
    compile_and_run_modules(
        "names_hook_struct_holder",
        &[("names", &generate_with(config, &schema_xml("", BOOK))?)],
        r#"
        use names::*;
        let _: BookMessage = BookMessage;
        let _len: fn(&BookMessageMessage<std::vec::IntoIter<BookLevelsEntry>, &'static [u8]>) -> usize =
            BookMessageMessage::len;
        "#,
    );
    Ok(())
}

/// A hook imports functions as `BookDecoder` and `BookMessage`. A
/// function shares no namespace with a named-field struct, so the module
/// compiles at the base release; it must still generate, and the holder
/// keeps `BookMessage`.
#[test]
fn hook_value_import_beside_a_type_compiles() -> Result<(), Box<dyn Error>> {
    let config = on_book_decoder(
        GenerationConfig::new("names"),
        "mod helpers { pub fn lookup() -> u8 { 1 } pub fn other() -> u8 { 2 } } \
         pub use self::helpers::{lookup as BookDecoder, other as BookMessage};",
    );
    let src = generate_with(config, &schema_xml("", BOOK))?;
    compile_and_run_modules(
        "names_hook_value_import",
        &[("names", &src)],
        r#"
        use names::*;
        assert_eq!(BookDecoder() + BookMessage(), 3);
        let _len: fn(&BookMessage<std::vec::IntoIter<BookLevelsEntry>, &'static [u8]>) -> usize =
            BookMessage::len;
        "#,
    );
    Ok(())
}

/// Two out-of-reach hook imports of one name, a function and a trait, sit in
/// different namespaces: rustc accepts them, so the module must generate.
#[test]
fn hook_out_of_reach_imports_in_two_namespaces_compile() -> Result<(), Box<dyn Error>> {
    let config = on_book_decoder(
        GenerationConfig::new("names"),
        "pub use ::core::mem::swap as Both; pub use ::core::fmt::Write as Both;",
    );
    let src = generate_with(config, &schema_xml("", BOOK))?;
    compile_and_run_modules(
        "names_hook_two_namespaces",
        &[("names", &src)],
        r#"
        use names::Both;
        let (mut a, mut b) = (1u8, 2u8);
        Both(&mut a, &mut b);
        assert_eq!((a, b), (2, 1));
        let mut s = String::new();
        Both::write_str(&mut s, "ok")?;
        assert_eq!(s, "ok");
        "#,
    );
    Ok(())
}

/// rustc reports a hook import that clashes with a generated decoder.
#[test]
fn hook_type_import_beside_a_type_fails_in_rustc() -> Result<(), Box<dyn Error>> {
    let config = on_book_decoder(
        GenerationConfig::new("names"),
        "mod helpers { pub struct Thing; } pub use self::helpers::Thing as BookDecoder;",
    );
    let src = generate_with(config, &schema_xml("", BOOK))?;
    common::compile_fails_with_diagnostics("names", &src, "", &["E0255", "BookDecoder"]);
    Ok(())
}

/// Generate `owner` into the shared module `common_types` and `consumer` into
/// `market`, which glob-imports it.
fn generate_pair(owner: &str, consumer: &str) -> Result<Vec<(String, String)>, GenerateError> {
    let config = GenerationConfig::new("multi");
    let a = Schema::from_ir(parse(SchemaSource::xml(owner)).expect("owner parses"));
    let b = Schema::from_ir(parse(SchemaSource::xml(consumer)).expect("consumer parses"));
    let set = Generator::new(config.with_shared_module("common_types"))
        .generate_multi(&[(&a, "common_types"), (&b, "market")])?;
    Ok(set
        .modules()
        .map(|m| (m.path.trim_end_matches(".rs").to_owned(), m.source.clone()))
        .collect())
}

const PING: &str = r#"<message name="Ping" id="1"><field name="s" id="1" type="uint8"/></message>"#;

/// The consumer uses the shared composite `BookEncoder`, and its message
/// `Book` would emit a local `BookEncoder` that captures the field's type.
/// Refused, as the same schema is without a shared module.
#[test]
fn consumer_codec_shadowing_a_used_shared_type_is_refused() -> Result<(), Box<dyn Error>> {
    let book = r#"<message name="Book" id="1"><field name="payload" id="1" type="BookEncoder"/></message>"#;
    let owner = schema_xml(&composite("BookEncoder"), PING);
    generate("owner", &owner)?;
    match generate_pair(&owner, &schema_xml(&composite("BookEncoder"), book)) {
        Err(GenerateError::NameClash { name, .. }) => assert_eq!(name, "BookEncoder"),
        other => return Err(format!("shared `BookEncoder`: {:?}", other.map(|_| ())).into()),
    }
    Ok(())
}

/// A composite only the owner declares still reaches the consumer by
/// glob import, so the consumer's holder steps past it.
#[test]
fn holder_steps_past_an_owner_only_shared_type() -> Result<(), Box<dyn Error>> {
    let mods = generate_pair(
        &schema_xml(&composite("BookMessage"), PING),
        &schema_xml("", BOOK),
    )?;
    let refs: Vec<(&str, &str)> = mods.iter().map(|(m, s)| (m.as_str(), s.as_str())).collect();
    compile_and_run_modules(
        "names_owner_only",
        &refs,
        r#"
        let _shared = market::BookMessage::new(1);
        let _holder: fn(&market::BookMessageMessage<std::vec::IntoIter<market::BookLevelsEntry>, &'static [u8]>) -> usize =
            market::BookMessageMessage::len;
        "#,
    );
    Ok(())
}

/// A fixed-only message `Unknown` gives `AnyMessage::Unknown`, which
/// the dispatch enum already has. Refused.
#[test]
fn dispatch_variant_twice_is_refused() -> Result<(), Box<dyn Error>> {
    let xml = schema_xml(
        "",
        r#"<message name="Unknown" id="1"><field name="s" id="1" type="uint8"/></message>"#,
    );
    assert_eq!(refused("names", &xml)?, "AnyMessage::Unknown");
    Ok(())
}

/// Valid values `buySide` and `BuySide` both give the variant `BuySide`.
#[test]
fn enum_variant_twice_is_refused() -> Result<(), Box<dyn Error>> {
    let xml = schema_xml(
        r#"<enum name="Side" encodingType="uint8"><validValue name="buySide">1</validValue><validValue name="BuySide">2</validValue></enum>"#,
        r#"<message name="Book" id="1"><field name="side" id="1" type="Side"/></message>"#,
    );
    assert_eq!(refused("names", &xml)?, "Side::BuySide");
    Ok(())
}

/// A hook impl on `self::BookDecoder` is an impl on `BookDecoder`, so
/// its `id` repeats the accessor. Refused.
#[test]
fn qualified_hook_impl_repeating_an_accessor_is_refused() -> Result<(), Box<dyn Error>> {
    let config = on_book_decoder(
        GenerationConfig::new("names"),
        "impl self::BookDecoder<'_> { pub fn id(&self) -> u64 { 0 } }",
    );
    assert_eq!(
        refused_with(config, &schema_xml("", BOOK))?,
        "BookDecoder::id"
    );
    Ok(())
}

/// Conversion-only enum and set fields (no concrete domain type) keep
/// their raw accessors as `<field>_wire`; the domain object must call those,
/// reserved names (`wrap`, `fixed`) included.
#[test]
fn domain_objects_with_conversion_only_enum_and_set() -> Result<(), Box<dyn Error>> {
    let xml = schema_xml(
        r#"<enum name="Side" encodingType="uint8"><validValue name="Buy">1</validValue><validValue name="Sell">2</validValue></enum>
    <set name="Flags" encodingType="uint8"><choice name="a">0</choice><choice name="b">1</choice></set>"#,
        r#"<message name="Book" id="1">
    <field name="wrap" id="1" type="Side"/>
    <field name="side" id="2" type="Side"/>
    <field name="fixed" id="3" type="Flags"/>
    <field name="flags" id="4" type="Flags"/>
  </message>"#,
    );
    let config = GenerationConfig::new("names")
        .with_conversion(ergo_sbe::ConversionSelector::named_type("Side"))
        .with_conversion(ergo_sbe::ConversionSelector::named_type("Flags"))
        .with_domain_objects(ergo_sbe::DomainVarData::Bytes);
    compile_and_run_modules(
        "names_conversion_only_dto",
        &[("names", &generate_with(config, &xml)?)],
        r#"
        use names::*;
        let d = BookDomain { wrap: Side::Sell, side: Side::Buy, fixed: Flags::default(), flags: Flags::default() };
        let mut buf = [0u8; 64];
        d.encode(&mut buf)?;
        assert_eq!(BookDomain::try_from_slice_with_header(&buf, 0)?, d);
        "#,
    );
    Ok(())
}

/// The same at group-entry level, where names are never stepped past reserved
/// ones but the conversion still moves the raw accessors to `_wire`.
#[test]
fn domain_objects_with_conversion_only_group_entry() -> Result<(), Box<dyn Error>> {
    let xml = schema_xml(
        r#"<enum name="Side" encodingType="uint8"><validValue name="Buy">1</validValue><validValue name="Sell">2</validValue></enum>
    <set name="Flags" encodingType="uint8"><choice name="a">0</choice><choice name="b">1</choice></set>"#,
        r#"<message name="Book" id="1">
    <group name="legs" id="1" dimensionType="groupSizeEncoding">
      <field name="side" id="2" type="Side"/>
      <field name="flags" id="3" type="Flags"/>
    </group>
  </message>"#,
    );
    let config = GenerationConfig::new("names")
        .with_conversion(ergo_sbe::ConversionSelector::named_type("Side"))
        .with_conversion(ergo_sbe::ConversionSelector::named_type("Flags"))
        .with_domain_objects(ergo_sbe::DomainVarData::Bytes);
    compile_and_run_modules(
        "names_conversion_only_entry",
        &[("names", &generate_with(config, &xml)?)],
        r#"
        use names::*;
        let d = BookDomain { legs: vec![BookLegsEntryDomain { side: Side::Sell, flags: Flags::default() }] };
        let mut buf = [0u8; 64];
        d.encode(&mut buf)?;
        assert_eq!(BookDomain::try_from_slice_with_header(&buf, 0)?, d);
        "#,
    );
    Ok(())
}

/// The prelude imports `DecodeError` and `SbeMessage` from `sbe_rt` and the
/// schema's types from the module, so a schema type of either name binds one
/// name twice there (E0252). Refused standalone, in a shared-module consumer
/// (whose `sbe_rt` arrives by glob import) and with an external `sbe_rt`.
#[test]
fn schema_type_named_like_a_prelude_runtime_type_is_refused() -> Result<(), Box<dyn Error>> {
    for t in ["DecodeError", "SbeMessage"] {
        let xml = schema_xml(&composite(t), BOOK);
        assert_eq!(refused("names", &xml)?, t, "standalone");
        let external = GenerationConfig::new("names").with_external_sbe_rt("crate::rt::sbe_rt");
        assert_eq!(refused_with(external, &xml)?, t, "external sbe_rt");
        match generate_pair(&schema_xml("", PING), &xml) {
            Err(GenerateError::NameClash { name, .. }) => assert_eq!(name, t, "consumer"),
            other => return Err(format!("consumer `{t}`: {:?}", other.map(|_| ())).into()),
        }
    }
    Ok(())
}

/// A method under `cfg(any())` never exists, so
/// it cannot repeat an accessor.
#[test]
fn disabled_hook_impl_is_not_a_method() -> Result<(), Box<dyn Error>> {
    let config = on_book_decoder(
        GenerationConfig::new("names"),
        "#[cfg(any())] impl BookDecoder<'_> { pub fn id(&self) -> u64 { 0 } } \
         impl BookDecoder<'_> { #[cfg(any())] pub fn id(&self) -> u64 { 0 } }",
    );
    compile_and_run_modules(
        "names_disabled_impl",
        &[("names", &generate_with(config, &schema_xml("", BOOK))?)],
        "",
    );
    Ok(())
}

/// Without var-data, a domain object round-trips beside a composite named
/// `String` even with `DomainVarData::Strings` enabled.
#[test]
fn domain_strings_beside_a_composite_named_string() -> Result<(), Box<dyn Error>> {
    let strings =
        GenerationConfig::new("names").with_domain_objects(ergo_sbe::DomainVarData::Strings);
    let no_text = schema_xml(
        &composite("String"),
        r#"<message name="Book" id="1"><field name="id" id="1" type="uint64"/></message>"#,
    );
    compile_and_run_modules(
        "names_owned_text",
        &[("names", &generate_with(strings, &no_text)?)],
        r#"
        use names::*;
        let _own = String::new(3);
        let d = BookDomain { id: 1 };
        let mut buf = [0u8; 64];
        d.encode(&mut buf)?;
        assert_eq!(BookDomain::try_from_slice_with_header(&buf, 0)?, d);
        "#,
    );
    Ok(())
}

/// Holders are new in 0.1.47, so with dispatch off nothing owns
/// `AnyMessage` and a message `Any` takes it; with dispatch on the holder
/// steps aside.
#[test]
fn any_holder_name_follows_dispatch() -> Result<(), Box<dyn Error>> {
    let xml = schema_xml(
        "",
        r#"<message name="Any" id="1"><field name="s" id="1" type="uint8"/></message>"#,
    );
    let off = generate_with(GenerationConfig::new("off").with_dispatch(false), &xml)?;
    let on = generate("on", &xml)?;
    compile_and_run_modules(
        "names_any_holder",
        &[("off", &off), ("on", &on)],
        r#"
        let _off = off::AnyMessage { fixed: off::AnyFixedFields { s: 1 } };
        let _on = on::AnyMessageMessage { fixed: on::AnyFixedFields { s: 1 } };
        "#,
    );
    Ok(())
}

/// An item under `cfg(any())` never exists, so it neither clashes nor
/// moves a holder.
#[test]
fn disabled_hook_items_are_not_names() -> Result<(), Box<dyn Error>> {
    let config = on_book_decoder(
        GenerationConfig::new("names"),
        "#[cfg(any())] pub struct BookDecoder; #[cfg(any())] pub struct BookMessage;",
    );
    compile_and_run_modules(
        "names_disabled_items",
        &[("names", &generate_with(config, &schema_xml("", BOOK))?)],
        r#"
        use names::*;
        let _len: fn(&BookMessage<std::vec::IntoIter<BookLevelsEntry>, &'static [u8]>) -> usize =
            BookMessage::len;
        "#,
    );
    Ok(())
}

/// One hook type with `step` on two concrete instantiations is legal;
/// both methods are called.
#[test]
fn same_method_on_two_instantiations_of_a_hook_type() -> Result<(), Box<dyn Error>> {
    let config = on_book_decoder(
        GenerationConfig::new("names"),
        "pub struct Stage<T>(pub T); \
         impl Stage<u8> { pub fn step(&self) -> u8 { self.0 + 1 } } \
         impl Stage<u16> { pub fn step(&self) -> u16 { self.0 + 2 } }",
    );
    compile_and_run_modules(
        "names_hook_instantiations",
        &[("names", &generate_with(config, &schema_xml("", BOOK))?)],
        r#"
        use names::*;
        assert_eq!(Stage(1u8).step(), 2);
        assert_eq!(Stage(1u16).step(), 3);
        "#,
    );
    Ok(())
}

#[test]
fn hook_impl_uses_its_own_types_default() -> Result<(), Box<dyn Error>> {
    let config = on_book_decoder(
        GenerationConfig::new("names"),
        r#"
        pub struct Stage<T = u8>(pub T);
        pub mod helpers { pub struct Stage<T = u16>(pub T); }
        impl self::helpers::Stage {
            pub fn step(&self) -> u16 { self.0 + 1 }
            pub const K: u16 = 1;
        }
        impl helpers::Stage<u8> {
            pub fn step(&self) -> u8 { self.0 + 2 }
            pub const K: u8 = 2;
        }
        "#,
    );
    compile_and_run_modules(
        "names_qualified_default",
        &[("names", &generate_with(config, &schema_xml("", BOOK))?)],
        r#"
        use names::helpers::Stage;
        assert_eq!(Stage(1u16).step(), 2);
        assert_eq!(Stage(1u8).step(), 3);
        assert_eq!(Stage::<u16>::K, 1);
        assert_eq!(Stage::<u8>::K, 2);
        "#,
    );
    Ok(())
}

#[test]
fn renamed_hook_module_collision_is_reported_by_rustc() -> Result<(), Box<dyn Error>> {
    let config = on_book_decoder(
        GenerationConfig::new("names"),
        "pub mod helpers {} pub use self::helpers::{self as BookDecoder};",
    );
    let src = generate_with(config, &schema_xml("", BOOK))?;
    common::compile_fails_with_diagnostics("names", &src, "", &["E0255", "BookDecoder"]);
    Ok(())
}

#[test]
fn mixed_hook_imports_preserve_the_holder_name() -> Result<(), Box<dyn Error>> {
    let config = on_book_decoder(
        GenerationConfig::new("names"),
        "pub mod helpers { pub struct Local { pub value: u8 } } \
         pub use self::helpers::Local as Both; \
         pub use ::core::mem::{swap as Both, swap as BookMessage};",
    );
    compile_and_run_modules(
        "names_mixed_hook_imports",
        &[("names", &generate_with(config, &schema_xml("", BOOK))?)],
        r#"
        use names::*;
        let (mut a, mut b) = (Both { value: 1 }, Both { value: 2 });
        Both(&mut a, &mut b);
        assert_eq!((a.value, b.value), (2, 1));
        BookMessage(&mut a, &mut b);
        assert_eq!((a.value, b.value), (1, 2));
        let _len: fn(&BookMessage<std::vec::IntoIter<BookLevelsEntry>, &'static [u8]>) -> usize =
            BookMessage::len;
        "#,
    );
    Ok(())
}
