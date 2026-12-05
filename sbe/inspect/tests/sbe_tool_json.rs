//! T2: the `json` output's `fields` against sbe-tool's `JsonPrinter`.
//!
//! The cases are `tests/sbe_tool_json/cases.tsv`; each `<name>.json` beside it
//! is what `JsonPrinter` printed for that case, written and checked by
//! `scripts/regenerate-sbe-inspect-json-reference.sh` (a Java lane). This test
//! needs no Java: it reads the checked-in references. The message bytes that
//! ergon's own encoders write are checked in too, and compared with a fresh
//! encode here, so a change on either side fails one of the two checks.
//! `ERGO_INSPECT_BLESS=1` rewrites those inputs (then rerun the script).
//!
//! The two outputs differ on purpose in a few places; each is one rule below,
//! and any other difference fails (all but the set rule only at the field paths
//! listed in `NULL_AT`, `ABSENT_AT`, `NEWER_CONSTANTS` and `BINARY`):
//! - a set is a list of the names of its set bits, not an object of booleans;
//! - an optional field at its null value is `null`, and a field the writer's
//!   version does not have is `{"absent":true}`, where `JsonPrinter` prints
//!   the type's raw null value;
//! - a constant newer than the writer's version is `{"absent":true}` too, where
//!   `JsonPrinter` prints its value;
//! - binary var data keeps a `0x` prefix on the hex digits, which tells it
//!   from a string; `JsonPrinter` prints the digits alone.

mod common;

use std::fmt;
use std::path::PathBuf;

use common::{
    TestResult, app_message_sample, car_sample, l2_book_sample, repo, session_event_sample,
};
use ergo_sbe_inspect::{Catalogue, Inspector, MatchClass, Reading};
use serde::de::{Deserialize, Deserializer, Error, MapAccess, SeqAccess, Visitor};

/// A JSON value that keeps object keys in document order, so field order is
/// compared too (`serde_json::Value` sorts them).
#[derive(Clone, Debug, PartialEq)]
enum J {
    Null,
    Bool(bool),
    Int(i128),
    Float(f64),
    Str(String),
    Arr(Vec<Self>),
    Obj(Vec<(String, Self)>),
}

struct JVisitor;

impl<'de> Visitor<'de> for JVisitor {
    type Value = J;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_unit<E: Error>(self) -> Result<J, E> {
        Ok(J::Null)
    }

    fn visit_bool<E: Error>(self, v: bool) -> Result<J, E> {
        Ok(J::Bool(v))
    }

    fn visit_i64<E: Error>(self, v: i64) -> Result<J, E> {
        Ok(J::Int(v.into()))
    }

    fn visit_u64<E: Error>(self, v: u64) -> Result<J, E> {
        Ok(J::Int(v.into()))
    }

    fn visit_f64<E: Error>(self, v: f64) -> Result<J, E> {
        Ok(J::Float(v))
    }

    fn visit_str<E: Error>(self, v: &str) -> Result<J, E> {
        Ok(J::Str(v.to_owned()))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<J, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element()? {
            items.push(item);
        }
        Ok(J::Arr(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<J, A::Error> {
        let mut members = Vec::new();
        while let Some(member) = map.next_entry::<String, J>()? {
            members.push(member);
        }
        Ok(J::Obj(members))
    }
}

impl<'de> Deserialize<'de> for J {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(JVisitor)
    }
}

fn member<'j>(obj: &'j J, key: &str) -> Option<&'j J> {
    match obj {
        J::Obj(members) => members.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

/// Rule 1: `JsonPrinter` prints a set as `{ "choice": bool, .. }`; inspect
/// lists the names of the set bits.
fn same_set(want: &J, got: &J) -> bool {
    let (J::Obj(choices), J::Arr(names)) = (want, got) else {
        return false;
    };
    let set: Option<Vec<J>> = choices
        .iter()
        .filter_map(|(name, on)| match on {
            J::Bool(true) => Some(Some(J::Str(name.clone()))),
            J::Bool(false) => None,
            _ => Some(None),
        })
        .collect();
    set.as_deref() == Some(names.as_slice())
}

/// The raw null values `JsonPrinter` prints for an optional or absent
/// field: SBE's default null of each integer type, `"\u0000"` for a `char`,
/// or `"null"` for an enum.
fn is_raw_null(want: &J) -> bool {
    const NULLS: [i128; 7] = [
        i8::MIN as i128,
        i16::MIN as i128,
        i32::MIN as i128,
        i64::MIN as i128,
        u8::MAX as i128,
        u16::MAX as i128,
        u32::MAX as i128,
    ];
    match want {
        J::Int(v) => NULLS.contains(v),
        J::Str(s) => s == "null" || s == "\0",
        J::Arr(items) => !items.is_empty() && items.iter().all(is_raw_null),
        _ => false,
    }
}

/// How inspect prints a field the writer's version does not have.
fn absent() -> J {
    J::Obj(vec![("absent".to_owned(), J::Bool(true))])
}

/// Rule 3: binary var data is `0x` and then exactly `JsonPrinter`'s hex.
fn same_hex(want: &J, got: &J) -> bool {
    let (J::Str(digits), J::Str(ours)) = (want, got) else {
        return false;
    };
    digits.bytes().all(|b| b.is_ascii_hexdigit()) && ours.strip_prefix("0x") == Some(digits)
}

/// The optional fields at their null value, which rule 2 prints as `null`.
const NULL_AT: &[&str] = &[
    "session-event.leaderHeartbeatTimeoutNs",
    "chars.optionalNull",
];

/// The fields newer than the writer's version, which rule 2 prints as absent.
const ABSENT_AT: &[&str] = &[
    "example-extension.uuid",
    "example-extension.cupHolderCount",
    "example-baseline-as-extension.uuid",
    "example-baseline-as-extension.cupHolderCount",
];

/// The fields rule 3 may excuse: var data with no character encoding.
const BINARY: &[&str] = &["app-message.payload"];

/// Constants newer than the writer's version: inspect prints them as absent,
/// as any such field; `JsonPrinter` prints their value.
const NEWER_CONSTANTS: &[&str] = &["constants.newer"];

/// Push every difference between `want` (`JsonPrinter`) and `got` (inspect)
/// that no rule explains.
fn compare(path: &str, want: &J, got: &J, diffs: &mut Vec<String>) {
    if want == got
        || same_set(want, got)
        || (NULL_AT.contains(&path) && *got == J::Null && is_raw_null(want))
        || (ABSENT_AT.contains(&path) && *got == absent() && is_raw_null(want))
        || (BINARY.contains(&path) && same_hex(want, got))
        || (NEWER_CONSTANTS.contains(&path) && *got == absent())
    {
        return;
    }
    match (want, got) {
        (J::Obj(w), J::Obj(g)) => {
            let wk: Vec<&str> = w.iter().map(|(k, _)| k.as_str()).collect();
            let gk: Vec<&str> = g.iter().map(|(k, _)| k.as_str()).collect();
            if wk == gk {
                for ((k, wv), (_, gv)) in w.iter().zip(g) {
                    compare(&format!("{path}.{k}"), wv, gv, diffs);
                }
            } else {
                diffs.push(format!("{path}: sbe-tool keys {wk:?}, inspect keys {gk:?}"));
            }
        }
        (J::Arr(w), J::Arr(g)) if w.len() == g.len() => {
            for (i, (wv, gv)) in w.iter().zip(g).enumerate() {
                compare(&format!("{path}[{i}]"), wv, gv, diffs);
            }
        }
        _ => diffs.push(format!("{path}: sbe-tool {want:?}, inspect {got:?}")),
    }
}

/// A required field printed as `null`, and a string field printed with the
/// binary prefix, are wrong outputs: no rule may excuse them.
#[test]
fn a_wrong_output_is_not_excused() {
    let mut diffs = Vec::new();
    compare("m.required", &J::Int(255), &J::Null, &mut diffs);
    compare(
        "m.text",
        &J::Str("ff".to_owned()),
        &J::Str("0xff".to_owned()),
        &mut diffs,
    );
    // A null is not an absence, either way round.
    compare(
        "chars.optionalNull",
        &J::Str("\0".into()),
        &absent(),
        &mut diffs,
    );
    compare(
        "example-extension.cupHolderCount",
        &J::Int(255),
        &J::Null,
        &mut diffs,
    );
    assert_eq!(diffs.len(), 4, "{diffs:?}");
}

struct Case {
    name: String,
    schema: PathBuf,
    bytes: PathBuf,
}

fn dir() -> PathBuf {
    repo().join("sbe/inspect/tests/sbe_tool_json")
}

fn cases() -> Result<Vec<Case>, Box<dyn std::error::Error>> {
    let text = std::fs::read_to_string(dir().join("cases.tsv"))?;
    let mut cases = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        let [name, schema, bytes] = fields.as_slice() else {
            return Err(format!("malformed cases.tsv line: {line}").into());
        };
        cases.push(Case {
            name: (*name).to_owned(),
            schema: repo().join(schema),
            bytes: repo().join(bytes),
        });
    }
    Ok(cases)
}

#[test]
fn inputs_from_ergon_encoders_are_unchanged() -> TestResult {
    let inputs = [
        ("car.sbe", car_sample()?.bytes),
        ("session-event.sbe", session_event_sample()?.bytes),
        ("l2-book.sbe", l2_book_sample()?.bytes),
        (
            "app-message.sbe",
            app_message_sample(&[0xde, 0xad, 0xbe, 0xef])?.bytes,
        ),
    ];
    for (name, bytes) in inputs {
        let path = dir().join(name);
        if std::env::var_os("ERGO_INSPECT_BLESS").is_some() {
            std::fs::write(&path, &bytes)?;
            continue;
        }
        let want = std::fs::read(&path)
            .map_err(|e| format!("{}: {e} (run with ERGO_INSPECT_BLESS=1)", path.display()))?;
        assert_eq!(
            bytes, want,
            "{name} changed: bless it, then rerun scripts/regenerate-sbe-inspect-json-reference.sh"
        );
    }
    Ok(())
}

/// Rule 2 would also pass a required zero `char` printed as `null`, so pin
/// which of the two zero bytes is which.
#[test]
fn a_zero_char_is_null_only_when_optional() -> TestResult {
    let catalogue = Catalogue::builder()
        .path(dir().join("chars.xml"))?
        .build()?;
    let bytes = std::fs::read(dir().join("chars.sbe"))?;
    let reading = Inspector::new(&catalogue).inspect(&bytes);
    let ours: J = serde_json::from_str(&reading.json().to_string())?;
    let fields = member(&ours, "fields").ok_or("json output has no fields")?;
    assert_eq!(member(fields, "zero"), Some(&J::Str("\0".to_owned())));
    assert_eq!(member(fields, "optionalNull"), Some(&J::Null));
    Ok(())
}

#[test]
fn json_fields_match_sbe_tool_json_printer() -> TestResult {
    let cases = cases()?;
    assert!(cases.len() >= 8, "cases.tsv lost cases: {}", cases.len());
    let mut failures = Vec::new();
    for case in &cases {
        let catalogue = Catalogue::builder().path(&case.schema)?.build()?;
        let bytes = std::fs::read(&case.bytes)?;
        let reading = Inspector::new(&catalogue).inspect(&bytes);
        let Reading::Message(message) = &reading else {
            failures.push(format!(
                "{}: not a message: {}",
                case.name,
                reading.compact()
            ));
            continue;
        };
        assert_eq!(message.class, MatchClass::Exact, "{}", case.name);
        assert!(
            message.is_complete(),
            "{}: {}",
            case.name,
            reading.compact()
        );

        let ours: J = serde_json::from_str(&reading.json().to_string())?;
        let got = member(&ours, "fields").ok_or("json output has no fields")?;
        let reference = dir().join(format!("{}.json", case.name));
        let text = std::fs::read_to_string(&reference).map_err(|e| {
            format!(
                "{}: {e} (run scripts/regenerate-sbe-inspect-json-reference.sh)",
                reference.display()
            )
        })?;
        let want: J = serde_json::from_str(&text)?;
        let mut diffs = Vec::new();
        compare(&case.name, &want, got, &mut diffs);
        failures.extend(diffs);
    }
    assert!(
        failures.is_empty(),
        "differences from JsonPrinter:\n{}",
        failures.join("\n")
    );
    Ok(())
}
