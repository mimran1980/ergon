//! Schemas found without flags: `ERGON_SCHEMA_DIR` is read when no
//! `--schema` is given, the flag wins, a bad directory is a warning, and the
//! source is said on screen.

mod common;

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use common::TestResult;
use ergo_aeron_tools::schema_env::{ENV, MAX_FILE_BYTES, MAX_FILES, MAX_TOTAL_BYTES, resolve};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// A new empty directory under the test scratch, named for the test.
fn scratch(name: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("schema-env-{name}"));
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn car() -> String {
    format!("{ROOT}/../sbe/tests/fixtures/schemas/car.xml")
}

#[test]
fn the_directory_is_read_when_no_flag_is_given() -> TestResult {
    let dir = scratch("env")?;
    std::fs::copy(car(), dir.join("car.xml"))?;
    std::fs::create_dir(dir.join("aeron"))?;
    std::fs::copy(
        format!("{ROOT}/schemas/aeron-cluster-codecs.xml"),
        dir.join("aeron/cluster.xml"),
    )?;
    std::fs::write(dir.join("notes.txt"), "not a schema")?;
    let found = resolve(&[], Some(dir.as_os_str()));
    assert_eq!(
        found.sources,
        vec![
            dir.join("car.xml").display().to_string(),
            dir.join("aeron/cluster.xml").display().to_string()
        ]
    );
    assert_eq!(
        found.label.as_deref(),
        Some(format!("schemas: {} from {ENV}, 2 files", dir.display()).as_str())
    );
    assert!(found.warnings.is_empty(), "{:?}", found.warnings);
    Ok(())
}

#[test]
fn an_explicit_flag_wins_and_the_directory_is_not_read() {
    let flag = vec!["mine.xml".to_owned()];
    let found = resolve(&flag, Some(OsStr::new("/this/is/never/read")));
    assert_eq!(found.sources, flag);
    assert_eq!(found.label, None);
    assert_eq!(found.warnings, Vec::<String>::new());
}

#[test]
fn nothing_is_read_with_no_flag_and_no_variable() {
    assert_eq!(resolve(&[], None), resolve(&[], Some(OsStr::new(""))));
    assert_eq!(resolve(&[], None).sources, Vec::<String>::new());
}

#[test]
fn a_bad_directory_is_one_warning_and_no_schemas() -> TestResult {
    let missing = scratch("missing")?.join("nope");
    let found = resolve(&[], Some(missing.as_os_str()));
    assert_eq!(found.sources, Vec::<String>::new());
    assert_eq!(found.label, None);
    assert_eq!(found.warnings.len(), 1, "{:?}", found.warnings);
    assert!(found.warnings[0].starts_with(&format!("{ENV}={}", missing.display())));

    let empty = scratch("empty")?;
    let found = resolve(&[], Some(empty.as_os_str()));
    assert_eq!(found.sources, Vec::<String>::new());
    assert_eq!(found.warnings.len(), 1, "{:?}", found.warnings);
    assert!(
        found.warnings[0].contains("no usable *.xml"),
        "{:?}",
        found.warnings
    );

    // A file is not a directory.
    let file = scratch("file")?.join("car.xml");
    std::fs::copy(car(), &file)?;
    let found = resolve(&[], Some(file.as_os_str()));
    assert_eq!(found.sources, Vec::<String>::new());
    assert_eq!(found.warnings.len(), 1, "{:?}", found.warnings);
    Ok(())
}

#[test]
fn the_directory_is_read_with_bounds() -> TestResult {
    let dir = scratch("bounds")?;
    for n in 0..=MAX_FILES {
        std::fs::copy(car(), dir.join(format!("car{n:03}.xml")))?;
    }
    let found = resolve(&[], Some(dir.as_os_str()));
    assert_eq!(found.sources.len(), MAX_FILES);
    assert!(
        found.warnings.iter().any(|w| w.contains("only the first")),
        "{:?}",
        found.warnings
    );

    let big = scratch("big")?;
    std::fs::copy(car(), big.join("car.xml"))?;
    std::fs::File::create(big.join("huge.xml"))?.set_len(MAX_FILE_BYTES + 1)?;
    let found = resolve(&[], Some(big.as_os_str()));
    assert_eq!(
        found.sources,
        vec![big.join("car.xml").display().to_string()]
    );
    assert!(
        found
            .warnings
            .iter()
            .any(|w| w.contains("huge.xml") && w.contains("limit")),
        "{:?}",
        found.warnings
    );
    Ok(())
}

#[test]
fn the_files_together_are_bounded_far_below_the_pods_memory() -> TestResult {
    // Each file is within its own limit, but together they are 9 MiB.
    let dir = scratch("total")?;
    for name in ["a.xml", "b.xml", "c.xml"] {
        std::fs::File::create(dir.join(name))?.set_len(3 << 20)?;
    }
    let found = resolve(&[], Some(dir.as_os_str()));
    assert_eq!(
        found.sources,
        vec![
            dir.join("a.xml").display().to_string(),
            dir.join("b.xml").display().to_string()
        ]
    );
    assert!(
        found
            .warnings
            .iter()
            .any(|w| w.contains("c.xml") && w.contains("MiB in all")),
        "{:?}",
        found.warnings
    );
    // The bound is a small part of the DaemonSet's 256 MiB limit.
    const { assert!(MAX_TOTAL_BYTES <= 32 << 20) };
    Ok(())
}

#[test]
fn a_directory_that_is_cut_says_so_and_names_are_chosen_before_the_cut() -> TestResult {
    let dir = scratch("cut")?;
    // More entries than are looked at, the schemas last in readdir order or
    // not: a `z.xml` among many other files is still found.
    for n in 0..600 {
        std::fs::write(dir.join(format!("f{n:04}.txt")), "")?;
    }
    std::fs::copy(car(), dir.join("z.xml"))?;
    let found = resolve(&[], Some(dir.as_os_str()));
    assert!(
        found.sources.iter().any(|s| s.ends_with("z.xml")),
        "{:?} {:?}",
        found.sources,
        found.warnings
    );
    // A directory too big to look at whole is cut, and says so.
    let big = scratch("cut-big")?;
    for n in 0..4200 {
        std::fs::write(big.join(format!("f{n:04}.txt")), "")?;
    }
    let found = resolve(&[], Some(big.as_os_str()));
    assert!(
        found
            .warnings
            .iter()
            .any(|w| w.contains("only the first 4096 entries")),
        "{:?}",
        found.warnings
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn links_are_followed_hidden_entries_and_non_files_are_skipped() -> TestResult {
    use std::os::unix::fs::symlink;
    // The shape of a ConfigMap volume: files are links into `..data`.
    let dir = scratch("configmap")?;
    let data = dir.join("..2026_12_07");
    std::fs::create_dir(&data)?;
    std::fs::copy(car(), data.join("car.xml"))?;
    symlink("..2026_12_07", dir.join("..data"))?;
    symlink("..data/car.xml", dir.join("car.xml"))?;
    // A directory named like a schema, and a FIFO: neither is read.
    std::fs::create_dir(dir.join("dir.xml"))?;
    let fifo = dir.join("pipe.xml");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status()?;
    assert!(made.success());
    let found = resolve(&[], Some(dir.as_os_str()));
    assert_eq!(
        found.sources,
        vec![dir.join("car.xml").display().to_string()],
        "{:?}",
        found.warnings
    );
    assert_eq!(found.warnings.len(), 2, "{:?}", found.warnings);
    assert!(Path::new(&found.sources[0]).exists());
    Ok(())
}

#[test]
fn the_messages_status_line_says_where_the_schemas_came_from() -> TestResult {
    use ergo_aeron_tools::{Action, Monitor, TABS, Tab};
    let dir = scratch("screen")?;
    std::fs::copy(car(), dir.join("car.xml"))?;
    let label = resolve(&[], Some(dir.as_os_str()))
        .label
        .ok_or("no label")?;
    let mut m = Monitor::new(common::BUILT);
    m.note(label.clone());
    let at = TABS
        .iter()
        .position(|t| t.tab == Tab::Messages)
        .unwrap_or(0);
    m.apply(Action::SelectTab(at));
    let status = m.screen().messages;
    assert!(status.contains(&label), "{status}");
    Ok(())
}
