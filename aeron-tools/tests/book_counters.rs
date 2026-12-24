//! The counters reference page (`book/src/ergo-aeron-tools/counters.md`) includes
//! `tests/book/counters-reference.md`, which this test rebuilds from the
//! counter catalogue ([`ergo_aeron_tools::counter_docs`]) and compares with
//! the checked-in copy, so the page cannot drift from the code. A change to
//! the catalogue fails here until the file is regenerated with
//! `ERGO_AERON_BLESS=1`.

mod common;

use std::fmt::Write as _;
use std::path::PathBuf;

use common::TestResult;
use ergo_aeron_tools::counter_docs::{AERON_VERSION, Area, Class, Doc, system_docs, type_docs};

const FILE: &str = "counters-reference.md";

fn path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/book")
        .join(FILE)
}

/// A table cell: no pipe, no tag, no line break.
fn cell(text: &str) -> String {
    text.replace('|', "\\|")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\n', " ")
}

/// One documented entry's row: name and id, what it counts and means, normal,
/// worrying, what to check.
fn row(d: &Doc, label: &str) -> String {
    format!(
        "| {} `{}` | {} {} | {} | {} | {} |\n",
        cell(d.name),
        label,
        cell(d.tracks),
        cell(d.meaning()),
        cell(d.normal()),
        cell(d.worrying()),
        cell(d.support()),
    )
}

const HEAD: &str = "| Counter | What it counts, and what the value means | Normal | Worrying | Check next |\n|---|---|---|---|---|\n";

fn reference() -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "These entries are Aeron {AERON_VERSION}'s counters, each tied to the constant in\n`AeronCounters.java` it comes from. `documented` means the constant has a\ndescription there and code in the Aeron tree allocates the counter; `listed only`\nmeans the constant is there and nothing else in the tree uses it.\n"
    );
    let _ = writeln!(out, "### System counters (type id 0)\n");
    let _ = writeln!(
        out,
        "Found by their counter id, which is their system counter id: the driver allocates them first, in this order.\n"
    );
    out.push_str(HEAD);
    for d in system_docs() {
        out.push_str(&row(d, &format!("id {}", d.id)));
    }
    for (area, title) in [
        (Area::Driver, "Media driver counters"),
        (Area::Archive, "Archive counters"),
        (Area::Cluster, "Cluster counters"),
    ] {
        let docs: Vec<&Doc> = type_docs()
            .iter()
            .filter(|d| d.area == area && d.class == Class::Documented && d.id != 0)
            .collect();
        let _ = writeln!(out, "\n### {title}\n");
        out.push_str(HEAD);
        for d in docs {
            out.push_str(&row(d, &format!("type {}", d.id)));
        }
    }
    let _ = writeln!(out, "\n### Counters whose value is a state\n");
    let _ = writeln!(out, "| Counter | Value, state |\n|---|---|");
    for d in type_docs().iter().filter(|d| !d.values.is_empty()) {
        let states: Vec<String> = d.values.iter().map(|(v, n)| format!("{v} `{n}`")).collect();
        let _ = writeln!(
            out,
            "| {} `type {}` | {} |",
            cell(d.name),
            d.id,
            states.join(", ")
        );
    }
    let _ = writeln!(out, "\n### What each key holds\n");
    let _ = writeln!(out, "| Counter | Key |\n|---|---|");
    let keyed = type_docs().iter().filter(|d| d.class == Class::Documented);
    for d in keyed.filter(|d| d.id != 0) {
        let _ = writeln!(
            out,
            "| {} `type {}` | {} |",
            cell(d.name),
            d.id,
            d.key.describe()
        );
    }
    let _ = writeln!(out, "\n### Listed only\n");
    let _ = writeln!(
        out,
        "`AeronCounters.java` lists these type ids, and nothing else in Aeron {AERON_VERSION}'s Java and C sources uses them: a transport, a cluster module or an application that is not in the tree allocates them. The text is the constant's own line, and nothing is said about their values.\n"
    );
    let _ = writeln!(
        out,
        "| Type id | Constant | Area | Aeron's line |\n|---|---|---|---|"
    );
    for d in type_docs().iter().filter(|d| d.class == Class::Listed) {
        let _ = writeln!(
            out,
            "| {} | `{}` | {} | {} |",
            d.id,
            d.constant,
            d.area.word(),
            cell(d.tracks)
        );
    }
    out
}

#[test]
fn the_counters_reference_is_the_catalogue() -> TestResult {
    let text = reference();
    let path = path();
    if std::env::var_os("ERGO_AERON_BLESS").is_some() {
        std::fs::write(&path, &text)?;
        return Ok(());
    }
    let want = std::fs::read_to_string(&path)
        .map_err(|e| format!("{}: {e} (run with ERGO_AERON_BLESS=1)", path.display()))?;
    assert_eq!(
        text, want,
        "{FILE} changed: check it, then run with ERGO_AERON_BLESS=1"
    );
    Ok(())
}

#[test]
fn every_catalogue_entry_is_in_the_reference() {
    let text = reference();
    for d in system_docs() {
        assert!(
            text.contains(&format!("`id {}`", d.id)),
            "system counter {}",
            d.id
        );
    }
    for d in type_docs() {
        let wanted = if d.class == Class::Listed {
            format!("`{}`", d.constant)
        } else if d.id == 0 {
            continue;
        } else {
            format!("`type {}`", d.id)
        };
        assert!(text.contains(&wanted), "type id {}", d.id);
    }
}
