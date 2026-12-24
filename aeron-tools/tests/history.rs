//! T23: history (spec 8.8). Entries round-trip, newest first; the file is
//! owner-only; the bound holds; a corrupt, oversized or unreadable file and a
//! read-only directory each give one notice and a normal start;
//! `--no-history` leaves no file; credentials in URLs and message payloads
//! never reach the file; reopening a stream offers its schemas.

#![cfg(feature = "cli")]

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::TestResult;
use common::driver::{Fixture, now_ms};
use ergo_aeron_tools::history::{Entry, History, Kind, MAX_ENTRIES, MAX_FILE, path_from};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// A directory under the test scratch that does not exist yet.
fn scratch(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "hist-{name}-{}-{}",
        std::process::id(),
        now_ms()
    ))
}

fn entry(kind: Kind, value: &str, stream: Option<i32>, schemas: &[&str]) -> Entry {
    Entry {
        kind,
        value: value.into(),
        stream,
        schemas: schemas.iter().map(|s| (*s).to_owned()).collect(),
        at_ms: now_ms(),
    }
}

#[test]
fn the_path_follows_xdg_state_home_else_home() {
    let file = |p: &str| Some(PathBuf::from(p).join("ergo-aeron").join("history.json"));
    assert_eq!(
        path_from(Some("/s".as_ref()), Some("/h".as_ref())),
        file("/s")
    );
    assert_eq!(
        path_from(None, Some("/h".as_ref())),
        file("/h/.local/state")
    );
    // XDG says an empty or relative value is ignored.
    assert_eq!(
        path_from(Some("".as_ref()), Some("/h".as_ref())),
        file("/h/.local/state")
    );
    assert_eq!(
        path_from(Some("rel".as_ref()), Some("/h".as_ref())),
        file("/h/.local/state")
    );
    assert_eq!(path_from(None, None), None);
    assert_eq!(path_from(None, Some("".as_ref())), None);
}

#[test]
fn entries_round_trip_newest_first_once_each() {
    let path = scratch("round").join("ergo-aeron").join("history.json");
    let mut h = History::load(&path);
    assert_eq!(h.entries(), Vec::<Entry>::new());
    assert!(h.notices().is_empty(), "{:?}", h.notices());
    h.remember(entry(Kind::AeronDir, "/dev/shm/aeron", None, &[]));
    h.remember(entry(Kind::Schema, "/s/car.xml", None, &[]));
    h.remember(entry(
        Kind::Stream,
        "/dev/shm/aeron",
        Some(1001),
        &["/s/car.xml"],
    ));
    h.remember(entry(
        Kind::Channel,
        "aeron:udp?endpoint=localhost:4000",
        Some(7),
        &[],
    ));
    // Used again: moves to the front, with its newest schemas.
    h.remember(entry(
        Kind::Stream,
        "/dev/shm/aeron",
        Some(1001),
        &["/s/a.xml", "/s/b.xml"],
    ));
    h.save();
    assert!(h.notices().is_empty(), "{:?}", h.notices());
    let again = History::load(&path);
    assert!(again.notices().is_empty(), "{:?}", again.notices());
    assert_eq!(again.entries(), h.entries());
    let kinds: Vec<Kind> = again.entries().iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        [Kind::Stream, Kind::Channel, Kind::Schema, Kind::AeronDir]
    );
    assert_eq!(again.entries()[0].schemas, ["/s/a.xml", "/s/b.xml"]);
    assert_eq!(
        again.schemas_for(Kind::Stream, "/dev/shm/aeron", 1001),
        ["/s/a.xml".to_owned(), "/s/b.xml".to_owned()]
    );
    assert_eq!(
        again.schemas_for(Kind::Stream, "/dev/shm/aeron", 1002),
        Vec::<String>::new()
    );
}

#[cfg(unix)]
#[test]
fn the_file_and_its_directory_are_owner_only() -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("perm").join("ergo-aeron");
    let path = dir.join("history.json");
    let mut h = History::load(&path);
    h.remember(entry(Kind::AeronDir, "/dev/shm/aeron", None, &[]));
    h.save();
    assert_eq!(
        std::fs::metadata(&path)?.permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(std::fs::metadata(&dir)?.permissions().mode() & 0o777, 0o700);
    Ok(())
}

#[test]
fn the_bound_holds_and_the_oldest_go() {
    let path = scratch("bound").join("history.json");
    let mut h = History::load(&path);
    for i in 0..MAX_ENTRIES + 50 {
        h.remember(entry(Kind::Schema, &format!("/s/{i}.xml"), None, &[]));
    }
    h.save();
    let again = History::load(&path);
    assert_eq!(again.entries().len(), MAX_ENTRIES);
    assert_eq!(
        again.entries()[0].value,
        format!("/s/{}.xml", MAX_ENTRIES + 49)
    );
    assert!(again.entries().iter().all(|e| e.value != "/s/49.xml"));
    // A schema list is bounded too.
    let many: Vec<String> = (0..500).map(|i| format!("/s/{i}.xml")).collect();
    let refs: Vec<&str> = many.iter().map(String::as_str).collect();
    let mut h = History::load(&path);
    h.remember(entry(Kind::Stream, "/d", Some(1), &refs));
    assert!(h.entries()[0].schemas.len() <= 64);
}

/// Two runs saving at once (a screen and a command, or two commands) used to
/// write through the same temporary file: both truncated and wrote it, one
/// renamed it while the other was still writing, and a reader saw a torn
/// file. Each save now writes a file of its own and renames it, so every
/// state a reader sees is one run's whole file, and the last to save wins. A
/// file that is somebody else's, with the old temporary name, is never
/// touched.
#[test]
fn two_runs_saving_at_once_never_leave_a_torn_file_or_touch_a_file_that_is_not_theirs() -> TestResult
{
    let base = scratch("race");
    let dir = base.join("ergo-aeron");
    let path = dir.join("history.json");
    std::fs::create_dir_all(&dir)?;
    let theirs = dir.join("history.json.tmp");
    std::fs::write(&theirs, "not yours")?;
    // A long history and a short one, so a short write over a long one
    // would leave the long one's tail behind.
    let mut long = History::load(&path);
    for i in 0..150 {
        long.remember(entry(
            Kind::Schema,
            &format!("/long/{i:04}/{}.xml", "x".repeat(200)),
            None,
            &[],
        ));
    }
    let mut short = History::load(&path);
    short.remember(entry(Kind::AeronDir, "/short", None, &[]));
    let (long_entries, short_entries) = (long.entries().to_vec(), short.entries().to_vec());
    let start = std::sync::Barrier::new(3);
    // Writers still running: the reader looks until the last one is done.
    let running = std::sync::atomic::AtomicUsize::new(2);
    let torn = std::thread::scope(|s| {
        for h in [&mut long, &mut short] {
            let (start, running) = (&start, &running);
            s.spawn(move || {
                start.wait();
                for _ in 0..200 {
                    // A save writes only a history that changed: remember the
                    // newest entry again (the entries stay the same) so every
                    // round writes.
                    if let Some(newest) = h.entries().first().cloned() {
                        h.remember(newest);
                    }
                    h.save();
                }
                running.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
            });
        }
        start.wait();
        let mut torn = Vec::new();
        while running.load(std::sync::atomic::Ordering::Relaxed) > 0 {
            let seen = History::load(&path);
            if !seen.notices().is_empty() {
                torn.extend_from_slice(seen.notices());
            }
        }
        torn
    });
    assert_eq!(torn, Vec::<String>::new(), "a reader saw a torn file");
    assert!(long.notices().is_empty(), "{:?}", long.notices());
    assert!(short.notices().is_empty(), "{:?}", short.notices());
    assert!(long.is_on() && short.is_on(), "a save failed");
    // The last to save wins, whole.
    let last = History::load(&path);
    assert!(last.notices().is_empty(), "{:?}", last.notices());
    assert!(
        last.entries() == long_entries || last.entries() == short_entries,
        "neither run's history: {} entries",
        last.entries().len()
    );
    assert_eq!(std::fs::read_to_string(&theirs)?, "not yours");
    // No temporary file of ours is left beside it.
    let names: Vec<String> = std::fs::read_dir(&dir)?
        .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect::<Result<_, _>>()?;
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(sorted, ["history.json", "history.json.tmp"], "{names:?}");
    std::fs::remove_dir_all(&base)?;
    Ok(())
}

fn one_notice(h: &History, about: &str) {
    assert_eq!(h.notices().len(), 1, "{:?}", h.notices());
    assert!(h.notices()[0].contains(about), "{:?}", h.notices());
    assert_eq!(h.entries(), Vec::<Entry>::new());
}

#[test]
fn a_bad_file_is_one_notice_and_an_empty_history() -> TestResult {
    let dir = scratch("bad");
    std::fs::create_dir_all(&dir)?;
    let corrupt = dir.join("corrupt.json");
    std::fs::write(&corrupt, b"{\"entries\": [ not json")?;
    one_notice(&History::load(&corrupt), "ignored");
    let wrong = dir.join("wrong.json");
    std::fs::write(&wrong, br#"{"entries":[{"kind":"nope","value":1}]}"#)?;
    one_notice(&History::load(&wrong), "ignored");
    let big = dir.join("big.json");
    std::fs::write(&big, vec![b' '; usize::try_from(MAX_FILE)? + 1])?;
    one_notice(&History::load(&big), "larger");
    // A directory where the file should be: unreadable.
    let not_a_file = dir.join("dir.json");
    std::fs::create_dir_all(&not_a_file)?;
    one_notice(&History::load(&not_a_file), "ignored");
    // A notice never carries a control character from the path.
    let odd = dir.join("o\u{1b}[2Jdd.json");
    std::fs::write(&odd, b"garbage")?;
    let h = History::load(&odd);
    assert!(
        h.notices().iter().all(|n| !n.contains('\u{1b}')),
        "{:?}",
        h.notices()
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_read_only_directory_turns_history_off_with_one_notice() -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("ro");
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500))?;
    let mut h = History::load(&dir.join("ergo-aeron").join("history.json"));
    h.remember(entry(Kind::AeronDir, "/dev/shm/aeron", None, &[]));
    h.save();
    h.save();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    assert_eq!(h.notices().len(), 1, "{:?}", h.notices());
    assert!(
        h.notices()[0].contains("history is off"),
        "{:?}",
        h.notices()
    );
    assert!(!dir.join("ergo-aeron").exists());
    Ok(())
}

#[test]
fn credentials_in_a_url_are_never_written() -> TestResult {
    let path = scratch("secret").join("history.json");
    let mut h = History::load(&path);
    for url in [
        "https://user:hunter2@example.com/car.xml",
        "https://example.com/car.xml?token=hunter2",
        "https://example.com/car.xml#hunter2",
        "https://user@example.com/car.xml",
    ] {
        h.remember(entry(Kind::Schema, url, None, &[]));
        h.remember(entry(Kind::Stream, "/d", Some(1), &[url]));
    }
    h.remember(entry(
        Kind::Schema,
        "https://example.com/car.xml",
        None,
        &[],
    ));
    h.save();
    let text = std::fs::read_to_string(&path)?;
    assert!(!text.contains("hunter2"), "{text}");
    assert!(!text.contains("user"), "{text}");
    assert!(text.contains("https://example.com/car.xml"), "{text}");
    Ok(())
}

#[test]
fn a_schema_source_no_longer_there_is_shown_as_missing() {
    use ergo_aeron_tools::history::{missing, table};
    let there = format!("{ROOT}/../sbe/tests/fixtures/schemas/car.xml");
    let gone = format!("{ROOT}/no-such-dir/car.xml");
    assert!(!missing(&there));
    assert!(missing(&gone));
    assert!(
        !missing("https://example.com/car.xml"),
        "a URL is checked when fetched"
    );
    let entries = [
        entry(Kind::Schema, &there, None, &[]),
        entry(Kind::Schema, &gone, None, &[]),
    ];
    let t = table(entries.iter());
    let kinds: Vec<&str> = t.rows.iter().map(|r| r[0].as_str()).collect();
    assert_eq!(kinds, ["schema", "schema (missing)"]);
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn history_file(state: &Path) -> PathBuf {
    state.join("ergo-aeron").join("history.json")
}

/// An IPC stream holding one message whose bytes spell a marker.
struct Marked {
    _p: ergo_aeron::AeronPublication,
    _sub: ergo_aeron::AeronSubscription,
    _aeron: ergo_aeron::Aeron,
    _ctx: ergo_aeron::AeronContext,
    fx: Fixture,
}

const MARKER: &[u8] = b"PAYLOAD-MARKER-31337";

fn marked(name: &str, stream: i32) -> Result<Marked, Box<dyn std::error::Error>> {
    let fx = Fixture::start(name)?;
    let (ctx, aeron) = fx.client()?;
    let uri = c"aeron:ipc?term-length=65536";
    let sub = aeron.add_subscription(uri, stream, Duration::from_secs(5))?;
    let p = aeron.add_publication(uri, stream, Duration::from_secs(5))?;
    let until = std::time::Instant::now() + Duration::from_secs(5);
    while p.offer(MARKER).is_err() && std::time::Instant::now() < until {}
    fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12 && c.value > 0))?;
    Ok(Marked {
        _p: p,
        _sub: sub,
        _aeron: aeron,
        _ctx: ctx,
        fx,
    })
}

#[test]
fn a_run_remembers_its_dir_stream_and_schemas_never_payloads_and_offers_them_again() -> TestResult {
    let m = marked("hist-run", 3401)?;
    let state = scratch("state-run");
    let dir = m.fx.dir.display().to_string();
    let schema = format!("{ROOT}/../sbe/tests/fixtures/schemas/car.xml");
    let run = |args: &[&str]| {
        common::ergo_aeron_tools()
            .env("XDG_STATE_HOME", &state)
            .args(args)
            .output()
    };
    let out = run(&[
        "--aeron-dir",
        &dir,
        "--schema",
        &schema,
        "messages",
        "--stream",
        "3401",
        "--format",
        "json",
    ])?;
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let file = std::fs::read(history_file(&state))?;
    let hex: String = MARKER
        .iter()
        .flat_map(|b| [b >> 4, b & 0xf])
        .filter_map(|n| char::from_digit(u32::from(n), 16))
        .collect();
    let file_text = text(&file);
    assert!(!file_text.contains("PAYLOAD-MARKER"), "{file_text}");
    assert!(
        !file_text.to_ascii_lowercase().contains(&hex),
        "{file_text}"
    );
    // `history` lists what was used, newest first, as JSON lines.
    let out = run(&["history", "--format", "json"])?;
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let rows: Vec<serde_json::Value> = text(&out.stdout)
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    let has = |kind: &str, value: &str| {
        rows.iter()
            .any(|r| r["kind"] == kind && r["value"] == value)
    };
    assert!(has("aeron-dir", &dir), "{rows:?}");
    assert!(has("schema", &schema), "{rows:?}");
    assert!(
        rows.iter().any(|r| r["kind"] == "stream"
            && r["value"] == dir.as_str()
            && r["stream"] == 3401
            && r["schemas"][0] == schema.as_str()),
        "{rows:?}"
    );
    // Reopened without --schema: the schemas used last time are offered.
    let out = run(&[
        "--aeron-dir",
        &dir,
        "messages",
        "--stream",
        "3401",
        "--format",
        "json",
    ])?;
    assert_eq!(out.status.code(), Some(0));
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains("--schema") && stderr.contains(&schema),
        "{stderr}"
    );
    // `history clear` empties it, and says so.
    let out = run(&["history", "clear"])?;
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let out = run(&["history", "--format", "json"])?;
    assert_eq!(text(&out.stdout), "");
    Ok(())
}

#[test]
fn no_history_reads_and_writes_nothing() -> TestResult {
    let fx = Fixture::start("hist-off")?;
    let state = scratch("state-off");
    let dir = fx.dir.display().to_string();
    let out = common::ergo_aeron_tools()
        .env("XDG_STATE_HOME", &state)
        .args(["--no-history", "--aeron-dir", &dir, "counters"])
        .output()?;
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(!state.exists(), "{} made", state.display());
    let out = common::ergo_aeron_tools()
        .env("XDG_STATE_HOME", &state)
        .args(["--no-history", "history"])
        .output()?;
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("--no-history"));
    assert!(!state.exists());
    Ok(())
}

#[test]
fn a_dry_run_writes_no_history() -> TestResult {
    let fx = Fixture::start("hist-dry")?;
    let state = scratch("state-dry");
    let dir = fx.dir.display().to_string();
    let out = common::ergo_aeron_tools()
        .env("XDG_STATE_HOME", &state)
        .args(["--aeron-dir", &dir, "driver", "terminate", "--dry-run"])
        .output()?;
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(
        text(&out.stdout).contains("DRY RUN"),
        "{}",
        text(&out.stdout)
    );
    assert!(!state.exists(), "{} made", state.display());
    Ok(())
}

/// The binary as run on a dressed terminal would be: colour forced, a UTF-8
/// locale, icons left to the probe, no `NERD_FONT`, with `state` as its state
/// directory. The probe that picks the icons caches its answer under it.
fn dressed(state: &Path) -> std::process::Command {
    let mut command = common::ergo_aeron_tools();
    command
        .env("XDG_STATE_HOME", state)
        .env("CLICOLOR_FORCE", "1")
        .env("LC_ALL", "en_US.UTF-8")
        .env("TERM", "xterm-256color")
        .env_remove("NERD_FONT")
        .env_remove("ERGO_AERON_ICONS")
        .args(["--color", "always", "--icons", "auto"]);
    command
}

#[test]
fn a_dry_run_on_a_dressed_terminal_writes_nothing() -> TestResult {
    let fx = Fixture::start("hist-dry-dressed")?;
    let state = scratch("state-dry-dressed");
    let dir = fx.dir.display().to_string();
    let out = dressed(&state)
        .args(["--aeron-dir", &dir, "driver", "terminate", "--dry-run"])
        .output()?;
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(
        text(&out.stdout).contains("DRY RUN"),
        "{}",
        text(&out.stdout)
    );
    assert!(
        !state.exists(),
        "a dry run made {} (the icon probe's cache, or the history)",
        state.display()
    );
    // `--no-history` is the same promise, for any command.
    let state = scratch("state-off-dressed");
    let out = dressed(&state)
        .args(["--no-history", "--aeron-dir", &dir, "counters"])
        .output()?;
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(!state.exists(), "--no-history made {}", state.display());
    Ok(())
}

#[test]
fn a_refused_terminate_writes_no_history() -> TestResult {
    let fx = Fixture::start("hist-refused")?;
    let dir = fx.dir.display().to_string();
    // Read-only (no `--write`), `--write` with no `--confirm`, and safe mode:
    // all exit 2 having sent nothing, on a dressed terminal too (the icon
    // probe would make the state directory), so nothing is made or read.
    let cases: [(&str, &[&str]); 4] = [
        ("read-only", &["driver", "terminate"]),
        ("no-confirm", &["--write", "driver", "terminate"]),
        ("safe", &["--safe", "driver", "terminate"]),
        ("safe-write", &["--safe", "--write", "counters"]),
    ];
    for (name, words) in cases {
        let state = scratch(&format!("state-refused-{name}"));
        let out = dressed(&state)
            .args(["--aeron-dir", &dir])
            .args(words)
            .output()?;
        assert_eq!(out.status.code(), Some(2), "{name}: {}", text(&out.stderr));
        assert!(
            !state.exists(),
            "{name}: a refused command made {}",
            state.display()
        );
    }
    // A history file that is there is not even read: a corrupt one would be
    // one notice on a command that went on, and none on one that is refused.
    let state = scratch("state-refused-corrupt");
    let file = history_file(&state);
    std::fs::create_dir_all(file.parent().ok_or("parent")?)?;
    std::fs::write(&file, b"\x00\x01 not json")?;
    for words in [
        &["driver", "terminate"][..],
        &["--safe", "driver", "terminate"],
    ] {
        let out = dressed(&state)
            .args(["--aeron-dir", &dir])
            .args(words)
            .output()?;
        let stderr = text(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{stderr}");
        assert!(!stderr.contains("history"), "{words:?}: {stderr}");
        assert_eq!(std::fs::read(&file)?, b"\x00\x01 not json");
        assert!(
            !state.join("ergo-aeron").join("icons-probe").exists(),
            "{words:?}: the icon probe wrote its cache"
        );
    }
    // Only a passing run gets here: a failure keeps the directory to look at.
    std::fs::remove_dir_all(&state)?;
    Ok(())
}

#[test]
fn an_embedded_dry_run_starts_no_driver() -> TestResult {
    let fx = Fixture::start("hist-embedded-dry")?;
    let state = scratch("state-embedded-dry");
    let dir = fx.dir.display().to_string();
    let out = common::ergo_aeron_tools()
        .env("XDG_STATE_HOME", &state)
        .args([
            "--embedded",
            "--aeron-dir",
            &dir,
            "driver",
            "terminate",
            "--dry-run",
        ])
        .output()?;
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(
        text(&out.stdout).contains("DRY RUN"),
        "{}",
        text(&out.stdout)
    );
    assert!(
        !stderr.contains("EMBEDDED"),
        "a dry run started an embedded driver: {stderr}"
    );
    assert!(!state.exists(), "{} made", state.display());
    // With no other driver's directory the preview would need the tool's own
    // driver started: refused, as the real run is, with nothing started.
    let out = common::ergo_aeron_tools()
        .env("XDG_STATE_HOME", &state)
        .args(["--embedded", "driver", "terminate", "--dry-run"])
        .output()?;
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("--aeron-dir"), "{stderr}");
    assert!(!stderr.contains("EMBEDDED"), "{stderr}");
    assert!(!state.exists(), "{} made", state.display());
    Ok(())
}

/// `driver terminate` never uses the tool's own driver, so none is started for
/// it, refused or not, and the directory the tool would have made is not.
#[test]
fn a_refused_terminate_starts_no_embedded_driver_and_sweeps_nothing() -> TestResult {
    let fx = Fixture::start("hist-embedded-refused")?;
    let dir = fx.dir.display().to_string();
    let root = scratch("embedded-refused");
    std::fs::create_dir_all(&root)?;
    let own = root.join("own");
    let own_text = own.display().to_string();
    // A link to the live driver's directory under another name, and a path
    // that reaches the same place through `..`.
    let link = root.join("link");
    std::os::unix::fs::symlink(&fx.dir, &link)?;
    std::fs::create_dir(root.join("x"))?;
    let sidestep = root.join("x").join("..").join("link");
    let cases: [(&str, Vec<String>); 5] = [
        ("read-only", vec!["--embedded".into()]),
        (
            "read-only, own dir",
            vec![
                "--embedded".into(),
                "--embedded-dir".into(),
                own_text.clone(),
            ],
        ),
        (
            "write, no token, another driver named",
            vec![
                "--embedded".into(),
                "--embedded-dir".into(),
                own_text,
                "--write".into(),
                "--aeron-dir".into(),
                dir.clone(),
            ],
        ),
        (
            "write, the own directory under a link",
            vec![
                "--embedded".into(),
                "--embedded-dir".into(),
                fx.dir.display().to_string(),
                "--write".into(),
                "--aeron-dir".into(),
                link.display().to_string(),
            ],
        ),
        (
            "write, the own directory through `..`",
            vec![
                "--embedded".into(),
                "--embedded-dir".into(),
                fx.dir.display().to_string(),
                "--write".into(),
                "--aeron-dir".into(),
                sidestep.display().to_string(),
            ],
        ),
    ];
    for (name, words) in cases {
        let state = scratch("state-embedded-refused");
        let out = common::ergo_aeron_tools()
            .env("XDG_STATE_HOME", &state)
            .args(&words)
            .args(["driver", "terminate"])
            .output()?;
        let stderr = text(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{name}: {stderr}");
        assert!(
            !stderr.contains("EMBEDDED"),
            "{name}: an embedded driver started: {stderr}"
        );
        assert!(!own.exists(), "{name}: the embedded directory was made");
        assert!(!state.exists(), "{name}: {} made", state.display());
        // The directory is the tool's own under another name: say so.
        if name.contains("own directory") {
            assert!(
                stderr.contains("no writes to the tool's own"),
                "{name}: {stderr}"
            );
        }
    }
    // A dry run on a link to the same directory is refused the same way.
    let out = common::ergo_aeron_tools()
        .args(["--embedded", "--embedded-dir", &dir, "--aeron-dir"])
        .arg(&link)
        .args(["driver", "terminate", "--dry-run"])
        .output()?;
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("no writes to the tool's own"), "{stderr}");
    std::fs::remove_dir_all(&root)?;
    Ok(())
}

#[test]
fn a_corrupt_history_file_is_one_notice_and_a_normal_run() -> TestResult {
    let fx = Fixture::start("hist-corrupt")?;
    let state = scratch("state-corrupt");
    let file = history_file(&state);
    std::fs::create_dir_all(file.parent().ok_or("parent")?)?;
    std::fs::write(&file, b"\x00\x01 not json")?;
    let dir = fx.dir.display().to_string();
    let out = common::ergo_aeron_tools()
        .env("XDG_STATE_HOME", &state)
        .args(["--aeron-dir", &dir, "counters", "--format", "json"])
        .output()?;
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stderr = text(&out.stderr);
    assert_eq!(
        stderr.lines().filter(|l| l.contains("history")).count(),
        1,
        "{stderr}"
    );
    assert_ne!(text(&out.stdout), "");
    Ok(())
}
