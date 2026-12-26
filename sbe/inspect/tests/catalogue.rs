//! Loading schemas, and the section 15 claim the walker rests on: the header
//! composite, enum valid values and set choices are all reachable from the
//! public `Ir::tokens`, and composite layout is resolved on the top-level
//! composite (the copy inlined into a message is not).

mod common;

use common::{TestResult, repo, schema_paths, tiny_schema};
use ergo_sbe::{SchemaSource, Signal, parse};
use ergo_sbe_inspect::{Catalogue, CatalogueError};

#[test]
fn header_enums_and_sets_are_reachable_from_the_public_tokens() -> TestResult {
    for path in schema_paths() {
        let ir = parse(SchemaSource::file(&path))?;
        let tokens = &ir.tokens;
        let header = tokens
            .iter()
            .position(|t| t.signal == Signal::BeginComposite && t.name == ir.header_type)
            .ok_or_else(|| format!("{}: no top-level {}", path.display(), ir.header_type))?;
        let members: Vec<_> = tokens[header + 1..]
            .iter()
            .take_while(|t| t.signal != Signal::EndComposite)
            .filter(|t| t.signal == Signal::BeginField)
            .map(|t| t.name.as_str())
            .collect();
        for name in ["blockLength", "templateId", "schemaId", "version"] {
            assert!(members.contains(&name), "{}: {name}", path.display());
        }
        for (begin, end) in [
            (Signal::BeginEnum, Signal::EndEnum),
            (Signal::BeginSet, Signal::EndSet),
        ] {
            for (i, t) in tokens.iter().enumerate().filter(|(_, t)| t.signal == begin) {
                let values = tokens[i + 1..]
                    .iter()
                    .take_while(|t| t.signal != end)
                    .filter(|t| t.signal == Signal::Encoding && t.encoding.constant_value.is_some())
                    .count();
                assert!(values > 0, "{}: {} has no values", path.display(), t.name);
            }
        }
    }
    Ok(())
}

#[test]
fn composite_offsets_are_resolved_on_the_top_level_composite_only() -> TestResult {
    let ir = parse(SchemaSource::file(
        repo().join("sbe/inspect/tests/fixtures/be-order.xml"),
    ))?;
    let offset_of = |from: usize, name: &str| {
        ir.tokens[from..]
            .iter()
            .find(|t| t.signal == Signal::BeginField && t.name == name)
            .map(|t| t.encoding.offset)
    };
    let top = ir
        .tokens
        .iter()
        .position(|t| t.signal == Signal::BeginComposite && t.name == "Price")
        .ok_or("no top-level Price")?;
    assert_eq!(ir.tokens[top].encoding.offset, Some(11), "Price size");
    assert_eq!(offset_of(top, "exponent"), Some(Some(10)));
    let message = ir
        .tokens
        .iter()
        .position(|t| t.signal == Signal::BeginMessage)
        .ok_or("no message")?;
    let price = message
        + ir.tokens[message..]
            .iter()
            .position(|t| t.signal == Signal::BeginField && t.name == "price")
            .ok_or("no price field")?;
    // The inlined copy keeps the registry's offsets: declared ones only.
    assert_eq!(offset_of(price + 1, "mantissa"), Some(None));
    assert_eq!(offset_of(price + 1, "exponent"), Some(Some(10)));
    Ok(())
}

#[test]
fn a_directory_skips_and_lists_files_that_are_not_schemas() -> TestResult {
    let dir = repo().join("sbe/inspect/tests/fixtures");
    let catalogue = Catalogue::builder().path(&dir)?.build()?;
    let packages: Vec<_> = catalogue.schemas().map(|s| s.package.as_str()).collect();
    assert_eq!(packages, ["inspect_be"]);
    let skipped: Vec<_> = catalogue
        .skipped()
        .iter()
        .filter_map(|s| s.path.file_name())
        .collect();
    assert_eq!(skipped, ["not-a-schema.xml"]);
    Ok(())
}

#[test]
fn a_file_named_directly_must_load() -> TestResult {
    let bad = repo().join("sbe/inspect/tests/fixtures/not-a-schema.xml");
    let err = Catalogue::builder()
        .path(&bad)
        .err()
        .ok_or("loaded a non-schema")?;
    assert!(
        matches!(&err, CatalogueError::Schema { name, .. } if name.ends_with("not-a-schema.xml"))
    );
    let missing = Catalogue::builder()
        .path(repo().join("no/such/file.xml"))
        .err();
    assert!(matches!(missing, Some(CatalogueError::Io { .. })));
    assert!(matches!(
        Catalogue::builder().build(),
        Err(CatalogueError::Empty)
    ));
    Ok(())
}

#[test]
fn a_dtd_entity_bomb_is_refused_cleanly() -> TestResult {
    let bomb = format!(
        r#"<?xml version="1.0"?>
<!DOCTYPE lolz [<!ENTITY lol "lol"><!ENTITY lol2 "&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;">
<!ENTITY lol3 "&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;">
<!ENTITY lol4 "&lol3;&lol3;&lol3;&lol3;&lol3;&lol3;&lol3;&lol3;&lol3;&lol3;">
<!ENTITY lol5 "&lol4;&lol4;&lol4;&lol4;&lol4;&lol4;&lol4;&lol4;&lol4;&lol4;">
<!ENTITY lol6 "&lol5;&lol5;&lol5;&lol5;&lol5;&lol5;&lol5;&lol5;&lol5;&lol5;">
<!ENTITY lol7 "&lol6;&lol6;&lol6;&lol6;&lol6;&lol6;&lol6;&lol6;&lol6;&lol6;">
<!ENTITY lol8 "&lol7;&lol7;&lol7;&lol7;&lol7;&lol7;&lol7;&lol7;&lol7;&lol7;">
<!ENTITY lol9 "&lol8;&lol8;&lol8;&lol8;&lol8;&lol8;&lol8;&lol8;&lol8;&lol8;">]>
{}"#,
        tiny_schema(
            "bomb",
            1,
            r#"<message name="M" id="1" description="&lol9;"><field name="x" id="1" type="uint8"/></message>"#
        )
    );
    let err = Catalogue::builder()
        .xml("bomb", &bomb)
        .err()
        .ok_or("an entity bomb loaded")?;
    // roxmltree refuses any DTD before ergo-sbe sees the tree.
    let text = err.to_string();
    assert!(matches!(err, CatalogueError::Schema { .. }), "{text}");
    assert!(text.contains("XML with DTD detected"), "{text}");
    Ok(())
}

/// A `ConfigMap` mount that holds `file`: the volume's generation, `..data`
/// linked to it, and one visible link for the first part of the path, to a file
/// or, for `items` paths, to a folder.
#[cfg(unix)]
fn mount(name: &str, file: &str) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    use std::os::unix::fs::symlink;
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("projected-{name}-{}", std::process::id()));
    let target = dir.join("..generation").join(file);
    std::fs::create_dir_all(target.parent().ok_or("no parent")?)?;
    std::fs::write(target, tiny_schema("inside", 1, ""))?;
    symlink("..generation", dir.join("..data"))?;
    let visible = file.split('/').next().ok_or("empty path")?;
    symlink(format!("..data/{visible}"), dir.join(visible))?;
    Ok(dir)
}

fn packages(catalogue: &Catalogue) -> Vec<&str> {
    catalogue.schemas().map(|s| s.package.as_str()).collect()
}

#[cfg(unix)]
#[test]
fn a_directory_path_reads_a_configmap_mount_once() -> TestResult {
    let dir = mount("flat", "car.xml")?;
    let catalogue = Catalogue::builder().path(&dir)?.build()?;
    assert_eq!(packages(&catalogue), ["inside"]);
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_directory_path_reads_configmap_items_in_subfolders_once() -> TestResult {
    let dir = mount("items", "venues/car.xml")?;
    let catalogue = Catalogue::builder().path(&dir)?.build()?;
    assert_eq!(packages(&catalogue), ["inside"]);
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

/// The scans behind `--schema-dir --recursive` and the tools' `--schema DIR`
/// enter the folder link a volume makes, and no other.
#[cfg(unix)]
#[test]
fn a_recursive_scan_reads_configmap_items_in_subfolders() -> TestResult {
    let dir = mount("scanned-items", "venues/car.xml")?;
    let outside = dir.with_extension("outside");
    std::fs::create_dir_all(&outside)?;
    std::fs::write(outside.join("other.xml"), tiny_schema("outside", 2, ""))?;
    std::os::unix::fs::symlink(&outside, dir.join("other"))?;

    let mut scanned = Catalogue::builder();
    scanned.add_directory(&dir, true, None, |_, _| {})?;
    assert_eq!(packages(&scanned.build()?), ["inside"]);
    let named = Catalogue::builder().bounded_path(&dir)?.build()?;
    assert_eq!(packages(&named), ["inside"]);
    std::fs::remove_dir_all(dir)?;
    std::fs::remove_dir_all(outside)?;
    Ok(())
}

/// A Kubernetes `ConfigMap` mount: each file is a link into `..data`, which links
/// to the current generation beside them. A directory scan reads it; a link
/// that leaves the scanned directory is still refused.
#[cfg(unix)]
#[test]
fn a_directory_scan_follows_links_only_inside_the_directory() -> TestResult {
    use std::os::unix::fs::symlink;
    let scratch = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("projected-{}", std::process::id()));
    let dir = scratch.join("mount");
    let generation = dir.join("..generation");
    std::fs::create_dir_all(&generation)?;
    std::fs::write(generation.join("car.xml"), tiny_schema("inside", 1, ""))?;
    symlink("..generation", dir.join("..data"))?;
    symlink("..data/car.xml", dir.join("car.xml"))?;

    let mut builder = Catalogue::builder();
    builder.add_directory(&dir, false, None, |_, _| {})?;
    let catalogue = builder.build()?;
    let packages: Vec<_> = catalogue.schemas().map(|s| s.package.as_str()).collect();
    assert_eq!(packages, ["inside"]);

    // A refused file is named as the scan saw it, not by where its link leads.
    std::fs::write(generation.join("bad.xml"), [0xff_u8])?;
    symlink("..data/bad.xml", dir.join("bad.xml"))?;
    let err = Catalogue::builder()
        .add_directory(&dir, false, Some("bad.xml"), |_, _| {})
        .err()
        .ok_or("a file that is not UTF-8 loaded")?;
    assert!(
        matches!(&err, CatalogueError::Unsupported { name, reason }
            if *name == dir.join("bad.xml").display().to_string() && reason.contains("UTF-8")),
        "{err:?}"
    );

    std::fs::write(scratch.join("outside.xml"), tiny_schema("outside", 2, ""))?;
    symlink("../outside.xml", dir.join("out.xml"))?;
    let err = Catalogue::builder()
        .add_directory(&dir, false, Some("out.xml"), |_, _| {})
        .err()
        .ok_or("a link out of the directory was followed")?;
    assert!(
        matches!(&err, CatalogueError::Unsupported { name, reason }
            if *name == dir.join("out.xml").display().to_string()
                && reason.contains("leaves the scanned directory")),
        "{err:?}"
    );
    std::fs::remove_dir_all(scratch)?;
    Ok(())
}
