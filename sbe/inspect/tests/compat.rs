//! Exercise the schema comparison as a command, including its CI exit status.

mod common;

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::{TestResult, repo};

fn schema(name: &str) -> PathBuf {
    repo().join("sbe/tests/fixtures/schemas").join(name)
}

fn compare(old: &Path, new: &Path, code: i32) -> Result<String, Box<dyn Error>> {
    let out = Command::new(env!("CARGO_BIN_EXE_sbe-inspect"))
        .arg("compat")
        .arg(old)
        .arg(new)
        .output()?;
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    Ok(String::from_utf8(out.stdout)?)
}

#[test]
fn accepts_versioned_fixed_extensions_in_messages_and_groups() -> TestResult {
    for (old, new, added) in [
        (
            "example-schema.xml",
            "example-extension-schema.xml",
            "Car.uuid",
        ),
        (
            "versioned-message-v1.xml",
            "versioned-message-v2.xml",
            "FieldC2",
        ),
        (
            "group-versioning-v1.xml",
            "group-versioning-v2.xml",
            "entries.flags",
        ),
    ] {
        let report = compare(&schema(old), &schema(new), 0)?;
        assert!(
            report.contains("added") && report.contains(added),
            "{report}"
        );
    }
    Ok(())
}

#[test]
fn rejects_wire_changes_including_same_width_replacements() -> TestResult {
    let old = schema("car.xml");
    let xml = std::fs::read_to_string(&old)?;
    let new = Path::new(env!("CARGO_TARGET_TMPDIR")).join("changed-car.xml");
    for (before, after, reason) in [
        ("littleEndian", "bigEndian", "byteOrder"),
        (r#"id="1""#, r#"id="2""#, "schemaId"),
        (r#"name="Car" id="1""#, r#"name="Car" id="2""#, "removed"),
        (
            r#"id="1" type="uint32""#,
            r#"id="99" type="uint32""#,
            "removed",
        ),
        (
            r#"type="ModelYear""#,
            r#"type="ModelYear" offset="5""#,
            "moved",
        ),
        (
            r#"name="ModelYear" primitiveType="uint16""#,
            r#"name="ModelYear" primitiveType="int16""#,
            "retyped",
        ),
        (
            r#"type="ModelYear""#,
            r#"type="ModelYear" sinceVersion="1""#,
            "sinceVersion",
        ),
        (
            r#"name="version" primitiveType="uint16""#,
            r#"name="version" primitiveType="uint32""#,
            "header",
        ),
        (
            r#"name="capacity" primitiveType="uint16""#,
            r#"name="capacity" primitiveType="int16""#,
            "Car.engine",
        ),
        (
            r#"id="16" type="float""#,
            r#"id="16" type="int32""#,
            "Car.performanceFigures.acceleration.seconds",
        ),
        (
            r#"name="numInGroup" primitiveType="uint16""#,
            r#"name="numInGroup" primitiveType="uint32""#,
            "Car.fuelFigures",
        ),
        (
            r#"name="manufacturer" id="17""#,
            r#"name="earlier" id="20" type="varStringEncoding"/><data name="manufacturer" id="17""#,
            "moved",
        ),
        (
            r#"name="engine" id="8" type="Engine"/>"#,
            r#"name="engine" id="8" type="Engine"/><field name="extra" id="19" type="uint8"/>"#,
            "sinceVersion",
        ),
        (
            r#"id="18" type="varStringEncoding"/>"#,
            r#"id="18" type="varStringEncoding"/><data name="extra" id="19" type="varStringEncoding"/>"#,
            "sinceVersion",
        ),
    ] {
        std::fs::write(&new, xml.replacen(before, after, 1))?;
        let report = compare(&old, &new, 1)?;
        assert!(report.contains(reason), "{before} -> {after}: {report}");
    }
    Ok(())
}

#[test]
fn rejects_changed_enum_value_ref_in_group() -> TestResult {
    check_constant_change(
        "nested-group-constant-fields.xml",
        "Model.A",
        "Model.B",
        "Outer.rows.k",
    )
}

#[test]
fn rejects_changed_uint8_value_ref_in_message() -> TestResult {
    check_constant_change(
        "value-ref-schema.xml",
        "TimeUnit.millisecond",
        "TimeUnit.second",
        "MsgTwo.timeUnitTypeOne",
    )
}

#[test]
fn rejects_renumbered_enum_used_only_by_numeric_constants() -> TestResult {
    // An enum-typed field would expose the renumbering on its own.
    let xml = std::fs::read_to_string(schema("value-ref-schema.xml"))?
        .replace(r#"type="TimeUnit""#, r#"type="uint8""#);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let old = dir.join("numeric-refs.xml");
    let new = dir.join("renumbered-refs.xml");
    std::fs::write(&old, &xml)?;
    std::fs::write(&new, xml.replace(">6</validValue>", ">5</validValue>"))?;
    assert!(compare(&old, &new, 0)?.contains("compatible"));

    std::fs::write(&new, xml.replace(">9</validValue>", ">8</validValue>"))?;
    let report = compare(&old, &new, 1)?;
    for field in ["MsgOne.timestampComposite", "MsgFive.testConstantTwoField"] {
        assert!(
            report.contains(&format!("breaking: retyped {field} ")),
            "{report}"
        );
    }
    std::fs::write(&new, xml.replace(">3</validValue>", ">4</validValue>"))?;
    assert!(compare(&old, &new, 1)?.contains("breaking: retyped MsgTwo.timeUnitTypeOne "));
    Ok(())
}

#[test]
fn rejects_changed_numeric_constant_in_message() -> TestResult {
    check_constant_change(
        "value-ref-schema.xml",
        ">7</type>",
        ">8</type>",
        "MsgFour.testConstantOneField",
    )
}

#[test]
fn rejects_changed_char_constant_in_nested_group() -> TestResult {
    check_constant_change(
        "nested-group-constant-fields.xml",
        "Huzzah",
        "Hurrah",
        "Outer.rows.cells.z",
    )
}

fn check_constant_change(fixture: &str, before: &str, after: &str, field: &str) -> TestResult {
    let old = schema(fixture);
    let xml = std::fs::read_to_string(&old)?;
    let new = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{field}.xml"));
    std::fs::write(&new, xml.replacen(before, after, 1))?;
    let report = compare(&old, &new, 1)?;
    assert!(
        report.contains(&format!("breaking: retyped {field} ")),
        "{report}"
    );
    Ok(())
}

#[test]
fn checks_padding_and_accepts_equivalent_offsets_and_aliases() -> TestResult {
    let car = schema("car.xml");
    let xml = std::fs::read_to_string(&car)?;
    let padded = Path::new(env!("CARGO_TARGET_TMPDIR")).join("padded-car.xml");
    std::fs::write(
        &padded,
        xml.replace(r#"type="ModelYear""#, r#"type="uint16" offset="4""#),
    )?;
    assert!(compare(&car, &padded, 0)?.contains("compatible"));
    // The resolved composite has offsets even when its inlined copy does not.
    std::fs::write(
        &padded,
        xml.replace(
            r#"name="numCylinders""#,
            r#"name="numCylinders" offset="2""#,
        ),
    )?;
    assert!(compare(&car, &padded, 0)?.contains("compatible"));
    std::fs::write(
        &padded,
        xml.replace(r#"name="Car""#, r#"name="Car" blockLength="80""#),
    )?;
    assert!(compare(&padded, &car, 1)?.contains("blockLength"));
    Ok(())
}

#[test]
fn a_new_tail_needs_framing_and_cannot_be_skipped_between_entries() -> TestResult {
    let old = schema("car.xml");
    let xml = std::fs::read_to_string(&old)?.replace(r#"version="1""#, r#"version="2""#);
    let new = Path::new(env!("CARGO_TARGET_TMPDIR")).join("tail-car.xml");
    let data = r#"<data name="extra" id="19" type="varStringEncoding" sinceVersion="2"/>"#;
    std::fs::write(
        &new,
        xml.replace("</sbe:message>", &format!("{data}</sbe:message>")),
    )?;
    assert!(compare(&old, &new, 2)?.contains("unknown"));
    std::fs::write(
        &new,
        xml.replacen("</group>", &format!("{data}</group>"), 1),
    )?;
    assert!(compare(&old, &new, 1)?.contains("Car.fuelFigures.extra"));
    Ok(())
}

#[test]
fn distinguishes_unknown_enum_extensions_from_breaks_and_bad_input() -> TestResult {
    let car = schema("car.xml");
    let xml = std::fs::read_to_string(&car)?;
    let new = Path::new(env!("CARGO_TARGET_TMPDIR")).join("extended-car.xml");
    std::fs::write(
        &new,
        xml.replacen(
            "</enum>",
            r#"<validValue name="Other">2</validValue></enum>"#,
            1,
        ),
    )?;
    assert!(compare(&car, &new, 2)?.contains("unknown"));
    let invalid = repo().join("sbe/inspect/tests/fixtures/not-a-schema.xml");
    assert_eq!(compare(&car, &invalid, 2)?, "");
    let missing = Command::new(env!("CARGO_BIN_EXE_sbe-inspect"))
        .arg("compat")
        .arg(car)
        .output()?;
    assert_eq!(missing.status.code(), Some(2));
    assert!(String::from_utf8(missing.stderr)?.contains("compat OLD NEW"));
    Ok(())
}
