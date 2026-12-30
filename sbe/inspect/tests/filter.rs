//! The `sbe-inspect` filter (spec 7): passthrough (T9), log lines (T10),
//! terminal escaping (T11), streaming, and the raw spans passthrough relies on.

mod common;

use std::error::Error;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use common::{BEGIN, END, TestResult, aeron_frame, car_sample, order_sample, repo, schema_paths};
use ergo_sbe_inspect::filter::{self, Format, Input, Options, Outcome};
use ergo_sbe_inspect::{Catalogue, Framing, Inspector, Reading};
use proptest::prelude::*;

fn car_xml() -> PathBuf {
    repo().join("sbe/tests/fixtures/schemas/car.xml")
}

fn exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_sbe-inspect"))
}

/// Run the binary with `args`, `stdin` written from a thread.
fn cli(args: &[&std::ffi::OsStr], stdin: &[u8]) -> Result<Output, Box<dyn Error>> {
    let mut child = Command::new(exe())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut pipe = child.stdin.take().ok_or("no stdin")?;
    let data = stdin.to_vec();
    let writer = std::thread::spawn(move || pipe.write_all(&data));
    let output = child.wait_with_output()?;
    writer.join().map_err(|_| "writer thread")??;
    Ok(output)
}

fn os(s: &str) -> &std::ffi::OsStr {
    std::ffi::OsStr::new(s)
}

fn loading_dir(name: &str) -> Result<PathBuf, Box<dyn Error>> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("schema-loading-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn loading_xml(types: &str, messages: &str) -> String {
    format!(
        r#"<messageSchema package="demo" id="9" version="0">
        <types><composite name="messageHeader">
          <type name="blockLength" primitiveType="uint16"/>
          <type name="templateId" primitiveType="uint16"/>
          <type name="schemaId" primitiveType="uint16"/>
          <type name="version" primitiveType="uint16"/>
        </composite>{types}</types>
        {messages}</messageSchema>"#
    )
}

/// `sbe-inspect SCHEMA FILE` is the first thing most people type; the file is
/// read as a schema, so the refusal has to say where the bytes go.
#[test]
fn a_data_file_given_as_an_argument_is_pointed_to_standard_input() -> TestResult {
    let hint = "sbe-inspect SCHEMA < FILE";
    let hex = loading_dir("data-argument")?.join("car.hex");
    std::fs::write(&hex, "29000100010001 00\n")?;
    let bin = repo().join("sbe/inspect/tests/book/car.bin");
    for data in [bin.as_os_str(), hex.as_os_str()] {
        let out = cli(&[car_xml().as_os_str(), data], b"")?;
        let err = String::from_utf8(out.stderr)?;
        assert_eq!(out.status.code(), Some(2), "{err}");
        assert!(err.contains(hint), "{err}");
    }
    // A schema that is wrong is only that.
    let wrong = repo().join("sbe/tests/fixtures/schemas/invalid-type-ref.xml");
    let out = cli(&[wrong.as_os_str()], b"")?;
    let err = String::from_utf8(out.stderr)?;
    assert_eq!(out.status.code(), Some(2), "{err}");
    assert!(!err.contains(hint), "{err}");
    Ok(())
}

#[test]
fn schema_loading_duplicate_field_preserves_following_offset() -> TestResult {
    let path = loading_dir("field")?.join("schema.xml");
    std::fs::write(
        &path,
        loading_xml(
            "",
            r#"<message name="Ping" id="1">
            <field name="seq" id="1" type="uint8"/>
            <field name="seq" id="2" type="uint16"/>
            <field name="next" id="3" type="uint8"/>
            </message>"#,
        ),
    )?;
    assert_eq!(cli(&[path.as_os_str()], b"")?.status.code(), Some(2));
    let bytes = [4, 0, 1, 0, 9, 0, 0, 0, 7, 99, 99, 42];
    let out = cli(
        &[os("--lenient"), path.as_os_str(), os("--input=bin")],
        &bytes,
    )?;
    let err = String::from_utf8(out.stderr)?;
    assert!(out.status.success(), "{err}");
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(
        err.contains("kept") && err.contains("seq") && err.contains("Ping"),
        "{err}"
    );
    let decoded = String::from_utf8(out.stdout)?;
    assert!(
        decoded.contains("seq: 7") && decoded.contains("next: 42"),
        "{decoded}"
    );
    assert_eq!(decoded.matches("seq:").count(), 1, "{decoded}");
    Ok(())
}

#[test]
fn schema_loading_duplicate_ids_and_types_keep_equivalent_first() -> TestResult {
    let path = loading_dir("id")?.join("schema.xml");
    let types = r#"<type name="Seq" primitiveType="uint8"/>
        <type primitiveType="uint8" name="Seq"/>"#;
    let msg = r#"<message name="Ping" id="1"><field name="seq" id="1" type="Seq"/></message>"#;
    let messages = format!("{msg}{}", msg.replace("Ping", "Copy"));
    for (label, ty, msg) in [
        ("Seq", types, msg),
        (
            "Ping",
            r#"<type name="Seq" primitiveType="uint8"/>"#,
            &messages,
        ),
    ] {
        std::fs::write(&path, loading_xml(ty, msg))?;
        let strict = cli(&[path.as_os_str()], b"")?;
        assert_eq!(strict.status.code(), Some(2));
        assert!(String::from_utf8(strict.stderr)?.contains("duplicate"));
        let out = cli(
            &[os("--lenient"), path.as_os_str(), os("--input=bin")],
            &[1, 0, 1, 0, 9, 0, 0, 0, 7],
        )?;
        let err = String::from_utf8(out.stderr)?;
        assert!(out.status.success(), "{err}");
        assert_eq!(err.lines().count(), 1, "{err}");
        assert!(err.contains("kept") && err.contains(label), "{err}");
        assert!(String::from_utf8(out.stdout)?.contains("Ping { seq: 7 }"));
    }
    Ok(())
}

#[test]
fn schema_loading_duplicate_field_id_with_shared_offset_keeps_first() -> TestResult {
    let path = loading_dir("shared-slot")?.join("schema.xml");
    let field = r#"<field name="seq" id="1" type="uint8" offset="0"/>"#;
    let message = format!(r#"<message name="Ping" id="1">{field}{field}</message>"#);
    std::fs::write(&path, loading_xml("", &message))?;
    assert_eq!(cli(&[path.as_os_str()], b"")?.status.code(), Some(2));
    let out = cli(
        &[os("--lenient"), path.as_os_str(), os("--input=bin")],
        &[1, 0, 1, 0, 9, 0, 0, 0, 7],
    )?;
    let err = String::from_utf8(out.stderr)?;
    assert!(out.status.success(), "{err}");
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(err.contains("kept") && err.contains("seq"), "{err}");
    assert!(String::from_utf8(out.stdout)?.contains("Ping { seq: 7 }"));
    Ok(())
}

#[test]
fn schema_loading_lenient_rejects_unsafe_definitions() -> TestResult {
    let path = loading_dir("unsafe")?.join("schema.xml");
    let first = r#"<message name="Ping" id="1"><field name="seq" id="1" type="uint8"/></message>"#;
    for (types, messages, why) in [
        (
            "",
            format!(
                "{first}{}",
                first.replace("Ping", "Copy").replace("uint8", "uint16")
            ),
            "conflicting template id",
        ),
        (
            r#"<type name="T" primitiveType="uint8"/><type name="T" primitiveType="uint16"/>"#,
            first.into(),
            "conflicting type",
        ),
        (
            "",
            first.replace("type=\"uint8\"/", "type=\"unknown\"/"),
            "unknown",
        ),
    ] {
        std::fs::write(&path, loading_xml(types, &messages))?;
        let out = cli(&[os("--lenient"), path.as_os_str()], b"")?;
        assert_eq!(out.status.code(), Some(2));
        let err = String::from_utf8(out.stderr)?;
        assert!(
            !err.contains("unknown option") && err.contains(why),
            "{err}"
        );
    }
    Ok(())
}

#[test]
fn schema_loading_directory_recurses_filters_and_reports_in_order() -> TestResult {
    let dir = loading_dir("tree")?;
    let nested = dir.join("nested");
    std::fs::create_dir_all(&nested)?;
    for file in ["z-schema.xml", "nested/a-schema.xml", "nested/ignored.xml"] {
        std::fs::copy(car_xml(), dir.join(file))?;
    }
    std::fs::write(dir.join("a-schema.xml"), "<messageSchema")?;
    std::fs::write(
        dir.join("other-schema.xml"),
        "<project><messageSchema/></project>",
    )?;
    let flags = [
        os("--schema-dir"),
        dir.as_os_str(),
        os("--glob=*-schema.xml"),
    ];
    let flat = cli(&[flags.as_slice(), &[os("--lenient")]].concat(), b"")?;
    let err = String::from_utf8(flat.stderr)?;
    assert!(flat.status.success(), "{err}");
    assert!(
        err.contains("z-schema.xml") && !err.contains("nested/"),
        "{err}"
    );
    let recursive = [flags.as_slice(), &[os("--recursive")]].concat();
    let strict = cli(&recursive, b"")?;
    assert_eq!(strict.status.code(), Some(2));
    assert!(String::from_utf8(strict.stderr)?.contains("a-schema.xml"));
    let lenient = cli(&[recursive.as_slice(), &[os("--lenient")]].concat(), b"")?;
    let err = String::from_utf8(lenient.stderr)?;
    assert!(lenient.status.success(), "{err}");
    let lines: Vec<_> = err.lines().collect();
    assert_eq!(lines.len(), 3, "{err}");
    assert!(
        lines[0].contains("skipped") && lines[0].contains("a-schema.xml"),
        "{err}"
    );
    assert!(
        lines[1].contains("loaded") && lines[1].contains("nested/a-schema.xml"),
        "{err}"
    );
    assert!(
        lines[2].contains("loaded") && lines[2].contains("z-schema.xml"),
        "{err}"
    );
    Ok(())
}

#[test]
fn schema_loading_directory_expansion_budget_is_per_file() -> TestResult {
    let dir = loading_dir("expansion-per-file")?;
    let fixtures = repo().join("sbe/tests/fixtures/schemas");
    let names = [
        "FixBinary.xml",
        "binance_spot_3_5.xml",
        "cme_templates_FixBinary.xml",
        "ilinkbinary.xml",
    ];
    for name in names {
        std::fs::copy(fixtures.join(name), dir.join(name))?;
    }
    for lenient in [false, true] {
        let mut args = vec![os("--schema-dir"), dir.as_os_str()];
        if lenient {
            args.push(os("--lenient"));
        }
        let out = cli(&args, b"")?;
        let err = String::from_utf8(out.stderr)?;
        assert!(out.status.success(), "{err}");
        for name in names {
            assert!(
                err.lines()
                    .any(|line| line.starts_with("sbe-inspect: loaded ") && line.ends_with(name)),
                "{err}"
            );
        }
    }
    Ok(())
}

#[test]
fn schema_loading_lenient_accepts_explicit_file_with_include() -> TestResult {
    let path = repo().join("sbe/tests/fixtures/schemas/example-schema.xml");
    let strict = cli(&[path.as_os_str()], b"")?;
    assert!(
        strict.status.success(),
        "{}",
        String::from_utf8(strict.stderr)?
    );
    let lenient = cli(&[path.as_os_str(), os("--lenient")], b"")?;
    assert!(
        lenient.status.success(),
        "{}",
        String::from_utf8(lenient.stderr)?
    );
    Ok(())
}

#[test]
fn schema_loading_lenient_accepts_explicit_file_over_four_mib() -> TestResult {
    let path = loading_dir("large-explicit")?.join("car.xml");
    let mut xml = std::fs::read_to_string(car_xml())?;
    xml.push_str(&" ".repeat(4 << 20));
    std::fs::write(&path, &xml)?;
    let strict = cli(&[path.as_os_str()], b"")?;
    assert!(
        strict.status.success(),
        "{}",
        String::from_utf8(strict.stderr)?
    );
    let lenient = cli(&[path.as_os_str(), os("--lenient")], b"")?;
    assert!(
        lenient.status.success(),
        "{}",
        String::from_utf8(lenient.stderr)?
    );
    let catalogue = Catalogue::builder()
        .lenient(true)
        .xml("inline", &xml)?
        .build()?;
    assert_eq!(catalogue.schemas().count(), 1);
    Ok(())
}

#[test]
fn schema_loading_directory_counts_only_schema_roots() -> TestResult {
    let dir = loading_dir("schema-roots")?;
    for n in 0..162 {
        std::fs::write(
            dir.join(format!("{n:03}.xml")),
            "<project><messageSchema/></project>",
        )?;
    }
    std::fs::copy(car_xml(), dir.join("z-car.xml"))?;
    let out = cli(&[os("--schema-dir"), dir.as_os_str()], b"")?;
    let err = String::from_utf8(out.stderr)?;
    assert!(out.status.success(), "{err}");
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(
        err.starts_with("sbe-inspect: loaded ") && err.trim_end().ends_with("z-car.xml"),
        "{err}"
    );
    Ok(())
}

#[test]
fn schema_loading_directory_lenient_scans_fixture_corpus() -> TestResult {
    let dir = repo().join("sbe/tests/fixtures/schemas");
    let out = cli(&[os("--schema-dir"), dir.as_os_str(), os("--lenient")], b"")?;
    let err = String::from_utf8(out.stderr)?;
    assert!(out.status.success(), "{err}");
    assert!(
        err.lines()
            .any(|line| line.starts_with("sbe-inspect: loaded ")),
        "{err}"
    );
    assert!(
        err.lines()
            .any(|line| line.contains("64 schema") && line.contains("--glob")),
        "{err}"
    );
    Ok(())
}

#[test]
fn schema_loading_directory_limits_candidate_count() -> TestResult {
    let dir = loading_dir("count")?;
    for n in 0..65 {
        std::fs::copy(car_xml(), dir.join(format!("{n:02}.xml")))?;
    }
    let flags = [os("--schema-dir"), dir.as_os_str()];
    let out = cli(&flags, b"")?;
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8(out.stderr)?;
    assert!(err.contains("64") && err.contains("limit"), "{err}");
    let out = cli(&[flags.as_slice(), &[os("--lenient")]].concat(), b"")?;
    let err = String::from_utf8(out.stderr)?;
    assert!(out.status.success(), "{err}");
    assert_eq!(
        err.lines()
            .filter(|line| line.starts_with("sbe-inspect: loaded "))
            .count(),
        64,
        "{err}"
    );
    assert!(
        err.lines()
            .any(|line| line.contains("64 schema") && line.contains("--glob")),
        "{err}"
    );
    Ok(())
}

#[test]
fn schema_loading_directory_limits_size_and_include_reads() -> TestResult {
    let dir = loading_dir("bytes")?;
    std::fs::File::create(dir.join("big.xml"))?.set_len((4 << 20) + 1)?;
    std::fs::write(
        dir.join("include.xml"),
        r#"<messageSchema xmlns:xi="http://www.w3.org/2001/XInclude" package="demo" id="9" version="0">
        <xi:include href="never-open-this.xml"/>
        </messageSchema>"#,
    )?;
    std::fs::copy(car_xml(), dir.join("ok.xml"))?;
    let out = cli(&[os("--schema-dir"), dir.as_os_str(), os("--lenient")], b"")?;
    let err = String::from_utf8(out.stderr)?;
    assert!(out.status.success(), "{err}");
    assert!(
        err.lines()
            .any(|l| l.contains("big.xml") && l.contains("limit")),
        "{err}"
    );
    assert!(
        err.lines()
            .any(|l| l.contains("include.xml") && l.contains("self-contained")),
        "{err}"
    );
    assert!(
        err.lines()
            .any(|l| l.contains("loaded") && l.contains("ok.xml")),
        "{err}"
    );
    Ok(())
}

#[test]
fn schema_loading_directory_limits_expanded_type_work() -> TestResult {
    let dir = loading_dir("expansion")?;
    let mut types =
        r#"<composite name="LevelA"><type name="byte" primitiveType="uint8"/></composite>"#
            .to_owned();
    for (prev, next) in ('A'..='P').zip('B'..='Q') {
        use std::fmt::Write as _;
        write!(
            types,
            r#"<composite name="Level{next}"><ref name="first" type="Level{prev}"/><ref name="second" type="Level{prev}"/></composite>"#
        )?;
    }
    std::fs::write(dir.join("expanded.xml"), loading_xml(&types, ""))?;
    let out = cli(&[os("--schema-dir"), dir.as_os_str()], b"")?;
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8(out.stderr)?;
    assert!(
        err.contains("expanded.xml") && err.contains("expansion limit"),
        "{err}"
    );
    Ok(())
}

#[test]
fn schema_loading_directory_limits_nested_definition_copies() -> TestResult {
    use std::fmt::Write as _;

    let dir = loading_dir("nested-expansion")?;
    let mut types = String::new();
    for n in 0..36 {
        write!(types, r#"<composite name="Layer{n}">"#)?;
    }
    write!(
        types,
        r#"<type name="value" primitiveType="uint8" description="{}"/>"#,
        "x".repeat(300_000)
    )?;
    types.push_str(&"</composite>".repeat(36));
    std::fs::write(dir.join("nested.xml"), loading_xml(&types, ""))?;
    let out = cli(&[os("--schema-dir"), dir.as_os_str()], b"")?;
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8(out.stderr)?;
    assert!(
        err.contains("nested.xml") && err.contains("expansion limit"),
        "{err}"
    );
    Ok(())
}

#[test]
fn schema_loading_directory_limits_forward_reference_document_copies() -> TestResult {
    use std::fmt::Write as _;

    let dir = loading_dir("forward-expansion")?;
    let mut blocks = String::new();
    for n in 0..20 {
        write!(
            blocks,
            r#"<types><composite name="Forward{n}"><ref name="item" type="Tail"/></composite></types>"#
        )?;
    }
    blocks.push_str(r#"<types><composite name="Tail"><type name="value" primitiveType="uint8"/></composite></types>"#);
    write!(blocks, "<!-- {} -->", "x".repeat(600_000))?;
    std::fs::write(dir.join("forward.xml"), loading_xml("", &blocks))?;
    let out = cli(&[os("--schema-dir"), dir.as_os_str()], b"")?;
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8(out.stderr)?;
    assert!(
        err.contains("forward.xml") && err.contains("expansion limit"),
        "{err}"
    );
    Ok(())
}

#[test]
fn schema_loading_directory_limits_type_comment_copies() -> TestResult {
    use std::fmt::Write as _;

    let dir = loading_dir("comment-expansion")?;
    let types = format!(
        r#"<!-- {} --><type name="Value" primitiveType="uint8"/>"#,
        "x".repeat(600_000)
    );
    let mut message = r#"<message name="Ping" id="1">"#.to_owned();
    for n in 1..21 {
        write!(message, r#"<field name="value{n}" id="{n}" type="Value"/>"#)?;
    }
    message.push_str("</message>");
    std::fs::write(dir.join("comment.xml"), loading_xml(&types, &message))?;
    let out = cli(&[os("--schema-dir"), dir.as_os_str()], b"")?;
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8(out.stderr)?;
    assert!(
        err.contains("comment.xml") && err.contains("expansion limit"),
        "{err}"
    );
    Ok(())
}

#[test]
fn schema_loading_directory_unrelated_xml_leaves_schema_byte_budget() -> TestResult {
    let dir = loading_dir("total")?;
    let mut other = "<project>".to_owned();
    other.push_str(&" ".repeat(3 << 20));
    other.push_str("</project>");
    for file in ["a.xml", "b.xml", "c.xml"] {
        std::fs::write(dir.join(file), &other)?;
    }
    std::fs::copy(car_xml(), dir.join("z-car.xml"))?;
    let out = cli(&[os("--schema-dir"), dir.as_os_str()], b"")?;
    let err = String::from_utf8(out.stderr)?;
    assert!(out.status.success(), "{err}");
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(
        err.starts_with("sbe-inspect: loaded ") && err.trim_end().ends_with("z-car.xml"),
        "{err}"
    );
    Ok(())
}

#[test]
fn schema_loading_directory_caps_xml_discovery_bytes() -> TestResult {
    let dir = loading_dir("discovery-bytes")?;
    let xml = format!("<project>{}</project>", " ".repeat((4 << 20) - 19));
    assert_eq!(xml.len(), 4 << 20);
    for n in 0..9 {
        std::fs::write(dir.join(format!("{n:02}.xml")), &xml)?;
    }
    let out = cli(&[os("--schema-dir"), dir.as_os_str()], b"")?;
    let err = String::from_utf8(out.stderr)?;
    assert_eq!(out.status.code(), Some(2), "{err}");
    assert!(
        err.contains("08.xml") && err.contains("32 MiB XML discovery"),
        "{err}"
    );
    Ok(())
}

#[test]
fn schema_loading_directory_caps_schema_bytes() -> TestResult {
    let dir = loading_dir("schema-bytes")?;
    let mut xml = std::fs::read_to_string(car_xml())?;
    xml.push_str(&" ".repeat(3 << 20));
    for file in ["a.xml", "b.xml", "c.xml"] {
        std::fs::write(dir.join(file), &xml)?;
    }
    let out = cli(&[os("--schema-dir"), dir.as_os_str()], b"")?;
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8(out.stderr)?;
    assert!(
        err.contains("c.xml") && err.contains("total schema byte limit"),
        "{err}"
    );
    assert_eq!(
        err.lines()
            .filter(|line| line.starts_with("sbe-inspect: loaded "))
            .count(),
        2,
        "{err}"
    );
    Ok(())
}

/// Deterministic noise (xorshift).
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x.to_le_bytes()[0]
        })
        .collect()
}

/// A little-endian `u32` length, payload only, then the payload.
fn lp(payload: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(payload.len())
        .unwrap_or(u32::MAX)
        .to_le_bytes()
        .to_vec();
    out.extend_from_slice(payload);
    out
}

fn car_compact_line() -> Result<String, Box<dyn Error>> {
    Ok(std::fs::read_to_string(
        repo().join("sbe/inspect/tests/book/car.compact.txt"),
    )?)
}

/// A reader that returns `data` cut at `cuts`, one piece per `read`.
struct Pieces<'d> {
    data: &'d [u8],
    cuts: Vec<usize>,
    at: usize,
}

impl Read for Pieces<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let end = self
            .cuts
            .iter()
            .copied()
            .find(|&c| c > self.at)
            .unwrap_or(self.data.len())
            .min(self.data.len())
            .min(self.at + buf.len());
        let piece = self.data.get(self.at..end).unwrap_or(&[]);
        buf.get_mut(..piece.len())
            .ok_or_else(|| std::io::Error::other("short buffer"))?
            .copy_from_slice(piece);
        self.at = end;
        Ok(piece.len())
    }
}

fn run_in_process(
    catalogue: &Catalogue,
    options: &Options,
    data: &[u8],
    cuts: Vec<usize>,
) -> Result<(Vec<u8>, Outcome), Box<dyn Error>> {
    let mut out = Vec::new();
    let reader = Pieces { data, cuts, at: 0 };
    let outcome = filter::run(catalogue, options, reader, &mut out)?;
    Ok((out, outcome))
}

fn bin_options() -> Options {
    Options {
        format: Format::Compact,
        input: Input::Bin,
        ..Options::default()
    }
}

// ---- T9: passthrough ----

#[test]
fn unknown_bytes_pass_through_unchanged_and_strict_fails() -> TestResult {
    let mut input = noise(200_000, 7);
    input.extend_from_slice(b"then some text\n\x00\x01 and more");
    let car = car_xml();
    for args in [
        vec![car.as_os_str()],
        vec![car.as_os_str(), os("--input"), os("bin")],
    ] {
        let out = cli(&args, &input)?;
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        assert!(out.stdout == input, "{args:?}: output differs from input");
    }
    let out = cli(&[car.as_os_str(), os("--strict")], &input)?;
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout == input, "--strict changed the output");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("bytes not recognised"), "{stderr}");
    Ok(())
}

#[test]
fn input_larger_than_the_look_ahead_passes_through_unchanged() -> TestResult {
    let input = noise(5 << 20, 11);
    let car = car_xml();
    let started = std::time::Instant::now();
    let out = cli(
        &[car.as_os_str(), os("--max-buffer"), os("1048576")],
        &input,
    )?;
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout == input, "output differs from input");
    // Not a timing gate: a guard against work that grows with the square of
    // the input, which takes minutes here.
    assert!(started.elapsed() < Duration::from_secs(120));
    Ok(())
}

#[test]
fn recognised_messages_are_decoded_and_the_rest_written_in_place() -> TestResult {
    let car = car_sample()?.bytes;
    let garbage = noise(50, 3);
    let mut input = lp(&car);
    input.extend(lp(&garbage));
    input.extend(lp(&car));
    let line = car_compact_line()?;
    let mut want = line.clone().into_bytes();
    want.extend(lp(&garbage));
    want.extend(line.as_bytes());
    let xml = car_xml();
    let out = cli(&[xml.as_os_str(), os("--format"), os("compact")], &input)?;
    assert_eq!(out.status.code(), Some(0));
    assert!(
        out.stdout == want,
        "got {:?}",
        String::from_utf8_lossy(&out.stdout)
    );
    let out = cli(
        &[xml.as_os_str(), os("--format=compact"), os("--strict")],
        &input,
    )?;
    assert_eq!(out.status.code(), Some(1), "54 bytes were not recognised");
    Ok(())
}

#[test]
fn a_broken_aeron_fragment_chain_is_written_unchanged() -> TestResult {
    let car = car_sample()?.bytes;
    let order = order_sample(Some(5))?.bytes;
    let mut term = aeron_frame(BEGIN | END, 1, 0, &car);
    let first = term.len();
    term.extend(aeron_frame(
        BEGIN,
        1,
        first,
        order.get(..40).ok_or("short")?,
    ));
    let wrong = term.len() + 32;
    term.extend(aeron_frame(END, 1, wrong, order.get(40..).ok_or("short")?));
    let mut want = car_compact_line()?.into_bytes();
    want.extend_from_slice(term.get(first..).ok_or("short")?);
    let mut args: Vec<std::ffi::OsString> = schema_paths().iter().map(Into::into).collect();
    args.extend(["--framing", "aeron-frame", "--format", "compact"].map(Into::into));
    let args: Vec<&std::ffi::OsStr> = args.iter().map(std::ffi::OsString::as_os_str).collect();
    let out = cli(&args, &term)?;
    assert_eq!(out.status.code(), Some(0));
    assert!(
        out.stdout == want,
        "got {:?}",
        String::from_utf8_lossy(&out.stdout)
    );
    Ok(())
}

/// The car with `extra` bytes after its root block, the header's block
/// length grown to match and its version set to `version`.
fn car_with_longer_block(version: u16, extra: &[u8]) -> Result<Vec<u8>, Box<dyn Error>> {
    let car = car_sample()?.bytes;
    let block = u16::from_le_bytes([car[0], car[1]]);
    let grown = block + u16::try_from(extra.len())?;
    let mut out = grown.to_le_bytes().to_vec();
    out.extend(car.get(2..6).ok_or("short")?);
    out.extend(version.to_le_bytes());
    let root_end = 8 + usize::from(block);
    out.extend(car.get(8..root_end).ok_or("short")?);
    out.extend(extra);
    out.extend(car.get(root_end..).ok_or("short")?);
    Ok(out)
}

/// A message whose decoded text would not hold every byte it read is not
/// replaced: same version, a newer and an older writer, each with 42 bytes
/// the schema does not describe.
#[test]
fn a_message_whose_decode_skips_bytes_passes_through_unchanged() -> TestResult {
    let xml = car_xml();
    let secret = b"SECRET-PAYLOAD-SECRET-PAYLOAD-SECRET-PAYLO";
    for version in [1, 2, 0] {
        let input = car_with_longer_block(version, secret)?;
        let out = cli(&[xml.as_os_str(), os("--input"), os("bin")], &input)?;
        assert_eq!(out.status.code(), Some(0));
        assert!(
            out.stdout == input,
            "version {version}: replaced, skipped bytes lost"
        );
        let out = cli(
            &[xml.as_os_str(), os("--input"), os("bin"), os("--strict")],
            &input,
        )?;
        assert_eq!(out.status.code(), Some(1), "version {version}");
    }
    Ok(())
}

/// Raw bytes in a pipe do not say why: one line on standard error does, for
/// binary input and for a payload in a log line.
#[test]
fn messages_newer_than_the_schema_are_named_once_on_standard_error() -> TestResult {
    let xml = car_xml();
    let newer = car_with_longer_block(2, b"new field")?;
    let car = car_sample()?.bytes;
    let capture = [lp(&newer), lp(&car), lp(&newer)].concat();
    let log = format!("rx {}\nrx {}\n", hex(&newer), hex(&car));
    for (input, count) in [
        (capture.as_slice(), "2 messages"),
        (log.as_bytes(), "1 message "),
    ] {
        let out = cli(&[xml.as_os_str()], input)?;
        let err = String::from_utf8(out.stderr)?;
        assert_eq!(out.status.code(), Some(0), "{err}");
        assert_eq!(err.lines().count(), 1, "{err}");
        assert!(
            err.contains(count) && err.contains("wire version 2"),
            "{err}"
        );
    }
    let out = cli(&[xml.as_os_str()], &lp(&car))?;
    assert_eq!(String::from_utf8(out.stderr)?, "");
    Ok(())
}

/// Aeron alignment bytes and padding-frame bodies that are not zero come out
/// raw; zero ones are framing, written as nothing.
#[test]
fn aeron_alignment_and_padding_bytes_are_never_hidden() -> TestResult {
    let car = car_sample()?.bytes;
    let xml = car_xml();
    let line = car_compact_line()?;
    for (align, body) in [
        (b"ALIGNSECRET-ALIGNSEC".to_vec(), b"PADSECRET-".repeat(6)),
        (vec![0; 20], vec![0; 60]),
    ] {
        let mut term = aeron_frame(BEGIN | END, 1, 0, &car);
        let frame = 32 + car.len();
        term.splice(frame..frame + 20, align.iter().copied());
        let at = term.len();
        term.extend(aeron_frame(0, 0, at, &body));
        let at = term.len();
        term.extend(aeron_frame(BEGIN | END, 1, at, &car));
        let secret = align.iter().any(|&b| b != 0);
        for framing in [&["--framing", "aeron-frame"][..], &[]] {
            let mut args = vec![
                xml.as_os_str(),
                os("--format"),
                os("compact"),
                os("--strict"),
            ];
            args.extend(framing.iter().map(|s| os(s)));
            let out = cli(&args, &term)?;
            let text = String::from_utf8_lossy(&out.stdout);
            assert_eq!(
                text.matches(line.trim_end()).count(),
                2,
                "{framing:?}: {text}"
            );
            if secret {
                assert_eq!(out.status.code(), Some(1), "{framing:?}");
                assert!(text.contains("ALIGNSECRET-ALIGNSEC"), "{framing:?}: {text}");
                assert_eq!(text.matches("PADSECRET-").count(), 6, "{framing:?}: {text}");
            } else {
                assert_eq!(out.status.code(), Some(0), "{framing:?}: {text}");
                assert!(!out.stdout.contains(&0), "{framing:?}: raw zeros written");
            }
        }
    }
    Ok(())
}

/// The unwritten zeros at the end of a term are padding, whatever the reads
/// and however long: no raw zero is written and `--strict` passes.
#[test]
fn an_aeron_term_tail_of_zeros_is_padding() -> TestResult {
    let car = car_sample()?.bytes;
    let xml = car_xml();
    for zeros in [64, 8 << 20] {
        let mut term = aeron_frame(BEGIN | END, 1, 0, &car);
        term.resize(term.len() + zeros, 0);
        for framing in [&["--framing", "aeron-frame"][..], &[]] {
            let mut args = vec![
                xml.as_os_str(),
                os("--format"),
                os("compact"),
                os("--strict"),
            ];
            args.extend(framing.iter().map(|s| os(s)));
            let out = cli(&args, &term)?;
            assert_eq!(
                out.status.code(),
                Some(0),
                "{zeros} {framing:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(!out.stdout.contains(&0), "{zeros} {framing:?}: raw zeros");
            assert!(String::from_utf8(out.stdout)?.starts_with("Exact Car {"));
        }
    }
    Ok(())
}

/// Reads that cut inside a padding frame, and again inside the next data
/// frame, give the output of the whole term. The frame after the padding
/// that is not SBE makes the held buffer's records matter: with no raw span
/// per record the whole buffer would come out raw.
#[test]
fn reads_cut_inside_a_padding_frame_give_the_whole_terms_output() -> TestResult {
    let catalogue = common::catalogue()?;
    let car = car_sample()?.bytes;
    let mut term = aeron_frame(BEGIN | END, 1, 0, &car);
    let pad = term.len();
    term.extend(aeron_frame(0, 0, pad, &[0; 96]));
    let next = term.len();
    term.extend(aeron_frame(BEGIN | END, 1, next, &car));
    term.extend(aeron_frame(BEGIN | END, 1, term.len(), &noise(40, 31)));
    term.extend(aeron_frame(BEGIN | END, 1, term.len(), &car));
    for framing in [None, Some(Framing::AeronFrame)] {
        let options = Options {
            framing,
            ..bin_options()
        };
        let (whole, _) = run_in_process(&catalogue, &options, &term, vec![])?;
        for first in pad + 1..next {
            for second in [next + 20, next + 100] {
                let (split, _) = run_in_process(&catalogue, &options, &term, vec![first, second])?;
                assert!(
                    split == whole,
                    "cut at {first} and {second}:\n{}",
                    String::from_utf8_lossy(&split)
                );
            }
        }
    }
    Ok(())
}

/// The limit of "every byte the walk read": bytes the schema itself
/// declares as padding (here the gap before `blockLength` in be-order's
/// header) are part of the format, not shown, as the generated decoder does
/// not show them. The book states this.
#[test]
fn bytes_the_schema_declares_as_padding_are_not_shown() -> TestResult {
    let catalogue = common::catalogue()?;
    let mut order = order_sample(Some(5))?.bytes;
    let clean = run_in_process(&catalogue, &bin_options(), &order, vec![])?.0;
    order[0] = 0xaa;
    let (out, outcome) = run_in_process(&catalogue, &bin_options(), &order, vec![])?;
    assert_eq!(outcome.unrecognised, 0);
    assert_eq!(out, clean);
    assert!(String::from_utf8(out)?.starts_with("Exact Order {"));
    Ok(())
}

const FILLS_XML: &str = r#"<messageSchema package="fills" id="78" version="1">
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
  <message name="Fills" id="1">
    <group name="fills" id="1" dimensionType="groupSizeEncoding">
      <field name="qty" id="2" type="uint32"/>
      <field name="price" id="3" type="uint32" sinceVersion="1"/>
    </group>
  </message>
</messageSchema>"#;

/// The four `u16` header fields, little-endian, then `parts`.
fn sbe(header: [u16; 4], parts: &[&[u8]]) -> Vec<u8> {
    let mut out: Vec<u8> = header.iter().flat_map(|v| v.to_le_bytes()).collect();
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

/// A field whose `sinceVersion` is above the wire version is absent, yet an
/// older writer's block may still hold bytes in its slot. They are not in the
/// decoded text, so the message passes through unchanged, zeros included. At
/// the schema's version, or with the older version's own block length, the
/// same message is decoded.
#[test]
fn bytes_under_fields_newer_than_the_wire_version_pass_through() -> TestResult {
    let catalogue = Catalogue::builder()
        .path(repo().join("sbe/tests/fixtures/schemas/extension-schema.xml"))?
        .xml("fills", FILLS_XML)?
        .build()?;
    let one = 1i32.to_le_bytes();
    let qty = 5u32.to_le_bytes();
    let (eight, four, count) = (8u16.to_le_bytes(), 4u16.to_le_bytes(), 1u16.to_le_bytes());
    for slot in [&b"SECRETSECR"[..], &[0; 10]] {
        let price = slot.get(..4).ok_or("short")?;
        for input in [
            // TestMessage1 at v0: tag1, then tag2 to tag5 (v1 to v4).
            sbe([14, 1, 1, 0], &[&one, slot]),
            // TestMessage2 at v0: tag1, tag3 to tag4 (v1 to v4), then tag6.
            sbe([22, 2, 1, 0], &[&one, slot, &[7; 8]]),
            // An entry at v0 with `price` (v1) inside its block.
            sbe([0, 1, 78, 0], &[&eight, &count, &qty, price]),
        ] {
            let (out, outcome) = run_in_process(&catalogue, &bin_options(), &input, vec![])?;
            assert!(
                out == input,
                "{slot:?}: replaced: {}",
                String::from_utf8_lossy(&out)
            );
            assert_eq!(outcome.unrecognised, u64::try_from(input.len())?);
        }
    }
    // At the schema's version an entry block shorter than the schema's is
    // evidence against, as the root's is: `price` absent is not what was sent.
    let short = sbe([0, 1, 78, 1], &[&four, &count, &qty]);
    let (out, _) = run_in_process(&catalogue, &bin_options(), &short, vec![])?;
    assert!(out == short, "{}", String::from_utf8_lossy(&out));
    for input in [
        sbe([14, 1, 1, 6], &[&one, &[0; 10], &[0]]),
        sbe([4, 1, 1, 0], &[&one]),
        sbe([0, 1, 78, 1], &[&eight, &count, &qty, &qty]),
        sbe([0, 1, 78, 0], &[&four, &count, &qty]),
    ] {
        let (out, outcome) = run_in_process(&catalogue, &bin_options(), &input, vec![])?;
        let text = String::from_utf8(out)?;
        assert_eq!(outcome.unrecognised, 0, "{text}");
        assert!(text.starts_with("Exact "), "{text}");
    }
    Ok(())
}

const WIDE_HEADER_XML: &str = r#"<messageSchema package="wide" id="91" version="0">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
      <type name="numGroups" primitiveType="uint16"/>
      <type name="numVarDataFields" primitiveType="uint16"/>
    </composite>
  </types>
  <message name="M" id="1"><field name="a" id="1" type="uint32"/></message>
</messageSchema>"#;

const EXTRA_MEMBERS_XML: &str = r#"<messageSchema package="extra" id="92" version="0">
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
      <type name="extra" primitiveType="uint16"/>
    </composite>
  </types>
  <message name="G" id="1">
    <group name="g" id="1" dimensionType="groupSizeEncoding">
      <field name="q" id="2" type="uint32"/>
    </group>
  </message>
</messageSchema>"#;

/// Header and group dimension members past the standard ones are read but
/// shown by no output, so a message with them passes through unchanged.
/// (A var-data composite with other members does not load: ergo-sbe wants
/// exactly `length` and `varData`.)
#[test]
fn members_no_output_shows_pass_through() -> TestResult {
    let catalogue = Catalogue::builder()
        .xml("wide", WIDE_HEADER_XML)?
        .xml("extra", EXTRA_MEMBERS_XML)?
        .build()?;
    let u16s =
        |values: &[u16]| -> Vec<u8> { values.iter().flat_map(|v| v.to_le_bytes()).collect() };
    let five = 5u32.to_le_bytes();
    for input in [
        [u16s(&[4, 1, 91, 0, 0xbeef, 0xcafe]), five.to_vec()].concat(),
        [u16s(&[0, 1, 92, 0, 4, 1, 0x1234]), five.to_vec()].concat(),
    ] {
        let (out, outcome) = run_in_process(&catalogue, &bin_options(), &input, vec![])?;
        assert!(out == input, "replaced: {}", String::from_utf8_lossy(&out));
        assert_eq!(outcome.unrecognised, u64::try_from(input.len())?);
    }
    Ok(())
}

/// Zeros between two messages give the same output read whole or cut at any
/// byte (a cut leaves the zeros and the second message to read as a skipped
/// header or a `scan` gap, a tie of equal spans). At the start of a stream
/// nothing explains zeros: they stay raw and the message after them is
/// decoded.
#[test]
fn zeros_between_messages_give_the_same_output_however_cut() -> TestResult {
    let catalogue = common::catalogue()?;
    let car = car_sample()?.bytes;
    let input = [car.clone(), vec![0; 30], car.clone()].concat();
    let (whole, _) = run_in_process(&catalogue, &bin_options(), &input, vec![])?;
    let text = String::from_utf8(whole.clone())?;
    assert_eq!(text.matches("Exact Car {").count(), 2, "{text}");
    assert!(text.contains("Padding(30)"), "{text}");
    for cut in 1..input.len() {
        let (split, _) = run_in_process(&catalogue, &bin_options(), &input, vec![cut])?;
        assert!(
            split == whole,
            "cut at {cut}: {}",
            String::from_utf8_lossy(&split)
        );
    }
    let leading = [vec![0; 30], car].concat();
    let (out, outcome) = run_in_process(&catalogue, &bin_options(), &leading, vec![])?;
    assert!(
        out.starts_with(&[0; 30]),
        "{}",
        String::from_utf8_lossy(&out)
    );
    assert!(String::from_utf8_lossy(&out).contains("Exact Car {"));
    assert_eq!(outcome.unrecognised, 30);
    Ok(())
}

/// Binary input whose first byte happens to be a newline (an Aeron term
/// whose first frame is 266 bytes long, a length prefix of 10) is binary: a
/// first line with no printable character in it is not a log line.
#[test]
fn binary_input_starting_with_a_newline_byte_is_read_as_binary() -> TestResult {
    let catalogue = common::catalogue()?;
    let car = car_sample()?.bytes;
    let mut term = aeron_frame(0, 0, 0, &[0; 234]);
    for _ in 0..2 {
        let at = term.len();
        term.extend(aeron_frame(BEGIN | END, 1, at, &car));
    }
    let mut prefixed = lp(b"ABCDEFGHIJ");
    prefixed.extend(lp(&car));
    let auto = Options {
        format: Format::Compact,
        ..Options::default()
    };
    for input in [term, prefixed] {
        assert_eq!(input.first(), Some(&b'\n'));
        let (out, outcome) = run_in_process(&catalogue, &auto, &input, vec![])?;
        let (bin, _) = run_in_process(&catalogue, &bin_options(), &input, vec![])?;
        assert_eq!(outcome.input, Input::Bin);
        assert!(out == bin, "{}", String::from_utf8_lossy(&out));
        assert!(String::from_utf8_lossy(&out).contains("Exact Car {"));
    }
    Ok(())
}

/// Zeros among bytes that are not recognised stay raw, however much is held
/// at a time: only zeros the framing explains (between recognised records,
/// an Aeron term's unwritten tail) are printed as padding.
#[test]
fn zeros_among_unrecognised_bytes_are_never_shown_as_padding() -> TestResult {
    let catalogue = common::catalogue()?;
    let car = car_sample()?.bytes;
    for gap in [
        [noise(50, 21), vec![0; 400], noise(50, 22)].concat(),
        [vec![0; 400], noise(50, 23)].concat(),
    ] {
        let input = [car.clone(), gap.clone()].concat();
        for max_buffer in [128, filter::DEFAULT_MAX_BUFFER] {
            let options = Options {
                max_buffer,
                ..bin_options()
            };
            let (out, outcome) = run_in_process(&catalogue, &options, &input, vec![])?;
            let text = String::from_utf8_lossy(&out);
            assert!(
                out.ends_with(&gap) && !text.contains("Padding"),
                "--max-buffer {max_buffer}: {text}"
            );
            assert_eq!(outcome.unrecognised, u64::try_from(gap.len())?);
        }
    }
    Ok(())
}

/// A term being written: a whole message, the first fragment of the next,
/// then zeros not yet written. The whole message is decoded; the rest comes
/// out unchanged.
#[test]
fn an_open_reassembly_before_unwritten_zeros_keeps_the_complete_message() -> TestResult {
    let car = car_sample()?.bytes;
    let mut term = aeron_frame(BEGIN | END, 1, 0, &car);
    let first = term.len();
    term.extend(aeron_frame(BEGIN, 1, first, car.get(..40).ok_or("short")?));
    term.extend([0; 256]);
    let xml = car_xml();
    let out = cli(
        &[
            xml.as_os_str(),
            os("--format"),
            os("compact"),
            os("--framing"),
            os("aeron-frame"),
        ],
        &term,
    )?;
    let mut want = car_compact_line()?.into_bytes();
    want.extend(term.get(first..).ok_or("short")?);
    assert!(
        out.stdout == want,
        "got {:?}",
        String::from_utf8_lossy(&out.stdout)
    );
    Ok(())
}

/// A leading header, then length-prefixed records: every record of a large
/// input decoded.
#[test]
fn a_skipped_header_then_records_decodes_everything() -> TestResult {
    let car = car_sample()?.bytes;
    let header = [0xfeu8, 0xca, 0x11, 0x00, 0x7f, 0x01, 0x02, 0x03, 0x04, 0x05];
    let line = car_compact_line()?;
    let xml = car_xml();
    let mut input = header.to_vec();
    for _ in 0..20_000 {
        input.extend(lp(&car));
    }
    let out = cli(&[xml.as_os_str(), os("--format"), os("compact")], &input)?;
    assert_eq!(out.status.code(), Some(0));
    let mut want = header.to_vec();
    want.extend(line.repeat(20_000).into_bytes());
    assert!(out.stdout == want, "not every record decoded");
    Ok(())
}

/// A leading header, then length-prefixed records: the complete records come
/// out while the input is still open.
#[test]
fn a_skipped_header_then_records_streams() -> TestResult {
    let car = car_sample()?.bytes;
    let header = [0xfeu8, 0xca, 0x11, 0x00, 0x7f, 0x01, 0x02, 0x03, 0x04, 0x05];
    let xml = car_xml();
    let mut input = header.to_vec();
    for _ in 0..200 {
        input.extend(lp(&car));
    }
    let mut child = Command::new(exe())
        .args([xml.as_os_str(), os("--format"), os("compact")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        while let Ok(n) = stdout.read(&mut chunk) {
            if n == 0 || tx.send(chunk.get(..n).unwrap_or(&[]).to_vec()).is_err() {
                break;
            }
        }
    });
    // The prefix ends 20 bytes into record 101, so the framing read so far
    // explains it only with that record pending.
    stdin.write_all(
        input
            .get(..header.len() + 100 * (car.len() + 4) + 20)
            .ok_or("short")?,
    )?;
    stdin.flush()?;
    let mut got = Vec::new();
    // 100 lines: one more piece than that.
    while got.split(|&b| b == b'\n').count() < 101 {
        got.extend(rx.recv_timeout(Duration::from_secs(60))?);
    }
    drop(stdin);
    for chunk in &rx {
        got.extend(chunk);
    }
    reader.join().map_err(|_| "reader thread")?;
    assert!(child.wait()?.success());
    Ok(())
}

/// File names and schema text are untrusted: no control character of
/// theirs reaches standard error.
#[test]
fn standard_error_never_carries_control_characters() -> TestResult {
    let dir =
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("stderr-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("evil\u{1b}]0;pwned\u{7}\u{1b}[2J.xml"), "<x/>")?;
    // A newline in a name could forge a diagnostic line of its own.
    std::fs::write(dir.join("evil\nsbe-inspect: forged.xml"), "<x/>")?;
    std::fs::copy(car_xml(), dir.join("car.xml"))?;
    let out = cli(&[dir.as_os_str()], &car_sample()?.bytes)?;
    assert_eq!(out.status.code(), Some(0));
    assert!(!out.stderr.is_empty(), "the skipped file is listed");
    assert!(
        !has_control(&out.stderr),
        "{:?}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !String::from_utf8_lossy(&out.stderr)
            .lines()
            .any(|l| l.starts_with("sbe-inspect: forged")),
        "{:?}",
        String::from_utf8_lossy(&out.stderr)
    );
    // XML allows C1 characters (not ESC) in attribute text.
    let bad = NOTE_XML.replace("type=\"text\"", "type=\"no&#x9b;such&#x85;2J\"");
    let file = dir.join("bad.xml");
    std::fs::write(&file, bad)?;
    let out = cli(&[file.as_os_str()], b"")?;
    assert_eq!(out.status.code(), Some(2));
    assert!(
        !has_control(&out.stderr),
        "{:?}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

/// `auto` decides on the first line, so where the reads fall cannot change
/// the mode.
#[test]
fn the_input_mode_does_not_depend_on_how_the_input_arrives() -> TestResult {
    let catalogue = common::catalogue()?;
    let car = car_sample()?.bytes;
    let options = Options {
        format: Format::Compact,
        ..Options::default()
    };
    for start in [
        &b"HDR line\nX"[..],
        b"\x00\x01binary\n",
        b"\n\x01\x02binary after a newline",
        b"text without a newline ",
    ] {
        let mut stream = start.to_vec();
        for _ in 0..3 {
            stream.extend(lp(&car));
        }
        let (whole, mode) = run_in_process(&catalogue, &options, &stream, vec![])?;
        for cut in 1..stream.len() {
            let (split, split_mode) = run_in_process(&catalogue, &options, &stream, vec![cut])?;
            assert_eq!(split_mode, mode, "{start:?} cut at {cut}");
            assert!(split == whole, "{start:?} cut at {cut}");
        }
    }
    Ok(())
}

#[test]
fn a_complete_record_is_written_before_the_input_ends() -> TestResult {
    let car = car_sample()?.bytes;
    let record = lp(&car);
    let mut child = Command::new(exe())
        .args([car_xml().as_os_str(), os("--format"), os("compact")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        while let Ok(n) = stdout.read(&mut chunk) {
            if n == 0 || tx.send(chunk.get(..n).unwrap_or(&[]).to_vec()).is_err() {
                break;
            }
        }
    });
    stdin.write_all(&record)?;
    stdin.write_all(record.get(..20).ok_or("short")?)?;
    stdin.flush()?;
    let line = car_compact_line()?;
    let mut got = Vec::new();
    while !got.ends_with(b"\n") {
        got.extend(rx.recv_timeout(Duration::from_secs(60))?);
    }
    assert_eq!(String::from_utf8(got.clone())?, line, "first record");
    stdin.write_all(record.get(20..).ok_or("short")?)?;
    drop(stdin);
    for chunk in &rx {
        got.extend(chunk);
    }
    reader.join().map_err(|_| "reader thread")?;
    assert!(child.wait()?.success());
    assert_eq!(String::from_utf8(got)?, format!("{line}{line}"));
    Ok(())
}

/// A stream cut at any byte gives the output of the whole stream.
#[test]
fn the_output_does_not_depend_on_how_the_input_is_split() -> TestResult {
    let catalogue = common::catalogue()?;
    let car = car_sample()?.bytes;
    let order = order_sample(Some(5))?.bytes;
    let mut length_prefixed = lp(&car);
    length_prefixed.extend(lp(&noise(40, 5)));
    length_prefixed.extend(lp(&order));
    let mut term = aeron_frame(BEGIN | END, 1, 0, &car);
    let at = term.len();
    term.extend(aeron_frame(BEGIN, 1, at, order.get(..40).ok_or("short")?));
    let at = term.len();
    term.extend(aeron_frame(END, 1, at, order.get(40..).ok_or("short")?));
    let at = term.len();
    term.extend(aeron_frame(0, 0, at, &[0; 64]));
    let at = term.len();
    term.extend(aeron_frame(BEGIN | END, 1, at, &car));
    let mut back_to_back = car.clone();
    back_to_back.extend(&order);
    back_to_back.extend(&car);
    let mut with_text = b"capture of 2026-11-28:\n".to_vec();
    with_text.extend(&car);
    with_text.extend(noise(30, 9));
    let mut sofh = Vec::new();
    for payload in [&car, &noise(20, 4), &order] {
        sofh.extend(u32::try_from(payload.len() + 6)?.to_be_bytes());
        sofh.extend(0x5be0u16.to_be_bytes());
        sofh.extend(payload.iter());
    }
    let header = [0xfe, 0xca, 0x11, 0x00, 0x7f, 0x01];
    let mut skipped = header.to_vec();
    skipped.extend(lp(&car));
    skipped.extend(lp(&order));
    let named = |name: &str| filter::parse_framing(name).ok_or_else(|| format!("framing {name}"));
    for (name, stream, framing) in [
        (
            "length-prefixed",
            &length_prefixed,
            Some(named("length-prefix u32 little-endian payload-only")?),
        ),
        ("aeron term", &term, Some(Framing::AeronFrame)),
        ("back-to-back", &back_to_back, Some(Framing::BackToBack)),
        ("text, then a message and noise", &with_text, None),
        ("sofh", &sofh, Some(named("sofh big-endian")?)),
        (
            "skip-then",
            &skipped,
            Some(named(
                "skip-then 6 + length-prefix u32 little-endian payload-only",
            )?),
        ),
    ] {
        for framing in [None, framing] {
            let options = Options {
                framing: framing.clone(),
                ..bin_options()
            };
            let (whole, _) = run_in_process(&catalogue, &options, stream, vec![])?;
            for cut in 1..stream.len() {
                let (split, _) = run_in_process(&catalogue, &options, stream, vec![cut])?;
                assert!(
                    split == whole,
                    "{name} ({framing:?}) cut at {cut}:\n{}\nwhole:\n{}",
                    String::from_utf8_lossy(&split),
                    String::from_utf8_lossy(&whole)
                );
            }
        }
    }
    // The exception: a skipped header, then records with one that is not
    // SBE. A prefix ending before that record is read as `skip-then`; the
    // whole input is not (skip-then must explain the rest exactly, spec
    // 6.6), so `scan` reads it and its length prefixes come out raw. The
    // decoded messages are the same, in the same order.
    let mut noisy = header.to_vec();
    noisy.extend(&length_prefixed);
    let decoded = |out: &[u8]| -> Vec<String> {
        String::from_utf8_lossy(out)
            .split("Exact ")
            .skip(1)
            .map(|s| s.split('\n').next().unwrap_or("").to_string())
            .collect()
    };
    let (whole, _) = run_in_process(&catalogue, &bin_options(), &noisy, vec![])?;
    assert_eq!(decoded(&whole).len(), 2);
    for cut in 1..noisy.len() {
        let (split, _) = run_in_process(&catalogue, &bin_options(), &noisy, vec![cut])?;
        assert_eq!(
            decoded(&split),
            decoded(&whole),
            "noisy skip-then cut at {cut}"
        );
    }
    Ok(())
}

// ---- T10: log lines ----

/// Standard padded base64, written independently of the filter's decoder.
fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk.first().copied().unwrap_or(0),
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                let index = usize::try_from((n >> (18 - 6 * i)) & 63).unwrap_or(0);
                out.push(char::from(ABC.get(index).copied().unwrap_or(b'A')));
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        // Writing into a `String` cannot fail.
        let _ = write!(s, "{b:02x}");
        s
    })
}

#[test]
fn hex_and_base64_runs_in_log_lines_are_replaced_in_place() -> TestResult {
    let car = car_sample()?.bytes;
    let line = car_compact_line()?;
    let decoded = line.trim_end();
    let input = format!(
        "12:00:01 INFO rx payload={} seq=7\n12:00:02 INFO rx 0x{}\r\n12:00:03 INFO b64 [{}] done\nlast line, no newline {}",
        hex(&car),
        hex(&car).to_uppercase(),
        base64(&car),
        hex(&car)
    );
    let want = format!(
        "12:00:01 INFO rx payload={decoded} seq=7\n12:00:02 INFO rx {decoded}\r\n12:00:03 INFO b64 [{decoded}] done\nlast line, no newline {decoded}"
    );
    let xml = car_xml();
    for args in [
        vec![xml.as_os_str()],
        vec![xml.as_os_str(), os("--input"), os("lines")],
        vec![xml.as_os_str(), os("--input"), os("lines"), os("--strict")],
    ] {
        let out = cli(&args, input.as_bytes())?;
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        assert_eq!(String::from_utf8(out.stdout)?, want, "{args:?}");
    }
    Ok(())
}

#[test]
fn lines_with_nothing_to_decode_are_unchanged_byte_for_byte() -> TestResult {
    let car = car_sample()?.bytes;
    let mut input = b"plain line\r\n\xff\xfe not UTF-8 \x1b[31m colour\x1b[0m\n".to_vec();
    // A message cut by one byte, noise as hex and as base64: none is Exact
    // and complete, so all stay as they are.
    input.extend(format!("cut {}\n", hex(car.get(..car.len() - 1).ok_or("short")?)).bytes());
    input.extend(format!("noise {} {}\n", hex(&noise(64, 1)), base64(&noise(48, 2))).bytes());
    input.extend(b"key=value a/b/c+d e==f AAAAAAAAAAAAAAAA= ".iter());
    input.extend(b"missing final newline");
    let xml = car_xml();
    let out = cli(&[xml.as_os_str(), os("--input"), os("lines")], &input)?;
    assert_eq!(out.status.code(), Some(0));
    assert!(
        out.stdout == input,
        "got {:?}",
        String::from_utf8_lossy(&out.stdout)
    );
    let out = cli(
        &[xml.as_os_str(), os("--input"), os("lines"), os("--strict")],
        &input,
    )?;
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("lines with nothing decoded"));
    Ok(())
}

/// `printf %s "$HEX" | sbe-inspect SCHEMA`: what a script or a paste gives.
#[test]
fn one_line_of_hex_with_no_newline_is_decoded_as_with_one() -> TestResult {
    let car = hex(&car_sample()?.bytes);
    let xml = car_xml();
    let with = cli(&[xml.as_os_str()], format!("{car}\n").as_bytes())?;
    let without = cli(&[xml.as_os_str()], car.as_bytes())?;
    let decoded = String::from_utf8(with.stdout)?;
    assert!(!decoded.contains(&car), "{decoded}");
    assert_eq!(String::from_utf8(without.stdout)?, decoded.trim_end());
    Ok(())
}

/// A pasted `xxd`, `hexdump -C` or spaced hex dump is not decoded; it comes
/// out as it went in, and the reader is told why.
#[test]
fn a_hex_dump_is_passed_through_and_named() -> TestResult {
    let xml = car_xml();
    let hint = "looks like a hex dump";
    let dumps = [
        "00000000: 2d00 0100 0100 0000 d204 0000 0000 0000  -...............\n",
        "00000000  2d 00 01 00 01 00 00 00  d2 04 00 00 00 00 00 00  |-...............|\n",
        "2d 00 01 00 01 00 00 00 d2 04\n",
    ];
    for dump in dumps {
        let out = cli(&[xml.as_os_str()], dump.as_bytes())?;
        let err = String::from_utf8(out.stderr)?;
        assert_eq!(out.status.code(), Some(0), "{err}");
        assert_eq!(String::from_utf8(out.stdout)?, dump);
        assert!(err.contains(hint), "{dump}: {err}");
    }
    let car = hex(&car_sample()?.bytes);
    for text in [
        "12:00:01 INFO rx 10 of 20 sent, cafe 0042\n".to_owned(),
        // A message was decoded, so whatever else looks like a dump is log text.
        format!("rx {car}\nseats 01 02 03 04 05 06 07 08 09\n"),
    ] {
        let out = cli(&[xml.as_os_str()], text.as_bytes())?;
        let err = String::from_utf8(out.stderr)?;
        assert!(!err.contains(hint), "{text}: {err}");
    }
    Ok(())
}

/// An `xxd` row whose groups are long enough to decode (`-g 0`, `-g 8`) is
/// still a dump: decoding it would leave the offset and gutter round the text.
#[test]
fn an_xxd_row_is_not_decoded_with_or_without_a_newline() -> TestResult {
    let xml = car_xml();
    let car = hex(&car_sample()?.bytes);
    for end in ["", "\n"] {
        let row = format!("00000000: {car}  ).......{end}");
        let out = cli(&[xml.as_os_str(), os("--strict")], row.as_bytes())?;
        let err = String::from_utf8(out.stderr)?;
        assert_eq!(String::from_utf8(out.stdout)?, row);
        assert_eq!(out.status.code(), Some(1), "{err}");
        assert!(err.contains("looks like a hex dump"), "{err}");
    }
    Ok(())
}

/// `grep -b` puts an offset like `xxd`'s in front of a log line.
#[test]
fn a_log_line_behind_a_byte_offset_is_still_decoded() -> TestResult {
    let car = hex(&car_sample()?.bytes);
    let log = format!("10000000: 12:00:01.481 INFO  gateway rx payload={car}\n");
    let out = cli(&[car_xml().as_os_str()], log.as_bytes())?;
    let decoded = String::from_utf8(out.stdout)?;
    assert!(decoded.contains("payload=Exact Car"), "{decoded}");
    assert_eq!(String::from_utf8(out.stderr)?, "");
    Ok(())
}

/// A long public text, read with every fixture schema: no run is replaced.
#[test]
fn a_text_file_passes_through_unchanged() -> TestResult {
    let text = std::fs::read(repo().join("CHANGELOG.md"))?;
    let args: Vec<std::ffi::OsString> = schema_paths().iter().map(Into::into).collect();
    let args: Vec<&std::ffi::OsStr> = args.iter().map(std::ffi::OsString::as_os_str).collect();
    let out = cli(&args, &text)?;
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout == text, "CHANGELOG.md changed in the filter");
    Ok(())
}

// ---- T11: a terminal never gets control characters ----

const NOTE_XML: &str = r#"<messageSchema package="note" id="77" version="0">
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <composite name="text">
      <type name="length" primitiveType="uint16"/>
      <type name="varData" primitiveType="uint8" length="0" characterEncoding="UTF-8"/>
    </composite>
  </types>
  <message name="Note" id="1"><data name="body" id="1" type="text"/></message>
</messageSchema>"#;

/// A `Note` whose text is `body`.
fn note(body: &str) -> Vec<u8> {
    let mut out = [0u16, 1, 77, 0]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect::<Vec<_>>();
    out.extend(u16::try_from(body.len()).unwrap_or(0).to_le_bytes());
    out.extend(body.as_bytes());
    out
}

/// Anything a terminal could act on: bytes that are not UTF-8 (a lone 0x9B
/// is a CSI to some terminals), or any C0, DEL or C1 control character other
/// than newline and tab.
fn has_control(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes).map_or(true, |text| {
        text.chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    })
}

#[test]
fn a_terminal_never_receives_control_characters_from_the_input() -> TestResult {
    let catalogue = Catalogue::builder().xml("note", NOTE_XML)?.build()?;
    let evil = "\u{1b}[2J\u{9b}31m\u{7}bell";
    let message = note(evil);
    let mut binary = message.clone();
    binary.extend(b"\x00\x1b[2J\x9b\x07 tail");
    let line = format!(
        "log \u{1b}[31mred\u{1b}[0m \u{9b}2J \u{7} {}\nnext\x1b]0;title\x07\n",
        hex(&message)
    );
    for format in [Format::Pretty, Format::Compact, Format::Json] {
        for (input, data) in [
            (Input::Bin, binary.as_slice()),
            (Input::Lines, line.as_bytes()),
        ] {
            let options = Options {
                format,
                input,
                terminal: true,
                ..Options::default()
            };
            let (out, _) = run_in_process(&catalogue, &options, data, vec![])?;
            assert!(!out.is_empty(), "{format:?} {input:?}: nothing shown");
            assert!(
                !has_control(&out),
                "{format:?} {input:?}: {:?}",
                String::from_utf8_lossy(&out)
            );
        }
    }
    // The same line into a pipe keeps its bytes, with the run decoded.
    let options = Options {
        input: Input::Lines,
        ..Options::default()
    };
    let (out, _) = run_in_process(&catalogue, &options, line.as_bytes(), vec![])?;
    let decoded = Inspector::new(&catalogue)
        .inspect(&message)
        .compact()
        .to_string();
    let want = line.replace(&hex(&message), &decoded);
    assert_eq!(String::from_utf8(out)?, want);
    Ok(())
}

// ---- framing names ----

#[test]
fn every_framing_parses_from_the_name_it_prints() {
    use ergo_sbe::ByteOrder::{BigEndian, LittleEndian};
    use ergo_sbe_inspect::{LengthPrefix, PrefixWidth};
    let mut framings = vec![
        Framing::Single,
        Framing::BackToBack,
        Framing::AeronFrame,
        Framing::Scan,
        Framing::Sofh {
            byte_order: BigEndian,
        },
        Framing::Sofh {
            byte_order: LittleEndian,
        },
    ];
    for width in [PrefixWidth::Two, PrefixWidth::Four] {
        for byte_order in [LittleEndian, BigEndian] {
            for includes_prefix in [false, true] {
                framings.push(Framing::LengthPrefix(LengthPrefix {
                    width,
                    byte_order,
                    includes_prefix,
                }));
            }
        }
    }
    framings.push(Framing::SkipThen {
        skip: 10,
        then: Box::new(Framing::Sofh {
            byte_order: BigEndian,
        }),
    });
    for framing in framings {
        let name = framing.to_string();
        assert_eq!(filter::parse_framing(&name), Some(framing), "{name}");
    }
    for bad in [
        "",
        "aeron",
        "length-prefix u8 little-endian payload-only",
        "skip-then x + single",
        "skip-then 3 single",
    ] {
        assert_eq!(filter::parse_framing(bad), None, "{bad:?}");
    }
}

// ---- raw spans ----

#[derive(Clone, Debug)]
enum Part {
    Car,
    Order,
    Noise(usize),
    Zeros(usize),
}

fn part() -> impl Strategy<Value = Part> {
    prop_oneof![
        Just(Part::Car),
        Just(Part::Order),
        (1usize..80).prop_map(Part::Noise),
        (1usize..80).prop_map(Part::Zeros),
    ]
}

fn bytes_of(part: &Part, seed: u64) -> Vec<u8> {
    match part {
        Part::Car => car_sample().map(|s| s.bytes).unwrap_or_default(),
        Part::Order => order_sample(Some(5)).map(|s| s.bytes).unwrap_or_default(),
        Part::Noise(n) => noise(*n, seed),
        Part::Zeros(n) => vec![0; *n],
    }
}

/// An Aeron term: each part in `fragment`-byte fragments, a padding frame
/// after each, and the chain broken after the part `broken` names.
fn term(parts: &[Vec<u8>], fragment: usize, broken: Option<usize>) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, payload) in parts.iter().enumerate() {
        let pieces: Vec<&[u8]> = payload.chunks(fragment.max(1)).collect();
        for (j, piece) in pieces.iter().enumerate() {
            let mut flags = 0;
            if j == 0 {
                flags |= BEGIN;
            }
            if j + 1 == pieces.len() {
                flags |= END;
            }
            let skew = if broken == Some(i) && j == 1 { 32 } else { 0 };
            out.extend(aeron_frame(flags, 1, out.len() + skew, piece));
        }
        let at = out.len();
        out.extend(aeron_frame(0, 0, at, &[0; 32]));
    }
    out
}

/// An Aeron term with every oddity the framing turns into records or
/// skips: a leading padding frame, alignment bytes that are not zero, a
/// padding frame with a body that is not zero, and an unfinished fragmented
/// message followed by zeros.
fn untidy_term(parts: &[Vec<u8>], fragment: usize) -> Vec<u8> {
    let mut out = aeron_frame(0, 0, 0, &[0; 32]);
    for (i, payload) in parts.iter().enumerate() {
        let start = out.len();
        out.extend(aeron_frame(BEGIN | END, 1, start, payload));
        let end = start + 32 + payload.len();
        if i % 2 == 1 && end < out.len() {
            out[end] = 0xaa;
        }
        let at = out.len();
        let body: &[u8] = if i % 2 == 0 { b"PAD-BODY" } else { &[0; 8] };
        out.extend(aeron_frame(0, 0, at, body));
    }
    if let Some(last) = parts.last() {
        let at = out.len();
        let piece = last.get(..fragment.min(last.len())).unwrap_or(&[]);
        out.extend(aeron_frame(BEGIN, 1, at, piece));
        out.extend([0; 64]);
    }
    out
}

fn shared() -> Result<&'static Catalogue, String> {
    static CATALOGUE: std::sync::OnceLock<Result<Catalogue, String>> = std::sync::OnceLock::new();
    CATALOGUE
        .get_or_init(|| common::catalogue().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(Clone::clone)
}

/// The records' starts and `pending_at` cut `0..len` into contiguous spans,
/// each holding its record's payload.
fn check_spans(reading: &Reading<'_>, len: usize) -> Result<(), TestCaseError> {
    let Reading::Framed(f) = reading else {
        return Ok(());
    };
    let starts: Vec<usize> = f.records.iter().map(|r| r.start).collect();
    prop_assert_eq!(
        starts.first().copied().unwrap_or(f.pending_at),
        0,
        "{}",
        f.framing
    );
    prop_assert!(
        f.pending_at <= len,
        "{}: pending_at {} > {len}",
        f.framing,
        f.pending_at
    );
    if f.pending.is_empty() {
        prop_assert_eq!(f.pending_at, len, "{}", f.framing);
    }
    for (i, record) in f.records.iter().enumerate() {
        let end = starts.get(i + 1).copied().unwrap_or(f.pending_at);
        prop_assert!(
            record.start <= end,
            "{}: record {i} ends before it starts",
            f.framing
        );
        prop_assert!(record.start <= record.offset, "{}: record {i}", f.framing);
        if record.fragments == 1 {
            prop_assert!(
                record.offset + record.length <= end,
                "{}: record {i} payload {}..{} outside {}..{end}",
                f.framing,
                record.offset,
                record.offset + record.length,
                record.start
            );
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn records_cut_the_input_into_contiguous_raw_spans(
        parts in proptest::collection::vec(part(), 1..5),
        kind in 0usize..6,
        fragment in 16usize..96,
        broken in proptest::option::of(0usize..5),
        cut in any::<proptest::sample::Index>(),
    ) {
        let catalogue = shared().map_err(TestCaseError::fail)?;
        let payloads: Vec<Vec<u8>> = parts.iter().zip(1u64..).map(|(p, seed)| bytes_of(p, seed)).collect();
        let (stream, framing) = match kind {
            0 => (payloads.iter().flat_map(|p| lp(p)).collect::<Vec<u8>>(), Some(Framing::LengthPrefix(ergo_sbe_inspect::LengthPrefix {
                width: ergo_sbe_inspect::PrefixWidth::Four,
                byte_order: ergo_sbe::ByteOrder::LittleEndian,
                includes_prefix: false,
            }))),
            1 => (payloads.iter().flat_map(|p| {
                let mut h = u32::try_from(p.len() + 6).unwrap_or(u32::MAX).to_be_bytes().to_vec();
                h.extend(0x5be0u16.to_be_bytes());
                h.extend(p);
                h
            }).collect(), Some(Framing::Sofh { byte_order: ergo_sbe::ByteOrder::BigEndian })),
            2 => (term(&payloads, fragment, broken), Some(Framing::AeronFrame)),
            5 => (untidy_term(&payloads, fragment), Some(Framing::AeronFrame)),
            3 => (payloads.concat(), Some(Framing::BackToBack)),
            _ => (payloads.concat(), None),
        };
        // Whole, and cut short so that something is pending.
        let short = stream.get(..cut.index(stream.len() + 1)).unwrap_or(&stream);
        for bytes in [stream.as_slice(), short] {
            for stream_prefix in [false, true] {
                let mut detected = Inspector::new(catalogue).with_stream_prefix(stream_prefix);
                check_spans(&detected.inspect(bytes), bytes.len())?;
                if let Some(framing) = &framing {
                    let mut fixed = Inspector::new(catalogue).with_framing(framing.clone()).with_stream_prefix(stream_prefix);
                    check_spans(&fixed.inspect(bytes), bytes.len())?;
                }
            }
        }
    }
}

// ---- book transcripts ----

/// Compare `bytes` with the checked-in `name` under `tests/book`, or rewrite
/// it with `ERGO_INSPECT_BLESS=1`.
fn check(name: &str, bytes: &[u8]) -> TestResult {
    let path = repo().join("sbe/inspect/tests/book").join(name);
    if std::env::var_os("ERGO_INSPECT_BLESS").is_some() {
        std::fs::write(&path, bytes)?;
        return Ok(());
    }
    let want = std::fs::read(&path)
        .map_err(|e| format!("{}: {e} (run with ERGO_INSPECT_BLESS=1)", path.display()))?;
    assert!(
        bytes == want.as_slice(),
        "{name} changed: check it, then run with ERGO_INSPECT_BLESS=1"
    );
    Ok(())
}

/// What `cat -v` prints: control bytes as `^X`, DEL as `^?`, bytes from
/// 0x80 as `M-` and the low seven bits; newline and tab as they are.
fn cat_v(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for &b in bytes {
        let low = if b >= 0x80 {
            out.extend(b"M-");
            b - 0x80
        } else {
            b
        };
        match low {
            b'\n' | b'\t' if b < 0x80 => out.push(low),
            0x7f => out.extend(b"^?"),
            0..0x20 => out.extend([b'^', low + 0x40]),
            _ => out.push(low),
        }
    }
    out
}

/// The inputs and outputs `book/src/inspect/filter.md` shows, each produced
/// by running the binary as the page says.
#[test]
fn the_filter_chapter_transcripts() -> TestResult {
    let car = car_sample()?.bytes;
    let xml = car_xml();
    // A capture of length-prefixed records: two cars around a record that is
    // not SBE.
    let mut capture = lp(&car);
    capture.extend(lp(b"not an SBE message"));
    capture.extend(lp(&car));
    check("filter-capture.bin", &capture)?;
    let out = cli(&[xml.as_os_str(), os("--format"), os("compact")], &capture)?;
    assert_eq!(out.status.code(), Some(0));
    // The page shows it through `| cat -v`, since the passthrough bytes
    // include NULs.
    check("filter-capture.out.txt", &cat_v(&out.stdout))?;
    // The page says this framing was detected, and names it for --framing.
    let fixed = cli(
        &[
            xml.as_os_str(),
            os("--format"),
            os("compact"),
            os("--framing"),
            os("length-prefix u32 little-endian payload-only"),
        ],
        &capture,
    )?;
    assert_eq!(fixed.stdout, out.stdout);
    let catalogue = Catalogue::builder().path(&xml)?.build()?;
    let reading = Inspector::new(&catalogue).inspect(&capture);
    let Reading::Framed(framed) = &reading else {
        return Err(format!("not framed: {}", reading.compact()).into());
    };
    assert_eq!(
        framed.framing.to_string(),
        "length-prefix u32 little-endian payload-only"
    );
    let out = cli(&[xml.as_os_str(), os("--strict")], &capture)?;
    assert_eq!(out.status.code(), Some(1));
    check("filter-capture.strict.txt", &out.stderr)?;
    // A log with the car as hex and as base64.
    let log = format!(
        "12:00:01.481 INFO  gateway rx len=108 payload={}\n12:00:01.502 INFO  gateway rx payload_b64={}\n12:00:01.503 WARN  gateway slow consumer, 3 messages behind\n",
        hex(&car),
        base64(&car)
    );
    check("filter-log.txt", log.as_bytes())?;
    let out = cli(&[xml.as_os_str()], log.as_bytes())?;
    assert_eq!(out.status.code(), Some(0));
    check("filter-log.out.txt", &out.stdout)?;
    // Not SBE at all: the input comes out as it went in.
    let text = b"not SBE, just text\n";
    let out = cli(&[xml.as_os_str()], text)?;
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(out.stdout, text);
    let out = cli(&[os("--help")], b"")?;
    assert_eq!(out.status.code(), Some(0));
    check("filter-help.txt", &out.stdout)
}

#[test]
fn version_prints_the_name_and_the_version() -> TestResult {
    let want = concat!("sbe-inspect ", env!("CARGO_PKG_VERSION"), "\n");
    for flag in ["-V", "--version"] {
        let out = cli(&[os(flag)], b"")?;
        assert_eq!(out.status.code(), Some(0), "{flag}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), want, "{flag}");
    }
    Ok(())
}

#[test]
fn bad_arguments_exit_2_with_the_usage() -> TestResult {
    let xml = car_xml();
    for args in [
        vec![],
        vec![xml.as_os_str(), os("--format"), os("yaml")],
        vec![xml.as_os_str(), os("--framing"), os("nope")],
        vec![xml.as_os_str(), os("--max-buffer"), os("0")],
        vec![xml.as_os_str(), os("--bogus")],
        vec![os("/nonexistent/schema.xml")],
    ] {
        let out = cli(&args, b"")?;
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        assert!(String::from_utf8_lossy(&out.stderr).starts_with("sbe-inspect: "));
    }
    Ok(())
}

#[test]
fn a_reader_that_closes_the_pipe_is_not_an_error() -> TestResult {
    // `sbe-inspect ... | head -c 1`: the filter must exit 0 when its reader
    // goes away. The reader here is a pipe closed after one byte.
    let car = car_sample()?.bytes;
    let input: Vec<u8> = (0..2000).flat_map(|_| lp(&car)).collect();
    let mut child = Command::new(exe())
        .args([car_xml().as_os_str(), os("--format"), os("compact")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let mut one = [0u8; 1];
    stdout.read_exact(&mut one)?;
    drop(stdout);
    let output = child.wait_with_output()?;
    let _ = writer.join();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

/// A captured frame says where it was from: the `json` output carries the
/// Aeron header's ids, of the first fragment for a reassembled message, and
/// no `frame` where there is no header.
#[test]
fn json_names_the_stream_and_session_of_an_aeron_frame() -> TestResult {
    let car = car_sample()?.bytes;
    let xml = car_xml();
    let mut term = aeron_frame(BEGIN | END, 1, 0, &car);
    let second = term.len();
    term.extend(aeron_frame(BEGIN, 1, second, &car[..32]));
    let third = term.len();
    term.extend(aeron_frame(END, 1, third, &car[32..]));
    let args = [xml.as_os_str(), os("--format"), os("json"), os("--strict")];
    let out = cli(&args, &term)?;
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8(out.stdout)?;
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    for (line, term_offset) in lines.iter().zip([0, second]) {
        let want = format!(
            "{{\"frame\":{{\"session_id\":7,\"stream_id\":1001,\"term_id\":0,\
             \"term_offset\":{term_offset}}},\"type\":\"message\","
        );
        assert!(line.starts_with(&want), "{line}");
    }
    let single = cli(&args, &car)?;
    assert!(String::from_utf8(single.stdout)?.starts_with("{\"type\":\"message\","));
    Ok(())
}

/// The text replaces the hex of a frame in a log line, so it carries the ids
/// that only the frame's header has, in each record.
#[test]
fn json_names_the_stream_and_session_of_a_frame_in_a_log_line() -> TestResult {
    let car = car_sample()?.bytes;
    let xml = car_xml();
    let mut term = aeron_frame(BEGIN | END, 1, 0, &car);
    let second = term.len();
    term.extend(aeron_frame(BEGIN | END, 1, second, &car));
    let hex = hex(&term);
    let mut args = vec![xml.as_os_str(), os("--input"), os("lines")];
    args.extend([os("--format"), os("json"), os("--strict")]);
    for framing in [&["--framing", "aeron-frame"][..], &[]] {
        let mut args = args.clone();
        args.extend(framing.iter().map(|s| os(s)));
        let out = cli(&args, format!("got {hex} ok\n").as_bytes())?;
        assert_eq!(out.status.code(), Some(0), "{framing:?}");
        let text = String::from_utf8(out.stdout)?;
        assert!(
            text.starts_with("got {") && text.ends_with("} ok\n"),
            "{text}"
        );
        for (record, term_offset) in [0, second].into_iter().enumerate() {
            let want = format!(
                "{{\"frame\":{{\"session_id\":7,\"stream_id\":1001,\"term_id\":0,\
                 \"term_offset\":{term_offset}}},\"framing\":\"aeron-frame\",\"record\":{record},"
            );
            assert!(text.contains(&want), "{framing:?}: {want} not in {text}");
        }
    }
    Ok(())
}
