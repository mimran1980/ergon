//! Build the cross-decoder assertions from the XML inventory. The XML supplies
//! member names and sample values, while the sbe-tool encoder supplies the wire
//! layout. Both decoders must read the same complete frame through their getters.

use std::{collections::HashMap, fmt::Write, fs, path::Path};

use roxmltree::{Document, Node};

use super::common::dual_encode_run;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub fn compare_decoded_values(key: &str, schema: &Path) -> Result<()> {
    let xml = fs::read_to_string(schema)?;
    let doc = Document::parse(&xml)?;
    let root = doc.root_element();
    let includes: Vec<_> = children(root)
        .filter(|node| node.has_tag_name(("http://www.w3.org/2001/XInclude", "include")))
        .map(|node| {
            Ok(fs::read_to_string(
                schema.with_file_name(attr(node, "href")?),
            )?)
        })
        .collect::<Result<_>>()?;
    let included_docs: Vec<_> = includes
        .iter()
        .map(|xml| Document::parse(xml))
        .collect::<std::result::Result<_, _>>()?;
    let types = children(root)
        .filter(|node| node.has_tag_name("types"))
        .chain(included_docs.iter().map(Document::root_element))
        .flat_map(children)
        .map(|node| Ok((attr(node, "name")?, node)))
        .collect::<Result<_>>()?;
    let mut code = String::from(
        r"
        use tool::{Encoder, ReadBuf, WriteBuf, message_header_codec};

        // sbe-tool accepts either a string or bytes for a var-data setter.
        trait DataSample<'a> {
            fn from_sample(value: &'a str, bytes: &'a [u8]) -> Self;
        }
        impl<'a> DataSample<'a> for &'a str {
            fn from_sample(value: &'a str, _: &'a [u8]) -> Self { value }
        }
        impl<'a> DataSample<'a> for &'a [u8] {
            fn from_sample(_: &'a str, bytes: &'a [u8]) -> Self { bytes }
        }
    ",
    );
    let mut messages = children(root)
        .filter(|node| node.tag_name().name() == "message")
        .peekable();
    assert!(
        messages.peek().is_some(),
        "{key} has no messages to compare"
    );
    for message in messages {
        let name = attr(message, "name")?;
        let tool_type = upper_first(name);
        let ergo_type: String = name.split('_').map(upper_first).collect();
        let module = tool_snake(&format!("{name}Codec"));
        let mut body = Body {
            types: &types,
            encode: String::new(),
            decode: String::new(),
            field_number: 0,
        };
        body.members(message, name, 0)?;
        writeln!(
            code,
            r#"
        for seed in [0usize, 1] {{
            let mut wire = [0u8; 8192];
            let encoder = <tool::{module}::{tool_type}Encoder as Default>::default()
                .wrap(WriteBuf::new(&mut wire), message_header_codec::ENCODED_LENGTH);
            let mut t0 = encoder.header(0).parent()?;
            {}
            let len = t0.get_limit();
            let frame = &wire[..len];
            let header = message_header_codec::MessageHeaderDecoder::default()
                .wrap(ReadBuf::new(frame), 0);
            let mut t0 = <tool::{module}::{tool_type}Decoder as Default>::default().header(header, 0);
            let e0 = {ergo_type}Decoder::try_from(frame)?;
            {}
            assert_eq!(t0.encoded_length() + message_header_codec::ENCODED_LENGTH, len, "{name}: sbe-tool frame length");
            assert_eq!(e0.encoded_length_with_header()?, len, "{name}: ergo-sbe frame length");
        }}
        "#,
            body.encode, body.decode
        )?;
    }
    dual_encode_run(&format!("values_{key}"), schema, key, &code);
    Ok(())
}

struct Body<'a, 'xml> {
    types: &'a HashMap<&'a str, Node<'a, 'xml>>,
    encode: String,
    decode: String,
    field_number: usize,
}

impl<'a, 'xml> Body<'a, 'xml> {
    #[allow(clippy::too_many_lines)] // Keep both codec calls for each member next to each other.
    fn members(&mut self, parent: Node<'a, 'xml>, path: &str, depth: usize) -> Result<()> {
        for field in children(parent) {
            let name = attr(field, "name")?;
            let path = format!("{path}.{name}");
            let ergo = ergo_method(name);
            let tool = tool_snake(name);
            let tool_method = tool_method(&tool);
            self.field_number += 1;
            let sample = format!("(seed + {})", self.field_number);
            let t = format!("t{depth}");
            let e = format!("e{depth}");
            let next_t = format!("t{}", depth + 1);
            let next_e = format!("e{}", depth + 1);
            if field.has_tag_name("group") {
                let has_tail =
                    children(field).any(|n| n.has_tag_name("group") || n.has_tag_name("data"));
                let encoder = tool_snake(&format!("{name}Encoder"));
                let decoder = tool_snake(&format!("{name}Decoder"));
                let tool_group = format!("{t}.{decoder}()");
                let tool_group = if versioned(field) {
                    format!("{tool_group}.ok_or(\"{path}: tool group absent\")?")
                } else {
                    tool_group
                };
                let entry = if has_tail { "??" } else { "?" };
                writeln!(self.encode, "{{ let count = seed % 2 + 1; let mut {next_t} = {t}.{encoder}(count as _, Default::default());
                    for index in 0..count {{
                        assert_eq!({next_t}.advance()?, Some(index), {path:?});
                        let seed = seed + index * 7;")?;
                writeln!(self.decode, "{{ let mut {next_t} = {tool_group};
                    assert_eq!({e}.{ergo}_count()?, {next_t}.count() as usize, {path:?});
                    let mut entries = {e}.{ergo}()?;
                    for index in 0..{next_t}.count() as usize {{
                        assert_eq!({next_t}.advance()?, Some(index), {path:?});
                        let {next_e} = entries.next().ok_or(\"{path}: ergo group entry absent\"){entry};")?;
                self.members(field, &path, depth + 1)?;
                writeln!(self.encode, "}} {t} = {next_t}.parent()?; }}")?;
                writeln!(
                    self.decode,
                    "}} assert!(entries.next().is_none(), \"{path}: extra ergo group entry\");
                    assert!({next_t}.advance()?.is_none(), \"{path}: extra tool group entry\");
                    {t} = {next_t}.parent()?; }}"
                )?;
                continue;
            }
            let ty_name = field.attribute("type");
            let ty = ty_name
                .and_then(|name| self.types.get(name).copied())
                .unwrap_or(field);
            if field.has_tag_name("data") {
                let payload = children(ty)
                    .find(|n| n.attribute("name") == Some("varData"))
                    .ok_or_else(|| format!("{path}: missing varData payload"))?;
                let bytes = if payload.attribute("characterEncoding").is_some() {
                    "data.as_bytes()"
                } else {
                    "&[data.as_bytes(), &[0, 0xff]].concat()"
                };
                writeln!(
                    self.encode,
                    "{{ let data = format!(\"{name}-{{}}\", {sample} * 13);
                    {t}.{tool_method}(DataSample::from_sample(&data, {bytes})); }}"
                )?;
                writeln!(
                    self.decode,
                    "{{ let coordinates = {t}.{tool}_decoder();
                    assert_eq!({e}.{ergo}()?, {t}.{tool}_slice(coordinates), {path:?}); }}"
                )?;
                continue;
            }
            let presence = field
                .attribute("presence")
                .or_else(|| ty.attribute("presence"));
            let constant = presence == Some("constant");
            let optional = presence == Some("optional");
            // Acting-version guards apply to message and group fields. A
            // composite's getter exposes its entire fixed layout.
            let versioned =
                !parent.has_tag_name("composite") && (versioned(field) || versioned(ty));
            let mut actual = format!("{e}.{ergo}()");
            let mut expected = format!("{t}.{tool_method}()");
            match ty.tag_name().name() {
                "composite" => {
                    let tool_getter = format!("{t}.{tool}_decoder()");
                    let tool_getter = if versioned {
                        format!(
                            "match {tool_getter} {{ tool::Either::Right(value) => value, tool::Either::Left(_) => return Err(\"{path}: tool composite absent\".into()) }}"
                        )
                    } else {
                        tool_getter
                    };
                    if optional || versioned {
                        write!(actual, ".ok_or(\"{path}: ergo composite absent\")?")?;
                    }
                    writeln!(self.encode, "{{ let mut {next_t} = {t}.{tool}_encoder();")?;
                    writeln!(
                        self.decode,
                        "{{ let mut {next_t} = {tool_getter}; let {next_e} = {actual};"
                    )?;
                    self.members(ty, &path, depth + 1)?;
                    writeln!(self.encode, "{t} = {next_t}.parent()?; }}")?;
                    writeln!(self.decode, "{t} = {next_t}.parent()?; }}")?;
                    continue;
                }
                "enum" | "set" => {
                    let is_enum = ty.has_tag_name("enum");
                    let encoding = attr(ty, "encodingType")?;
                    let primitive = match self.types.get(encoding) {
                        Some(node) => attr(*node, "primitiveType")?,
                        None => encoding,
                    };
                    let rust = rust_type(primitive)?;
                    if !constant {
                        let variants: Vec<_> = children(ty)
                            .map(|choice| choice_bits(choice, is_enum, primitive))
                            .collect::<Result<_>>()?;
                        let len = variants.len();
                        assert!(len > 0, "{path}: no enum values or set choices");
                        let raw = format!(
                            "{{ let variants: [u64; {len}] = {variants:?}; variants[{sample} % {len}] as {rust} }}"
                        );
                        let value = if is_enum {
                            format!("({raw}).into()")
                        } else {
                            let type_name = attr(ty, "name")?;
                            format!(
                                "tool::{}::{}::new({raw})",
                                tool_snake(type_name),
                                upper_first(type_name)
                            )
                        };
                        writeln!(self.encode, "{t}.{tool_method}({value});")?;
                    }
                    if versioned && !constant {
                        write!(actual, ".ok_or(\"{path}: ergo field absent\")?")?;
                    }
                    actual.push_str(".raw()");
                    if is_enum {
                        write!(expected, " as {rust}")?;
                    } else {
                        expected.push_str(".0");
                    }
                }
                "type" | "field" | "ref" => {
                    let primitive = ty
                        .attribute("primitiveType")
                        .or(ty_name)
                        .ok_or_else(|| format!("{path}: missing primitive type"))?;
                    let rust = rust_type(primitive)?;
                    let length = ty.attribute("length").map_or(Ok(1), str::parse::<usize>)?;
                    let float = matches!(primitive, "float" | "double");
                    if !constant {
                        if length > 1 {
                            let value = sample_primitive(rust, "seed + index", ty);
                            writeln!(
                                self.encode,
                                "{t}.r#{tool}_from_iter((0..{length}).map(|index| {{ let seed = {sample}; {value} }}));"
                            )?;
                        } else {
                            let value = sample_primitive(rust, &sample, ty);
                            writeln!(self.encode, "{t}.{tool_method}({value});")?;
                        }
                    }
                    if constant
                        && primitive == "char"
                        && ty.text().is_some_and(|text| text.trim().len() > 1)
                    {
                        actual.push_str(".as_bytes()");
                    }
                    if versioned && !constant && !optional && length == 1 {
                        expected = format!("Some({expected})");
                    }
                    if float && length == 1 {
                        if (versioned && !constant) || optional {
                            write!(actual, ".map({rust}::to_bits)")?;
                            write!(expected, ".map({rust}::to_bits)")?;
                        } else {
                            actual.push_str(".to_bits()");
                            expected.push_str(".to_bits()");
                        }
                    }
                }
                tag => return Err(format!("{path}: unexpected type {tag}").into()),
            }
            writeln!(
                self.decode,
                "assert_eq!({actual}, {expected}, \"{path} (seed {{seed}})\");"
            )?;
        }
        Ok(())
    }
}

fn children<'a, 'xml>(node: Node<'a, 'xml>) -> impl Iterator<Item = Node<'a, 'xml>> {
    node.children().filter(Node::is_element)
}

fn attr<'a>(node: Node<'a, '_>, name: &str) -> Result<&'a str> {
    node.attribute(name)
        .ok_or_else(|| format!("{} lacks {name}", node.tag_name().name()).into())
}

fn versioned(node: Node<'_, '_>) -> bool {
    node.attribute("sinceVersion").is_some_and(|v| v != "0")
}

fn choice_bits(choice: Node<'_, '_>, is_enum: bool, primitive: &str) -> Result<u64> {
    let value = choice
        .text()
        .ok_or("missing enum value or set choice")?
        .trim();
    if !is_enum {
        return 1u64
            .checked_shl(value.parse()?)
            .ok_or_else(|| format!("invalid choice bit {value}").into());
    }
    if primitive == "char" {
        let [byte] = value.as_bytes() else {
            return Err(format!("expected a single byte for enum value {value:?}").into());
        };
        return Ok(u64::from(*byte));
    }
    if value.starts_with('-') {
        Ok(value.parse::<i64>()?.cast_unsigned())
    } else {
        Ok(value.parse()?)
    }
}

fn rust_type(primitive: &str) -> Result<&'static str> {
    Ok(match primitive {
        "char" | "uint8" => "u8",
        "int8" => "i8",
        "uint16" => "u16",
        "int16" => "i16",
        "uint32" => "u32",
        "int32" => "i32",
        "uint64" => "u64",
        "int64" => "i64",
        "float" => "f32",
        "double" => "f64",
        _ => return Err(format!("unknown primitive {primitive}").into()),
    })
}

fn sample_primitive(rust: &str, sample: &str, ty: Node<'_, '_>) -> String {
    if let Some(min) = ty.attribute("minValue") {
        return format!("{min}_{rust}");
    }
    match rust {
        "u8" => format!("b'A' + (({sample}) % 26) as u8"),
        "i8" => format!("((({sample}) % 99) as i8) + 1"),
        "f32" | "f64" => format!("-((({sample}) as {rust}) + 0.25)"),
        // Use distinct high and low bytes so the 16-bit cases expose byte swaps.
        _ => format!("((({sample}) % 113 + 1) * 263) as {rust}"),
    }
}

fn upper_first(name: &str) -> String {
    format!("{}{}", name[..1].to_ascii_uppercase(), &name[1..])
}

fn ergo_method(name: &str) -> String {
    let mut out = String::new();
    let mut previous_lower = false;
    for c in name.chars() {
        if c.is_ascii_uppercase() && previous_lower {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
        previous_lower = !c.is_ascii_uppercase() && c != '_';
    }
    if out == "_" {
        return "underscore".into();
    }
    if syn::parse_str::<syn::Ident>(&out).is_err() || matches!(out.as_str(), "gen" | "union") {
        out.push('_');
    }
    out
}

fn tool_method(name: &str) -> String {
    match name {
        "_" => "underscore_field".into(),
        "super" => "super_field".into(),
        _ => format!("r#{name}"),
    }
}

// sbe-tool's Rust backend uses different acronym and digit boundaries.
fn tool_snake(name: &str) -> String {
    let acronym_end = name
        .bytes()
        .position(|c| !(c.is_ascii_uppercase() || c.is_ascii_digit()));
    let mut name = name.to_owned();
    if let Some(end) = acronym_end.filter(|&end| end > 2 && name.as_bytes()[end] != b'_') {
        name[..end - 1].make_ascii_lowercase();
    }
    name[..1].make_ascii_lowercase();
    let mut previous = b'\0';
    let mut start = 0;
    let mut out = String::new();
    for (index, c) in name.bytes().enumerate() {
        let boundary = if c.is_ascii_uppercase() {
            previous.is_ascii_digit()
                || !previous.is_ascii_uppercase() && index - start > 1 && previous != b'_'
        } else if c.is_ascii_digit() {
            !previous.is_ascii_digit() && index - start > 1 && previous != b'_'
        } else {
            c != b'_'
                && (previous.is_ascii_uppercase() || previous.is_ascii_digit())
                && index - start > 1
        };
        if boundary {
            out.push('_');
            out.push_str(&tool_snake(&name[index..]));
            break;
        }
        if c == b'_' {
            start = index + 1;
        }
        out.push(char::from(c.to_ascii_lowercase()));
        previous = c;
    }
    out
}
