//! A schema split over files: an include is looked for in one place, and every
//! error and warning names the file and line it is about.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use ergo_sbe::{IncludeCause, ParseError, SchemaSource, parse};
use miette::Diagnostic;

const HEADER: &str = r#"<composite name="messageHeader">
  <type name="blockLength" primitiveType="uint16"/>
  <type name="templateId" primitiveType="uint16"/>
  <type name="schemaId" primitiveType="uint16"/>
  <type name="version" primitiveType="uint16"/>
</composite>"#;

/// A folder of schema files, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new(files: &[(&str, String)]) -> std::io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = Self(std::env::temp_dir().join(format!(
            "ergo_sbe_location_{}_{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )));
        std::fs::create_dir_all(&dir.0)?;
        for (name, text) in files {
            std::fs::write(dir.0.join(name), text)?;
        }
        Ok(dir)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn root(includes: &[&str], message: &str) -> String {
    let includes = includes
        .iter()
        .map(|href| format!("  <include href=\"{href}\"/>\n"))
        .collect::<Vec<_>>()
        .concat();
    format!(
        "<messageSchema package=\"t\" id=\"1\" version=\"1\">\n{includes}<types>{HEADER}</types>\n\
         <message name=\"M\" id=\"1\">{message}</message>\n</messageSchema>"
    )
}

fn parse_error(path: &Path) -> Result<ParseError, Box<dyn Error>> {
    match parse(SchemaSource::file(path)) {
        Err(error) => Ok(error),
        Ok(_) => Err("the schema must be refused".into()),
    }
}

/// `file name:line` of the first label, as a report shows it.
fn place(error: &ParseError) -> Result<String, Box<dyn Error>> {
    let label = error
        .labels()
        .and_then(|mut labels| labels.next())
        .ok_or_else(|| format!("no place marked: {error}"))?;
    let source = error.source_code().ok_or("no source text")?;
    let contents = source
        .read_span(label.inner(), 0, 0)
        .map_err(|e| format!("{e:?}"))?;
    let name = Path::new(contents.name().ok_or("unnamed source")?)
        .file_name()
        .ok_or("no file name")?
        .to_string_lossy()
        .into_owned();
    Ok(format!("{name}:{}", contents.line() + 1))
}

#[test]
#[allow(clippy::too_many_lines)] // one table of cases
fn an_error_names_the_file_and_line_it_is_in() -> Result<(), Box<dyn Error>> {
    let field = r#"<field name="f" id="1" type="uint8"/>"#;
    let types = |body: &str| format!("<types>\n{body}\n</types>");
    let cases = [
        (
            "a bad type in an include",
            vec![
                ("root.xml", root(&["common.xml"], field)),
                (
                    "common.xml",
                    types("<type name=\"A\" primitiveType=\"uint8\"/>\n<type name=\"B\" primitiveType=\"nope\"/>"),
                ),
            ],
            "common.xml:3",
        ),
        (
            "malformed XML in an include",
            vec![
                ("root.xml", root(&["common.xml"], field)),
                ("common.xml", types("\n\n<type name=\"A\" </oops>")),
            ],
            "common.xml:4",
        ),
        (
            "a bad type in the include of an include",
            vec![
                ("root.xml", root(&["mid.xml"], field)),
                (
                    "mid.xml",
                    "<messageSchema>\n\n<include href=\"leaf.xml\"/>\n</messageSchema>".into(),
                ),
                ("leaf.xml", types("<type name=\"B\" primitiveType=\"nope\"/>")),
            ],
            "leaf.xml:2",
        ),
        (
            "an include that an include cannot find",
            vec![
                ("root.xml", root(&["mid.xml"], field)),
                (
                    "mid.xml",
                    "<messageSchema>\n\n<include href=\"gone.xml\"/>\n</messageSchema>".into(),
                ),
            ],
            "mid.xml:3",
        ),
        (
            "a composite that waits for a type of a later include",
            vec![
                ("root.xml", root(&["first.xml", "second.xml"], field)),
                (
                    "first.xml",
                    types(
                        "<composite name=\"C\">\n<ref name=\"a\" type=\"Later\"/>\n\
                         <type name=\"b\" primitiveType=\"nope\"/>\n</composite>",
                    ),
                ),
                (
                    "second.xml",
                    types("<composite name=\"Later\"><type name=\"x\" primitiveType=\"uint8\"/></composite>"),
                ),
            ],
            "first.xml:4",
        ),
        (
            "a type no file declares",
            vec![
                ("root.xml", root(&["common.xml"], field)),
                (
                    "common.xml",
                    types("<composite name=\"C\">\n<ref name=\"a\" type=\"Gone\"/>\n</composite>"),
                ),
            ],
            "common.xml:3",
        ),
        (
            "overlapping members of an included composite",
            vec![
                ("root.xml", root(&["common.xml"], field)),
                (
                    "common.xml",
                    types(
                        "<composite name=\"C\">\n<type name=\"a\" primitiveType=\"uint32\"/>\n\
                         <type name=\"b\" primitiveType=\"uint16\" offset=\"2\"/>\n</composite>",
                    ),
                ),
            ],
            "common.xml:4",
        ),
        (
            "an included header without a version",
            vec![
                (
                    "root.xml",
                    "<messageSchema package=\"t\" id=\"1\"><include href=\"common.xml\"/></messageSchema>"
                        .into(),
                ),
                (
                    "common.xml",
                    types(
                        "\n<composite name=\"messageHeader\">\n\
                         <type name=\"blockLength\" primitiveType=\"uint16\"/>\n</composite>",
                    ),
                ),
            ],
            "common.xml:3",
        ),
        (
            "overlapping fields of a message in the root file",
            vec![(
                "root.xml",
                root(
                    &[],
                    "\n<field name=\"a\" id=\"1\" type=\"uint32\"/>\n\
                     <field name=\"b\" id=\"2\" type=\"uint16\" offset=\"2\"/>",
                ),
            )],
            "root.xml:10",
        ),
    ];
    for (what, files, expected) in cases {
        let dir = Dir::new(&files)?;
        let error = parse_error(&dir.file("root.xml"))?;
        assert_eq!(place(&error)?, expected, "{what}: {error}");
        // A log line shows the text only.
        assert!(
            error.to_string().contains(&format!("{expected}:")),
            "{what}: the text must say {expected}: {error}"
        );
    }
    Ok(())
}

#[test]
fn an_error_in_a_type_from_a_shared_schema_names_the_shared_file() -> Result<(), Box<dyn Error>> {
    let dir = Dir::new(&[(
        "common.xml",
        format!(
            "<messageSchema package=\"c\" id=\"2\" version=\"3\"><types>{HEADER}\n\
             <type name=\"Qty\" primitiveType=\"uint8\"/>\n\
             <composite name=\"Leg\">\n<ref name=\"qty\" type=\"Qty\" sinceVersion=\"3\"/>\n\
             </composite></types></messageSchema>"
        ),
    )])?;
    let shared = parse(SchemaSource::file(dir.file("common.xml")))?;
    let consumer = "<messageSchema package=\"t\" id=\"1\" version=\"1\">\
         <message name=\"M\" id=\"1\"><field name=\"leg\" id=\"1\" type=\"Leg\"/></message></messageSchema>";
    let Err(error) = parse(SchemaSource::xml(consumer).with_shared(&shared)) else {
        return Err("version 3 of Leg is past the consumer's version 1".into());
    };
    assert_eq!(place(&error)?, "common.xml:9", "{error}");
    Ok(())
}

const WARN_ROOT: &str = "ERGO_SBE_WARN_ROOT";

/// Runs itself again to read the warnings from standard error.
#[test]
fn a_warning_names_the_file_and_line_it_is_in() -> Result<(), Box<dyn Error>> {
    if let Some(root) = std::env::var_os(WARN_ROOT) {
        parse(SchemaSource::file(PathBuf::from(root)))?;
        return Ok(());
    }
    // The same text at the same place in two files: two warnings.
    let types = |name: &str| {
        format!(
            "<types>\n<composite name=\"{name}\">\n\
             <type name=\"a\" primitiveType=\"uint8\" nullValue=\"9\"/>\n</composite></types>"
        )
    };
    let dir = Dir::new(&[
        (
            "root.xml",
            root(
                &["one.xml", "two.xml"],
                r#"<field name="f" id="1" type="uint8"/>"#,
            ),
        ),
        ("one.xml", types("One")),
        ("two.xml", types("Two")),
    ])?;
    let out = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "a_warning_names_the_file_and_line_it_is_in",
            "--nocapture",
        ])
        .env(WARN_ROOT, dir.file("root.xml"))
        .output()?;
    let text = String::from_utf8(out.stderr)?;
    assert!(out.status.success(), "{text}");
    for expected in ["one.xml:3:1: warning", "two.xml:3:1: warning"] {
        assert!(text.contains(expected), "{expected} missing in:\n{text}");
    }
    Ok(())
}

/// A null, range or length on a `<field>` changes nothing, as in sbe-tool, so
/// each one gets a warning that says where it belongs.
#[test]
fn an_attribute_a_field_ignores_gets_a_warning() -> Result<(), Box<dyn Error>> {
    if let Some(root) = std::env::var_os(WARN_ROOT) {
        parse(SchemaSource::file(PathBuf::from(root)))?;
        return Ok(());
    }
    let dir = Dir::new(&[(
        "root.xml",
        root(
            &[],
            "\n<field name=\"qty\" id=\"1\" type=\"uint16\" presence=\"optional\" nullValue=\"0\"/>\n\
             <field name=\"code\" id=\"2\" type=\"char\" length=\"8\" minValue=\"zz\" maxValue=\"zz\"/>\n\
             <field name=\"plain\" id=\"3\" type=\"char\"/>",
        ),
    )])?;
    let out = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "an_attribute_a_field_ignores_gets_a_warning",
            "--nocapture",
        ])
        .env(WARN_ROOT, dir.file("root.xml"))
        .output()?;
    let text = String::from_utf8(out.stderr)?;
    assert!(out.status.success(), "{text}");
    for (line, attribute, field) in [
        (9, "nullValue", "qty"),
        (10, "length", "code"),
        (10, "minValue", "code"),
        (10, "maxValue", "code"),
    ] {
        let expected =
            format!("root.xml:{line}:1: warning: `{attribute}` on field '{field}' has no effect");
        assert!(text.contains(&expected), "{expected} missing in:\n{text}");
    }
    assert_eq!(text.matches("warning").count(), 4, "{text}");
    Ok(())
}

#[test]
fn an_include_is_looked_for_only_next_to_the_file_that_names_it() -> Result<(), Box<dyn Error>> {
    // This name exists in `tests/fixtures/schemas`, seen from the package root.
    let href = "common-types.xml";
    let field = r#"<field name="f" id="1" type="uint8"/>"#;
    let dir = Dir::new(&[("root.xml", root(&[href], field))])?;
    let error = parse_error(&dir.file("root.xml"))?;
    let ParseError::Include {
        attempted,
        cause: IncludeCause::NotFound,
        ..
    } = &error
    else {
        return Err(format!("expected Include/NotFound, got: {error}").into());
    };
    let looked_for = dir.file(href);
    assert_eq!(attempted, std::slice::from_ref(&looked_for));
    let text = error.to_string();
    assert!(text.contains(&looked_for.display().to_string()), "{text}");
    Ok(())
}

#[test]
fn inline_xml_refuses_a_relative_include_and_says_what_to_do() -> Result<(), Box<dyn Error>> {
    let field = r#"<field name="f" id="1" type="uint8"/>"#;
    let xml = root(&["common-types.xml"], field);
    let Err(error) = parse(SchemaSource::xml(&xml)) else {
        return Err("inline XML has no folder to look in".into());
    };
    let text = error.to_string();
    assert!(text.contains("common-types.xml"), "{text}");
    assert!(text.contains("SchemaSource::file"), "{text}");

    // An absolute path needs no folder.
    let dir = Dir::new(&[(
        "types.xml",
        r#"<types><type name="Qty" primitiveType="uint8"/></types>"#.into(),
    )])?;
    let types = dir.file("types.xml");
    let xml = root(
        &[&types.display().to_string()],
        r#"<field name="f" id="1" type="Qty"/>"#,
    );
    parse(SchemaSource::xml(&xml))?;
    Ok(())
}

/// A wrong length or count member is the fault of the include that declares
/// it, not of the message that uses it.
#[test]
#[allow(clippy::too_many_lines)] // one table of cases
fn an_error_points_at_the_element_at_fault() -> Result<(), Box<dyn Error>> {
    let field = r#"<field name="f" id="1" type="uint8"/>"#;
    let one_file = |attributes: &str| {
        vec![(
            "root.xml",
            root(&[], field).replacen("version=\"1\"", &format!("version=\"1\" {attributes}"), 1),
        )]
    };
    let include = |types: &str, message: &str| {
        vec![
            ("root.xml", root(&["common.xml"], message)),
            ("common.xml", format!("<types>\n{types}\n</types>")),
        ]
    };
    let data = r#"<data name="d" id="1" type="Text"/>"#;
    let group = r#"<group name="g" id="1" dimensionType="Dim"><field name="f" id="2" type="uint8"/></group>"#;
    let cases = [
        (
            "byte order",
            one_file("byteOrder=\"middle\""),
            "root.xml:1",
            "byteOrder",
        ),
        (
            "header",
            one_file("headerType=\"gone\""),
            "root.xml:1",
            "gone",
        ),
        (
            "var-data length",
            include(
                "<composite name=\"Text\">\n<type name=\"length\" primitiveType=\"int8\"/>\n\
                 <type name=\"varData\" primitiveType=\"uint8\" length=\"0\"/>\n</composite>",
                data,
            ),
            "common.xml:3",
            "Text.length",
        ),
        (
            "var-data payload",
            include(
                "<composite name=\"Text\">\n<type name=\"length\" primitiveType=\"uint8\"/>\n\
                 <type name=\"varData\" primitiveType=\"int64\" length=\"0\"/>\n</composite>",
                data,
            ),
            "common.xml:4",
            "Text.varData",
        ),
        (
            "group count",
            include(
                "<composite name=\"Dim\">\n<type name=\"blockLength\" primitiveType=\"uint16\"/>\n\
                 <type name=\"numInGroup\" primitiveType=\"int8\"/>\n</composite>",
                group,
            ),
            "common.xml:4",
            "Dim.numInGroup",
        ),
        (
            "group overlap",
            include(
                "<composite name=\"Dim\">\n<type name=\"blockLength\" primitiveType=\"uint16\"/>\n\
                 <type name=\"numInGroup\" primitiveType=\"uint8\" offset=\"1\"/>\n</composite>",
                group,
            ),
            "common.xml:4",
            "overlaps",
        ),
        (
            "a missing type behind another type",
            include(
                "<composite name=\"A\">\n<ref name=\"b\" type=\"B\"/>\n</composite>\n\
                 <composite name=\"B\">\n<ref name=\"c\" type=\"Missing\"/>\n</composite>",
                field,
            ),
            "common.xml:6",
            "Missing: ref type not found",
        ),
        (
            "a cycle that starts behind another type",
            include(
                "<composite name=\"A\">\n<ref name=\"b\" type=\"B\"/>\n</composite>\n\
                 <composite name=\"B\">\n<ref name=\"c\" type=\"C\"/>\n</composite>\n\
                 <composite name=\"C\">\n<ref name=\"b\" type=\"B\"/>\n</composite>",
                field,
            ),
            "common.xml:9",
            "B: ref types cannot create circular dependencies",
        ),
    ];
    let mut wrong = Vec::new();
    for (what, files, expected, says) in cases {
        let dir = Dir::new(&files)?;
        let error = parse_error(&dir.file("root.xml"))?;
        let found = place(&error).unwrap_or_else(|why| why.to_string());
        if found != expected || !error.to_string().contains(says) {
            wrong.push(format!(
                "{what}: expected {expected} and {says:?}, got {found}: {error}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    Ok(())
}

/// The part of `xml` that the first label of its error marks, and the error.
fn marked(xml: &str) -> Result<(&str, String), Box<dyn Error>> {
    let Err(error) = parse(SchemaSource::xml(xml)) else {
        return Err("the schema must be refused".into());
    };
    let label = error
        .labels()
        .and_then(|mut labels| labels.next())
        .ok_or("no place marked")?;
    let part = xml
        .get(label.offset()..label.offset() + label.len())
        .ok_or("the label is outside the text")?;
    Ok((part, error.to_string()))
}

/// A first schema often lacks these two, or has them under another spelling.
#[test]
fn a_composite_the_format_needs_is_reported_as_missing() -> Result<(), Box<dyn Error>> {
    let field = r#"<field name="f" id="1" type="uint8"/>"#;
    let group = format!("<group name=\"levels\" id=\"2\">\n{field}\n</group>");
    let without_header = root(&[], field).replace(HEADER, "");
    let without_dimension = root(&[], &group);
    let cases = [
        (
            &without_header,
            r#"<messageSchema package="t" id="1" version="1">"#,
            "messageHeader",
            "MessageHeader",
            [
                "blockLength, templateId, schemaId and version",
                "`headerType`",
            ],
        ),
        (
            &without_dimension,
            r#"<group name="levels" id="2">"#,
            "groupSizeEncoding",
            "GroupSizeEncoding",
            ["blockLength and numInGroup", "`dimensionType`"],
        ),
    ];
    for (xml, tag, name, other, says) in cases {
        let (part, error) = marked(xml)?;
        assert_eq!(part, tag, "{error}");
        assert!(
            error.contains(&format!("it has no composite {name}: ")),
            "{error}"
        );
        assert!(!error.contains("did you mean"), "{error}");
        let add = format!("add `<composite name=\"{name}\">`");
        for says in says.into_iter().chain([add.as_str()]) {
            assert!(error.contains(says), "{says} missing in: {error}");
        }
        let other_spelling = xml.replace(
            "<types>",
            &format!("<types><composite name=\"{other}\"><type name=\"a\" primitiveType=\"uint8\"/></composite>"),
        );
        let (_, error) = marked(&other_spelling)?;
        let hint = format!("(did you mean `{other}`?)");
        assert!(error.contains(&hint), "{hint} missing in: {error}");
        // The name is taken by another kind of type: a second one is no way out.
        let of_another_kind = xml.replace(
            "<types>",
            &format!("<types><type name=\"{name}\" primitiveType=\"uint32\"/>"),
        );
        let (_, error) = marked(&of_another_kind)?;
        assert!(
            error.contains("replace the `<type>` of that name"),
            "{error}"
        );
    }
    Ok(())
}

/// A report shows the lines it marks: of a message, only the opening tag.
#[test]
fn an_element_with_children_is_marked_by_its_opening_tag() -> Result<(), Box<dyn Error>> {
    let field = r#"<field name="f" id="1" type="uint8"/>"#;
    let xml = root(&[], field).replace(
        "</messageSchema>",
        &format!("<message name=\"M\" id=\"2\">\n{field}\n</message></messageSchema>"),
    );
    let (part, error) = marked(&xml)?;
    assert_eq!(part, r#"<message name="M" id="2">"#, "{error}");
    // A value is part of what is wrong with it.
    let value = r#"<validValue name="Big">300</validValue>"#;
    let xml = root(&[], field).replace(
        "</types>",
        &format!("<enum name=\"E\" encodingType=\"uint8\">{value}</enum></types>"),
    );
    let (part, error) = marked(&xml)?;
    assert_eq!(part, value, "{error}");
    Ok(())
}

#[test]
fn an_xsd_error_points_at_the_element_at_fault() -> Result<(), Box<dyn Error>> {
    let dir = Dir::new(&[(
        "root.xml",
        root(
            &[],
            "\n<field name=\"f\" id=\"1\" type=\"uint8\"/>\n<field name=\"g\" id=\"2\" type=\"uint8\" colour=\"red\"/>",
        ),
    )])?;
    let source = SchemaSource::file(dir.file("root.xml")).with_xsd_validation();
    let Err(error) = parse(source) else {
        return Err("`colour` is not in the XSD".into());
    };
    assert!(error.to_string().contains("colour"), "{error}");
    assert_eq!(place(&error)?, "root.xml:10", "{error}");
    Ok(())
}

#[test]
fn a_column_counts_characters() -> Result<(), Box<dyn Error>> {
    let dir = Dir::new(&[(
        "root.xml",
        root(
            &[],
            "\n<!-- prix négocié --><field name=\"f\" id=\"1\" type=\"nope\"/>",
        ),
    )])?;
    let text = parse_error(&dir.file("root.xml"))?.to_string();
    assert!(text.ends_with("root.xml:9:22)"), "{text}");
    Ok(())
}

/// Cargo rebuilds when an absolute include of inline XML changes.
#[test]
fn inline_xml_lists_its_includes_as_sources() -> Result<(), Box<dyn Error>> {
    let leaf = r#"<types><type name="Qty" primitiveType="uint8"/></types>"#;
    let mid = r#"<messageSchema><include href="leaf.xml"/></messageSchema>"#;
    let dir = Dir::new(&[("mid.xml", mid.into()), ("leaf.xml", leaf.into())])?;
    let xml = root(
        &[&dir.file("mid.xml").display().to_string()],
        r#"<field name="f" id="1" type="Qty"/>"#,
    );
    let sources = parse(SchemaSource::xml(&xml))?.sources;
    let expected = [
        dir.file("leaf.xml").canonicalize()?,
        dir.file("mid.xml").canonicalize()?,
    ];
    assert_eq!(sources, expected);
    Ok(())
}
