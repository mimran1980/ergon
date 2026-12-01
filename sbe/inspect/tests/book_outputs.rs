//! The output the book shows (`book/src/inspect/`) is these files, written by
//! this test: each is rendered from the car schema and Aeron's cluster codecs
//! and compared with the checked-in copy. `ERGO_INSPECT_BLESS=1` rewrites them.

mod common;

use std::error::Error;
use std::path::PathBuf;

use common::{BEGIN, END, TestResult, aeron_frame, car_sample, repo, session_event_sample};
use ergo_sbe_inspect::{Catalogue, Inspector, Reading};

fn catalogue() -> Result<Catalogue, Box<dyn Error>> {
    let repo = repo();
    Ok(Catalogue::builder()
        .path(repo.join("sbe/tests/fixtures/schemas/car.xml"))?
        .path(repo.join("cluster/schemas/aeron-cluster-codecs.xml"))?
        .build()?)
}

fn dir() -> PathBuf {
    repo().join("sbe/inspect/tests/book")
}

/// Compare `text` with the checked-in `name`, or rewrite it when blessing.
fn check(name: &str, text: &str) -> TestResult {
    let path = dir().join(name);
    if std::env::var_os("ERGO_INSPECT_BLESS").is_some() {
        std::fs::create_dir_all(dir())?;
        std::fs::write(&path, text)?;
        return Ok(());
    }
    let want = std::fs::read_to_string(&path)
        .map_err(|e| format!("{}: {e} (run with ERGO_INSPECT_BLESS=1)", path.display()))?;
    assert_eq!(
        text, want,
        "{name} changed: check it, then run with ERGO_INSPECT_BLESS=1"
    );
    Ok(())
}

fn all_three(stem: &str, reading: &Reading<'_>) -> TestResult {
    check(
        &format!("{stem}.compact.txt"),
        &format!("{}\n", reading.compact()),
    )?;
    check(&format!("{stem}.pretty.txt"), &reading.pretty().to_string())?;
    check(&format!("{stem}.json.txt"), &reading.json().to_string())
}

#[test]
fn a_car_message() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?.bytes;
    all_three("car", &Inspector::new(&catalogue).inspect(&car))
}

/// The capture file the `read_capture` example reads in the overview chapter.
#[test]
fn the_car_capture_file() -> TestResult {
    let path = dir().join("car.bin");
    let car = car_sample()?.bytes;
    if std::env::var_os("ERGO_INSPECT_BLESS").is_some() {
        std::fs::create_dir_all(dir())?;
        std::fs::write(&path, &car)?;
        return Ok(());
    }
    let on_disk = std::fs::read(&path)?;
    assert_eq!(
        on_disk, car,
        "car.bin changed: run with ERGO_INSPECT_BLESS=1"
    );
    // What the example does: the car schema alone, the capture read from disk.
    let catalogue = Catalogue::builder()
        .path(repo().join("sbe/tests/fixtures/schemas/car.xml"))?
        .build()?;
    let pretty = Inspector::new(&catalogue)
        .inspect(&on_disk)
        .pretty()
        .to_string();
    assert_eq!(
        pretty,
        std::fs::read_to_string(dir().join("car.pretty.txt"))?
    );
    Ok(())
}

#[test]
fn a_cut_car_message() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?.bytes;
    let reading = Inspector::new(&catalogue).inspect(&car[..60]);
    check("car-cut.compact.txt", &format!("{}\n", reading.compact()))
}

#[test]
fn a_bare_car_body() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?.bytes;
    let reading = Inspector::new(&catalogue).inspect(&car[8..]);
    check("car-body.compact.txt", &format!("{}\n", reading.compact()))
}

#[test]
fn aeron_frames_with_a_fragmented_message() -> TestResult {
    let catalogue = catalogue()?;
    let car = car_sample()?.bytes;
    let event = session_event_sample()?.bytes;
    let mut term = aeron_frame(BEGIN | END, 1, 0, &car);
    let first = term.len();
    term.extend(aeron_frame(BEGIN, 1, first, &event[..32]));
    let second = term.len();
    term.extend(aeron_frame(END, 1, second, &event[32..]));
    term.extend_from_slice(&[0u8; 64]);
    let reading = Inspector::new(&catalogue).inspect(&term);
    check("aeron.compact.txt", &format!("{}\n", reading.compact()))?;
    check("aeron.pretty.txt", &reading.pretty().to_string())
}
