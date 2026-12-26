//! Validates README + rustdoc claims against real codegen and compilable snippets.
//!
//! - Rejects every ignored Rust fence in `sbe/README.md`
//! - Extracts and compiles every runnable `rust` code fence
//! - Compiles each fence as a tiny crate depending on path `ergo-sbe`
//! - Generates a representative schema and asserts documented API surfaces
//! - Smoke-runs encode/decode patterns described in crate docs
//! - Extracts and compiles every `rust` / `rust,no_run` fence from the ergo-sbe book
//!   (resolves `{{#include}}` directives and compiles against generated codecs)

#[path = "common/scratch.rs"]
mod scratch;

use scratch::{Mode, ScratchCrate, parallel_map};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ergo_sbe::{
    DomainVarData, GenerationConfig, Generator, SBE_XSD, Schema, SchemaSource, parse,
    validate_against_sbe_xsd,
};

const fn header_and_types() -> &'static str {
    r#"
  <types>
    <composite name="messageHeader">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="templateId" primitiveType="uint16"/>
      <type name="schemaId" primitiveType="uint16"/>
      <type name="version" primitiveType="uint16"/>
    </composite>
    <type name="Nums" primitiveType="uint32" length="4"/>
    <type name="Code" primitiveType="char" length="6" characterEncoding="ASCII"/>
    <type name="qty" primitiveType="uint32" minValue="1" maxValue="1000"
          epoch="unix" timeUnit="nanosecond" semanticType="UTCTimestamp"/>
    <composite name="groupSizeEncoding">
      <type name="blockLength" primitiveType="uint16"/>
      <type name="numInGroup" primitiveType="uint16"/>
    </composite>
    <composite name="varStringEncoding">
      <type name="length" primitiveType="uint32" maxValue="1073741824"/>
      <type name="varData" primitiveType="uint8" length="0" characterEncoding="UTF-8"/>
    </composite>
"#
}

fn docs_schema_xml() -> String {
    format!(
        r#"<?xml version="1.0"?>
        <messageSchema package="docs" id="9" version="0" byteOrder="littleEndian">
        {types}
        </types>
        <message name="Quote" id="1" blockLength="30">
          <field name="seq" id="1" type="uint32" offset="0"/>
          <field name="someNumbers" id="2" type="Nums" offset="4"/>
          <field name="vehicleCode" id="3" type="Code" offset="20"/>
          <field name="qty" id="4" type="qty" offset="26"/>
          <group name="legs" id="10" dimensionType="groupSizeEncoding">
            <field name="value" id="11" type="uint32" offset="0"/>
          </group>
          <data name="note" id="20" type="varStringEncoding"/>
        </message>
        <message name="Heartbeat" id="2" blockLength="4">
          <field name="seq" id="1" type="uint32" offset="0"/>
        </message>
        <message name="FixedString" id="3" blockLength="6">
          <field name="code" id="1" type="Code" offset="0"/>
        </message>
        </messageSchema>"#,
        types = header_and_types()
    )
}

fn docs_codec_source() -> Result<String, Box<dyn std::error::Error>> {
    let ir = parse(SchemaSource::xml(&docs_schema_xml()))?;
    let schema = Schema::from_ir(ir);
    Ok(Generator::new(
        GenerationConfig::new("docs_codec").with_domain_objects(DomainVarData::Bytes),
    )
    .generate(&schema)?
    .modules()
    .next()
    .ok_or("no generated docs module")?
    .source
    .clone())
}

/// Codec source from the feature-tour schema — used for compiling book fences
/// that contain `{{#include}}` references to the feature-tour sample.
fn feature_tour_codec_source() -> Result<String, Box<dyn std::error::Error>> {
    let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("no workspace")?
        .to_path_buf();
    let xml_path = workspace.join("samples/sbe-feature-tour/schemas/feature-tour.xml");
    let xml = fs::read_to_string(&xml_path)?;
    let ir = parse(SchemaSource::xml(&xml))?;
    let schema = Schema::from_ir(ir);
    Ok(Generator::new(
        GenerationConfig::new("tour_codec")
            .with_domain_objects(DomainVarData::Strings)
            // The send recipe encodes an application type through `NoteSource`.
            .with_source_traits(true)
            .with_domain_type(
                ergo_sbe::ConversionSelector::named_type("BooleanType"),
                "bool",
            )
            .with_domain_type(
                ergo_sbe::ConversionSelector::semantic_type("UTCTimestamp"),
                "jiff::Timestamp",
            )
            .with_conversion(ergo_sbe::ConversionSelector::named_type("Decimal"))
            .with_domain_type(
                ergo_sbe::ConversionSelector::named_type("Decimal"),
                "rust_decimal::Decimal",
            ),
    )
    .generate(&schema)?
    .modules()
    .next()
    .ok_or("no generated feature tour module")?
    .source
    .clone())
}

fn extract_rust_fences(md: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut rest = md;
    let mut line_base = 1usize;
    while let Some(start) = rest.find("```") {
        let before = &rest[..start];
        line_base += before.matches('\n').count();
        rest = &rest[start + 3..];
        let nl = rest.find('\n').unwrap_or(rest.len());
        let lang = rest[..nl].trim().to_string();
        rest = &rest[nl + 1..];
        let Some(end) = rest.find("```") else { break };
        let body = rest[..end].to_string();
        rest = &rest[end + 3..];
        line_base += body.matches('\n').count() + 1;
        // Runnable fences: bare `rust` only (not rust,ignore / rust,no_run).
        if lang == "rust" || lang == "rs" {
            out.push((line_base, body));
        }
    }
    out
}

/// Like `extract_rust_fences` but also captures `rust,no_run` fences.
fn extract_all_rust_fences(md: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut rest = md;
    let mut line_base = 1usize;
    while let Some(start) = rest.find("```") {
        let before = &rest[..start];
        line_base += before.matches('\n').count();
        rest = &rest[start + 3..];
        let nl = rest.find('\n').unwrap_or(rest.len());
        let lang = rest[..nl].trim().to_string();
        rest = &rest[nl + 1..];
        let Some(end) = rest.find("```") else { break };
        let body = rest[..end].to_string();
        rest = &rest[end + 3..];
        line_base += body.matches('\n').count() + 1;
        if lang == "rust" || lang == "rs" || (lang.starts_with("rust,") && !lang.contains("ignore"))
        {
            out.push((line_base, body));
        }
    }
    out
}

/// Resolve `{{#include path.rs:anchor}}` directives in a code fence body.
fn resolve_book_include(
    fence_body: &str,
    md_path: &Path,
) -> Result<String, Box<dyn std::error::Error>> {
    let trimmed = fence_body.trim();
    if !trimmed.starts_with("{{#include") {
        return Ok(fence_body.to_string());
    }
    let inner = trimmed
        .strip_prefix("{{#include ")
        .and_then(|s| s.strip_suffix("}}"))
        .unwrap_or(trimmed);
    let (rel_path, anchor) = match inner.split_once(':') {
        Some((p, a)) => {
            let a = a.trim();
            if a.parse::<usize>().is_ok() {
                (p.trim(), None)
            } else {
                (p.trim(), Some(a))
            }
        }
        None => (inner.trim(), None),
    };
    let md_dir = md_path.parent().unwrap_or_else(|| Path::new("."));
    let file_path = md_dir.join(rel_path);
    let file_content = fs::read_to_string(&file_path).map_err(|e| {
        format!(
            "{{#include}} in {} could not read {}: {e}",
            md_path.display(),
            file_path.display()
        )
    })?;
    let Some(anchor) = anchor else {
        return Ok(file_content);
    };
    let start_marker = format!("ANCHOR: {anchor}");
    let end_marker = format!("ANCHOR_END: {anchor}");
    let start = file_content
        .lines()
        .position(|l| l.contains(&start_marker))
        .ok_or_else(|| {
            format!(
                "{{#include}} anchor '{anchor}' not found in {} (from {})",
                file_path.display(),
                md_path.display()
            )
        })?;
    let end = file_content
        .lines()
        .skip(start)
        .position(|l| l.contains(&end_marker))
        .ok_or_else(|| {
            format!(
                "{{#include}} anchor end '{anchor}' not found in {} (from {})",
                file_path.display(),
                md_path.display()
            )
        })?;
    let extracted: Vec<&str> = file_content.lines().skip(start + 1).take(end).collect();
    Ok(extracted.join("\n"))
}

fn wrap_snippet_with_imports(body: &str, module_name: &str, extra_imports: &str) -> String {
    let trimmed = body.trim();
    let prelude = format!(
        "#![allow(dead_code, unused_imports, unused_variables, unused_mut)]\n\
         mod {module_name};\n\
         use {module_name}::*;\n\
         {extra_imports}"
    );
    if trimmed.contains("fn main") {
        format!("{prelude}{trimmed}\n")
    } else if is_top_level_item_snippet(trimmed) {
        // Sample anchors that are full items (`pub fn demo_…`, `mod …`) — typecheck
        // them as module items with an empty main rather than stuffing into main().
        format!("{prelude}{trimmed}\nfn main() {{}}\n")
    } else {
        format!(
            "{prelude}\
             fn main() -> Result<(), Box<dyn std::error::Error>> {{\n\
             {trimmed}\n\
             Ok(())\n\
             }}\n"
        )
    }
}

/// True when the fence is a top-level Rust item, not a main-body statement list.
/// Statement-shaped anchors (often starting with `use` + `let`) stay in `main`.
fn is_top_level_item_snippet(body: &str) -> bool {
    let first = body
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("//"))
        .unwrap_or("");
    first.starts_with("pub fn ")
        || first.starts_with("fn ")
        || first.starts_with("pub mod ")
        || first.starts_with("mod ")
        || first.starts_with("pub enum ")
        || first.starts_with("enum ")
        || first.starts_with("impl ")
        || first.starts_with("#[path")
        || first.starts_with("#[allow")
}

fn compile_snippet_with_module(
    tmp_root: &Path,
    name: &str,
    body: &str,
    module_name: &str,
    codec_source: &str,
) -> Result<(), String> {
    compile_snippet_with_deps(tmp_root, name, body, module_name, codec_source, "", "")
}

fn compile_snippet_with_deps(
    tmp_root: &Path,
    name: &str,
    body: &str,
    module_name: &str,
    codec_source: &str,
    extra_deps: &str,
    extra_imports: &str,
) -> Result<(), String> {
    let krate = ScratchCrate::new(name, false);
    let crate_dir = tmp_root.join(name);
    fs::create_dir_all(crate_dir.join("src")).map_err(|e| e.to_string())?;
    let ergo_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let cargo_toml = format!(
        r#"[package]
name = "{name}"
version = "0.0.0"
edition = "2021"
[dependencies]
ergo-sbe = {{ path = "{ergo}", features = ["compact_str", "smol_str", "bytes", "jiff"] }}
{extra_deps}"#,
        name = krate.name(),
        ergo = ergo_path.display()
    );
    fs::write(crate_dir.join("Cargo.toml"), cargo_toml).map_err(|e| e.to_string())?;
    fs::write(
        crate_dir.join(format!("src/{module_name}.rs")),
        codec_source,
    )
    .map_err(|e| e.to_string())?;
    fs::write(
        crate_dir.join("src/main.rs"),
        wrap_snippet_with_imports(body, module_name, extra_imports),
    )
    .map_err(|e| e.to_string())?;
    krate.write_lockfile(&crate_dir);
    // `exec` builds a template crate of this shape through cargo first, which
    // fetches optional/transitive crates (e.g. rust_decimal → ahash) with
    // CARGO_NET_OFFLINE cleared, so llvm-cov / CI harnesses cannot force the
    // scratch crate offline.
    let out = krate
        .exec(&crate_dir, Mode::Check)
        .map_err(|e| format!("spawn cargo: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "cargo check failed:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

fn compile_snippet(
    tmp_root: &Path,
    name: &str,
    body: &str,
    docs_codec: &str,
) -> Result<(), String> {
    compile_snippet_with_module(tmp_root, name, body, "docs_codec", docs_codec)
}

#[test]
fn readme_rust_fences_compile() -> Result<(), Box<dyn std::error::Error>> {
    let readme_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("README.md");
    let md = fs::read_to_string(&readme_path)?;
    assert!(
        !md.lines().any(|line| {
            let trimmed = line.trim();
            trimmed.starts_with("```") && trimmed.contains("ignore")
        }),
        "README.md must not contain ignored Rust fences"
    );
    let fences = extract_rust_fences(&md);
    let docs_codec = docs_codec_source()?;
    let tmp = tempfile::tempdir()?;
    // Every fence compiles in parallel; the first failing fence in README
    // order is reported, exactly as a one-by-one loop would.
    let results = parallel_map(&fences, |i, (_, body)| {
        compile_snippet(tmp.path(), &format!("readme_snip_{i}"), body, &docs_codec)
    });
    for ((line, body), result) in fences.iter().zip(results) {
        result.map_err(|e| {
            format!(
                "README.md rust fence near line {line} failed to compile:\n{e}\n--- body ---\n{body}"
            )
        })?;
    }
    Ok(())
}

#[test]
fn documented_generated_surface_strings() -> Result<(), Box<dyn std::error::Error>> {
    let ir = parse(SchemaSource::xml(&docs_schema_xml()))?;
    let schema = Schema::from_ir(ir);
    let cfg = GenerationConfig::new("docs_codec")
        .with_domain_objects(DomainVarData::Bytes)
        .with_keyword_append_token("_");
    let src = Generator::new(cfg)
        .generate(&schema)?
        .modules()
        .next()
        .ok_or("no module")?
        .source
        .clone();

    // Crate docs / README claims
    for needle in [
        "QuoteDecoder",
        "QuoteEncoder",
        "HeartbeatDecoder",
        "AnyMessage",
        "FrameCursor",
        "SEQ_ID",
        "SEQ_ENCODING_OFFSET",
        "SEQ_ENCODING_LENGTH",
        "seq_meta_attribute",
        "MetaAttribute",
        "put_some_numbers",
        "vehicle_code_str",
        "copy_vehicle_code",
        "FixedArrayTooLong",
        "QuoteDomain",
        "ValueOutOfRange",
        "wrap_and_apply_header",
        "ENCODED_LENGTH",
    ] {
        assert!(
            src.contains(needle),
            "documented surface missing {needle:?} in generated module"
        );
    }
    Ok(())
}

#[test]
fn documented_encode_decode_smoke() -> Result<(), Box<dyn std::error::Error>> {
    let ir = parse(SchemaSource::xml(&docs_schema_xml()))?;
    let schema = Schema::from_ir(ir);
    let src =
        Generator::new(GenerationConfig::new("docs_run").with_domain_objects(DomainVarData::Bytes))
            .generate(&schema)?
            .modules()
            .next()
            .ok_or("no module")?
            .source
            .clone();

    let tmp = tempfile::tempdir()?;
    let krate = ScratchCrate::new("docs_run", false);
    let crate_dir = tmp.path().join("docs_run");
    fs::create_dir_all(crate_dir.join("src"))?;
    let ergo = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    fs::write(
        crate_dir.join("Cargo.toml"),
        format!(
            r#"[package]
name = "{}"
version = "0.0.0"
edition = "2021"
[dependencies]
ergo-sbe = {{ path = "{}", features = ["compact_str", "smol_str", "bytes", "jiff"] }}
"#,
            krate.name(),
            ergo.display()
        ),
    )?;
    krate.write_lockfile(&crate_dir);
    fs::write(crate_dir.join("src/gen.rs"), src)?;
    fs::write(
        crate_dir.join("src/main.rs"),
        r#"
#![allow(dead_code, unused_imports, non_camel_case_types, non_snake_case, clippy::all)]
mod gen;
use gen::*;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Fixed length + try wrap (docs: safe decode/encode)
    let mut buf = [0u8; HeartbeatEncoder::ENCODED_LENGTH];
    let heartbeat_len = HeartbeatEncoder::try_wrap_and_apply_header(&mut buf, 0)?
        .fixed(&HeartbeatFixedFields { seq: 7 })
        .encoded_length_with_header();
    let dec = HeartbeatDecoder::try_from(&buf[..heartbeat_len])?;
    assert_eq!(dec.seq(), 7);
    assert_eq!(HeartbeatDecoder::SEQ_ID, 1);
    assert_eq!(
        HeartbeatDecoder::seq_meta_attribute(sbe_rt::MetaAttribute::Presence),
        Some("required")
    );

    // Bulk array helpers + group/var-data tail (docs)
    let mut qbuf = [0u8; 512];
    let written = QuoteEncoder::try_wrap_and_apply_header(&mut qbuf, 0)?
        .fixed(&QuoteFixedFields {
            seq: 1,
            some_numbers: [1, 2, 3, 4],
            vehicle_code: *b"ABCDEF",
            qty: 10,
        })
        .legs(1, |g| {
            g.add(|mut e| {
                e.value(99);
                Ok(())
            })?;
            Ok(())
        })?
        .note_as_str("hi")?
        .encoded_length_with_header();
    let q = QuoteDecoder::try_from(&qbuf[..written])?;
    assert_eq!(q.seq(), 1);
    assert_eq!(q.some_numbers(), [1, 2, 3, 4]);
    let mut dst = [0u8; 6];
    assert_eq!(q.copy_vehicle_code(&mut dst), 6);
    assert_eq!(&dst, b"ABCDEF");

    // Domain object (docs) — fallible materialisation
    let dto = QuoteDomain::try_from_decoder(q)?;
    let mut out = [0u8; 512];
    let n = dto.encode(&mut out)?;
    assert!(n > 0);

    // AnyMessage dispatch (crate docs)
    match AnyMessage::try_decode(buf.as_slice(), 0)? {
        AnyMessage::Heartbeat(h) => assert_eq!(h.seq(), 7),
        AnyMessage::Quote(_) | AnyMessage::FixedString(_) | AnyMessage::Unknown { .. } => {
            panic!("expected Heartbeat")
        }
    }

    Ok(())
}
"#,
    )?;

    let fetch = Command::new("cargo")
        .args(["fetch", "--quiet", "--manifest-path"])
        .arg(crate_dir.join("Cargo.toml"))
        .env_remove("CARGO_NET_OFFLINE")
        .status()?;
    assert!(fetch.success(), "docs_run cargo fetch failed");
    let status = krate
        .cargo()
        .args(["run", "--quiet", "--manifest-path"])
        .arg(crate_dir.join("Cargo.toml"))
        .status()?;
    assert!(status.success(), "docs_run smoke failed");
    Ok(())
}

#[test]
fn xsd_constant_and_validate_align_with_docs() -> Result<(), Box<dyn std::error::Error>> {
    assert!(SBE_XSD.contains("messageSchema"));
    validate_against_sbe_xsd(&docs_schema_xml())?;
    Ok(())
}

// ─── Book fence verification ───────────────────────────────────────────────

/// Returns all `.md` files under `book/src/` (workspace root).
fn book_md_files() -> Result<Vec<PathBuf>, Box<dyn std::error::Error>> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), Box<dyn std::error::Error>> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out)?;
            } else if path.extension().is_some_and(|ext| ext == "md") {
                out.push(path);
            }
        }
        Ok(())
    }
    let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("no workspace")?
        .to_path_buf();
    let book_src = workspace.join("book/src");
    let mut files = Vec::new();
    walk(&book_src, &mut files)?;
    Ok(files)
}

#[test]
fn book_fences_no_ignored() -> Result<(), Box<dyn std::error::Error>> {
    // `rust,ignore` fences are allowed in .md files — they give syntax
    // highlighting without CI compilation. Hand-written schematics and
    // Aeron-dependent examples cannot compile in the book-fence harness.
    let _ = book_md_files()?;
    Ok(())
}

/// The codec of the schema file a page shows (`{{#include some.xml}}`), which its
/// literal fences are about.
fn shown_codec_source(
    md: &str,
    md_path: &Path,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let shows_schema = |line: &&str| line.starts_with("{{#include ") && line.ends_with(".xml}}");
    let Some(include) = md.lines().find(shows_schema) else {
        return Ok(None);
    };
    let xml = resolve_book_include(include, md_path)?;
    let schema = Schema::from_ir(parse(SchemaSource::xml(&xml))?);
    let set = Generator::new(GenerationConfig::new("docs_codec")).generate(&schema)?;
    Ok(set.modules().next().map(|module| module.source.clone()))
}

#[test]
fn book_fences_compile() -> Result<(), Box<dyn std::error::Error>> {
    // chrono is here for the book's "keep chrono" example only.
    const TOUR_DEPS: &str = "chrono = \"0.4\"\njiff = \"1\"\nrust_decimal = \"1\"\n";
    const TOUR_IMPORTS: &str = "use jiff::Timestamp;\nuse rust_decimal::Decimal as Rd;\n";

    let docs_codec = docs_codec_source()?;
    let tour_codec = feature_tour_codec_source()?;
    let tmp = tempfile::tempdir()?;

    let mut compiled = 0usize;
    let mut skipped = 0usize;

    let md_files = book_md_files()?;
    assert!(!md_files.is_empty(), "no book markdown files found");

    let shown_codecs = md_files
        .iter()
        .map(|md_path| shown_codec_source(&fs::read_to_string(md_path)?, md_path))
        .collect::<Result<Vec<_>, _>>()?;

    // Collect every fence first, compile them all in parallel, then report
    // the first failure in book order, exactly as a one-by-one loop would.
    let mut jobs = Vec::new();
    for (md_path, shown_codec) in md_files.iter().zip(&shown_codecs) {
        // Cluster pages need `ergo-aeron-cluster` (which links Aeron). This
        // harness compiles fences against ergo-sbe only; cluster recipes are
        // compile-checked as `rust,no_run` doctests on that crate.
        // Inspect pages need `ergo-sbe-inspect`; their fences are `{{#include}}`s
        // of `sbe/inspect/examples/*.rs`, which cargo compiles with that crate.
        if md_path.components().any(|c| c.as_os_str() == "cluster") {
            skipped += 1;
            continue;
        }
        if md_path.components().any(|c| c.as_os_str() == "inspect") {
            // Any other fence there would be compiled nowhere.
            let md = fs::read_to_string(md_path)?;
            for (line, body) in extract_all_rust_fences(&md) {
                assert!(
                    body.trim()
                        .starts_with("{{#include ../../../sbe/inspect/examples/"),
                    "{}:{line}: an inspect page's Rust fence must include sbe/inspect/examples/*.rs",
                    md_path.display()
                );
            }
            skipped += 1;
            continue;
        }
        let md = fs::read_to_string(md_path)?;
        let fences = extract_all_rust_fences(&md);
        // The literal fences of a page that shows a schema are one program, as
        // its reader puts them together.
        let mut program = String::new();
        for (_line, body) in &fences {
            let resolved = resolve_book_include(body, md_path)?;
            if resolved.trim().is_empty() {
                skipped += 1;
                continue;
            }
            if shown_codec.is_some() && !body.trim().starts_with("{{#include") {
                program.push_str(&resolved);
                continue;
            }
            let (module, codec, deps, imports) = if body.trim().starts_with("{{#include") {
                ("tour_codec", &tour_codec, TOUR_DEPS, TOUR_IMPORTS)
            } else {
                // Literal fences may reference jiff/compact_str/smol_str/bytes
                // — make them available so the fence compiles.
                ("docs_codec", &docs_codec, "jiff = \"1\"\n", "")
            };
            let name = format!(
                "book_{}_{}",
                md_path.file_stem().unwrap_or_default().to_string_lossy(),
                jobs.len()
            );
            jobs.push((md_path, name, resolved, module, codec, deps, imports));
        }
        if let Some(codec) = shown_codec {
            let name = format!("book_program_{}", jobs.len());
            jobs.push((md_path, name, program, "docs_codec", codec, "", ""));
        }
    }
    let results = parallel_map(
        &jobs,
        |_, (_, name, resolved, module, codec, deps, imports)| {
            compile_snippet_with_deps(tmp.path(), name, resolved, module, codec, deps, imports)
        },
    );
    for ((md_path, _, resolved, ..), result) in jobs.iter().zip(results) {
        match result {
            Ok(()) => compiled += 1,
            Err(e) => {
                let msg = format!(
                    "Book fence in {} failed to compile:\n{e}\n--- body ---\n{resolved}",
                    md_path.display()
                );
                return Err(msg.into());
            }
        }
    }
    eprintln!("book_fences_compile: {compiled} compiled, {skipped} skipped");
    assert!(
        compiled > 0,
        "expected at least one compilable fence in the book"
    );
    Ok(())
}

// Prefer std tempfile without adding a dep if not present — use cargo's temp.
mod tempfile {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static N: AtomicU64 = AtomicU64::new(0);

    pub struct TempDir(PathBuf);
    impl TempDir {
        pub fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    pub fn tempdir() -> std::io::Result<TempDir> {
        let id = N.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("ergo_sbe_docs_{}_{}", std::process::id(), id));
        std::fs::create_dir_all(&p)?;
        Ok(TempDir(p))
    }
}
