//! T18: every tab has a subcommand; each prints the core's table or JSON for
//! a live driver; a closed pipe is success; the bare binary refuses a pipe;
//! a missing driver is exit status 2.

#![cfg(feature = "cli")]

mod common;

use std::io::{BufRead, BufReader};
use std::process::Stdio;
use std::time::{Duration, Instant};

use clap::Parser;
use common::TestResult;
use common::driver::Fixture;
use ergo_aeron_tools::cli::{Args, subcommands};
use ergo_aeron_tools::{Source, TABS, Tab, json, read, table};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

fn streams_after_hiding(
    snapshot: &ergo_aeron_tools::Snapshot,
    flags: &[&str],
) -> Result<Vec<(i64, String)>, Box<dyn std::error::Error>> {
    let args = Args::try_parse_from(
        [
            "ergo-aeron-tools",
            "streams",
            "--format",
            "json",
            "--archive-streams",
            "hide",
        ]
        .into_iter()
        .chain(flags.iter().copied()),
    )?;
    let command = args.command.as_ref().ok_or("no subcommand")?;
    let mut out = Vec::new();
    assert_eq!(
        ergo_aeron_tools::cli::run_with(&args, command, &mut out, false, || Ok(snapshot.clone()))?,
        0
    );
    String::from_utf8(out)?
        .lines()
        .map(|line| {
            let row: serde_json::Value = serde_json::from_str(line)?;
            let id = row["stream_id"].as_i64().ok_or("missing stream id")?;
            let channel = row["channel"].as_str().ok_or("missing channel")?;
            Ok((id, channel.to_owned()))
        })
        .collect()
}

#[test]
fn hide_keeps_application_publications_on_default_control_stream_id() -> TestResult {
    use common::position;

    let udp = "aeron:udp?endpoint=127.0.0.1:40124";
    let mut s = common::healthy(10_000);
    s.counters.extend([
        position(100, 12, 14, (1, 10), "aeron:ipc", 64),
        position(101, 1, 14, (1, 10), "aeron:ipc", 65_536),
        position(102, 4, 15, (1, 10), "aeron:ipc", 64),
        position(103, 12, 16, (1, 10), udp, 64),
        position(104, 1, 16, (1, 10), udp, 65_536),
    ]);
    assert_eq!(
        streams_after_hiding(&s, &[])?,
        [(10, udp.into()), (10, "aeron:ipc".into())]
    );
    Ok(())
}

fn configured_archive_sample(ipc: &str, remote: &str, other: &str) -> ergo_aeron_tools::Snapshot {
    use common::position;
    use ergo_aeron_tools::Counter;
    use ergo_aeron_tools::snapshot::CounterDetail;

    let mut s = common::healthy(10_000);
    s.counters.extend([
        // Explicit pairs replace the default IPC request pair.
        position(95, 12, 10, (1, 10), ipc, 64),
        position(96, 1, 10, (1, 10), ipc, 65_536),
        position(97, 4, 11, (1, 10), ipc, 64),
        // The remote publisher's identity is unavailable on this driver.
        position(98, 5, 12, (1, 20), other, 64),
        position(99, 5, 13, (1, 30), other, 64),
        position(100, 12, 14, (1, 710), ipc, 64),
        position(101, 1, 14, (1, 710), ipc, 65_536),
        position(102, 4, 15, (1, 710), ipc, 64),
        position(103, 5, 16, (1, 711), remote, 64),
        position(104, 4, 17, (1, 711), remote, 64),
        // The Archive subscribes to application data as well.
        position(105, 5, 18, (1, 710), remote, 64),
        position(106, 4, 19, (1, 710), remote, 64),
        position(107, 5, 20, (1, 711), other, 64),
        position(108, 4, 21, (1, 711), other, 64),
        position(109, 12, 22, (1, 711), ipc, 64),
        position(110, 1, 22, (1, 711), ipc, 65_536),
        position(111, 4, 23, (1, 711), ipc, 64),
        // An image at a configured endpoint and ID, with no Archive subscriber.
        position(112, 5, 24, (2, 711), remote, 64),
    ]);
    for (id, registration_id, owner_id) in [
        (95, 10, 8),
        (96, 10, 8),
        (97, 11, 7),
        (100, 14, 8),
        (101, 14, 8),
        (102, 15, 7),
        (104, 17, 7),
        (106, 19, 7),
        (108, 21, 7),
        (111, 23, 7),
    ] {
        s.details.insert(
            id,
            CounterDetail {
                key: Vec::new(),
                registration_id,
                owner_id,
            },
        );
    }
    for (id, client, name) in [
        (200, 7_i64, "archive archiveId=42"),
        (202, 8, "archive-client"),
    ] {
        s.counters.push(Counter {
            id,
            type_id: 11,
            value: 9_900,
            label: format!("client-heartbeat: id={client} name={name} version=1.54.4 commit=0"),
            stream: None,
        });
        s.details.insert(
            id,
            CounterDetail {
                key: client.to_le_bytes().to_vec(),
                registration_id: client,
                owner_id: -1,
            },
        );
    }
    s.counters.push(Counter {
        id: 201,
        type_id: 101,
        value: 0,
        label: "Archive Errors - archiveId=42 version=1.54.4 commit=0".into(),
        stream: None,
    });
    s.details.insert(
        201,
        CounterDetail {
            key: 42_i64.to_le_bytes().to_vec(),
            registration_id: 30,
            owner_id: 7,
        },
    );
    s
}

#[test]
fn hide_accepts_independently_configured_archive_control_pairs() -> TestResult {
    let ipc = "aeron:ipc";
    let remote = "aeron:udp?endpoint=127.0.0.1:40123|alias=control";
    let other = "aeron:udp?endpoint=127.0.0.1:40124";
    let mut s = configured_archive_sample(ipc, remote, other);
    let pairs = [
        "--archive-control",
        "710@aeron:ipc",
        "--archive-control",
        "711@aeron:udp?endpoint=127.0.0.1:40123",
    ];
    let rows = streams_after_hiding(&s, &pairs)?;
    assert_eq!(
        rows,
        [
            (10, ipc.into()),
            (20, other.into()),
            (30, other.into()),
            (710, remote.into()),
            (711, other.into()),
            (711, ipc.into()),
            (711, remote.into()),
        ]
    );

    // A spy owned by the Archive does not establish a control subscription.
    // Leave the otherwise hidden image and all its identifying counters in place.
    let spy = format!("aeron-spy:{remote}");
    let archive_subscriber = s
        .counters
        .iter_mut()
        .find(|c| c.id == 104)
        .ok_or("missing Archive subscriber")?;
    *archive_subscriber = common::position(104, 4, 17, (1, 711), &spy, 64);
    let mut with_spy = rows;
    with_spy.insert(4, (711, remote.into()));
    assert_eq!(streams_after_hiding(&s, &pairs)?, with_spy);
    Ok(())
}

fn car_schema() -> String {
    format!("{ROOT}/../sbe/tests/fixtures/schemas/car.xml")
}

/// A driver with an IPC stream holding car messages, kept by a subscriber
/// that never polls. Fields drop in order: publication and subscription,
/// then the client, then the driver.
struct CarStream {
    _p: ergo_aeron::AeronPublication,
    _sub: ergo_aeron::AeronSubscription,
    aeron: ergo_aeron::Aeron,
    _ctx: ergo_aeron::AeronContext,
    fx: Fixture,
}

/// Stream `stream` with `n` car messages published.
fn car_stream(name: &str, stream: i32, n: usize) -> Result<CarStream, Box<dyn std::error::Error>> {
    let car = std::fs::read(format!("{ROOT}/../sbe/inspect/tests/book/car.bin"))?;
    stream_with(name, stream, n, &car)
}

/// The trade schema: a timestamp, a price and a side.
fn trade_schema() -> String {
    format!("{ROOT}/tests/fixtures/interpret.xml")
}

/// One trade: a timestamp in nanoseconds, a price and a side.
fn trade() -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&17u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&42u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&1_764_547_200_000_000_000i64.to_le_bytes());
    bytes.extend_from_slice(&123_450_000_000i64.to_le_bytes());
    bytes.push(1);
    bytes
}

/// Stream `stream` with `n` messages of `payload` published.
fn stream_with(
    name: &str,
    stream: i32,
    n: usize,
    payload: &[u8],
) -> Result<CarStream, Box<dyn std::error::Error>> {
    let fx = Fixture::start(name)?;
    let (ctx, aeron) = fx.client()?;
    let uri = c"aeron:ipc?term-length=65536";
    let sub = aeron.add_subscription(uri, stream, Duration::from_secs(5))?;
    let p = aeron.add_publication(uri, stream, Duration::from_secs(5))?;
    let until = Instant::now() + Duration::from_secs(5);
    let mut sent = 0;
    while sent < n && Instant::now() < until {
        if p.offer(payload).is_ok() {
            sent += 1;
        }
    }
    let want = term_bytes(payload) * i64::try_from(n).unwrap_or(0);
    fx.wait_for(|s| {
        s.counters
            .iter()
            .any(|c| c.type_id == 12 && c.value >= want)
    })?;
    Ok(CarStream {
        _p: p,
        _sub: sub,
        aeron,
        _ctx: ctx,
        fx,
    })
}

/// The bytes the driver's IPC term holds one message of `payload` in: the
/// payload, the 32-byte frame header, and the padding to a 32-byte
/// boundary. The publication position counter counts these.
fn term_bytes(payload: &[u8]) -> i64 {
    let framed = i64::try_from(payload.len()).unwrap_or(0) + 32;
    (framed + 31) / 32 * 32
}

#[test]
fn messages_prints_the_streams_retained_messages_in_every_format() -> TestResult {
    let stream = car_stream("cli-messages", 3001, 3)?;
    let dir = stream.fx.dir.display().to_string();
    let schema = car_schema();
    let base = [
        "messages",
        "--aeron-dir",
        dir.as_str(),
        "--stream",
        "3001",
        "--schema",
        schema.as_str(),
    ];
    let with = |format: &str| -> Result<std::process::Output, std::io::Error> {
        let mut a = base.to_vec();
        a.extend(["--format", format]);
        run(&a)
    };
    let compact = with("compact")?;
    assert!(
        compact.status.success(),
        "{}",
        String::from_utf8_lossy(&compact.stderr)
    );
    let want =
        std::fs::read_to_string(format!("{ROOT}/../sbe/inspect/tests/book/car.compact.txt"))?;
    let text = String::from_utf8(compact.stdout)?;
    assert_eq!(text.lines().collect::<Vec<_>>(), vec![want.trim_end(); 3]);

    let json = with("json")?;
    let lines: Vec<serde_json::Value> = String::from_utf8(json.stdout)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    assert_eq!(lines.len(), 3);
    assert!(
        lines
            .iter()
            .all(|v| v["class"] == "Exact" && v["message"] == "Car" && v["length"] == 108)
    );
    assert_eq!(lines[0]["reading"]["message"], "Car", "{}", lines[0]);

    // raw: a length prefix per message, which sbe-inspect decodes again.
    let raw = with("raw")?;
    assert_eq!(raw.stdout.len(), 3 * (4 + 108));
    let catalogue = ergo_sbe_inspect::Catalogue::builder()
        .path(&schema)?
        .build()?;
    let mut again = Vec::new();
    ergo_sbe_inspect::filter::run(
        &catalogue,
        &ergo_sbe_inspect::filter::Options::default(),
        raw.stdout.as_slice(),
        &mut again,
    )?;
    assert_eq!(
        String::from_utf8(again)?
            .lines()
            .filter(|l| *l == want.trim_end())
            .count(),
        3
    );

    let mut counts = base.to_vec();
    counts.extend(["--counts", "--format", "table"]);
    let out = run(&counts)?;
    let text = String::from_utf8(out.stdout)?;
    let row: Vec<&str> = text
        .lines()
        .nth(1)
        .unwrap_or("")
        .split_whitespace()
        .collect();
    assert_eq!((row[0], row[1], row[3]), ("Car", "3", "108"), "{text}");
    Ok(())
}

#[test]
fn message_counts_are_numbers_and_one_read_has_no_rate() -> TestResult {
    let stream = car_stream("cli-count-types", 3014, 3)?;
    let dir = stream.fx.dir.display().to_string();
    let schema = car_schema();
    let counts = |format: &str| {
        run(&[
            "messages",
            "--aeron-dir",
            &dir,
            "--schema",
            &schema,
            "--counts",
            "--format",
            format,
        ])
    };
    let row: serde_json::Value = serde_json::from_slice(&counts("json")?.stdout)?;
    assert_eq!(
        row,
        serde_json::json!({"message": "Car", "count": 3, "per s": null, "avg bytes": 108})
    );
    let table = String::from_utf8(counts("table")?.stdout)?;
    let row: Vec<&str> = table
        .lines()
        .nth(1)
        .unwrap_or("")
        .split_whitespace()
        .collect();
    assert_eq!(row, ["Car", "3", "-", "108"], "{table}");
    Ok(())
}

/// Half of all session ids are negative, and `streams` prints them so.
#[test]
fn a_negative_session_id_is_a_value_not_a_flag() -> TestResult {
    use ergo_aeron_tools::cli::Command;

    let parse = |args: &[&str]| {
        Args::try_parse_from(std::iter::once(&"ergo-aeron-tools").chain(args))
            .map_err(|e| e.to_string())
    };
    let ids = ["--stream", "-3", "--session", "-1362093805"];
    let ui = parse(&ids)?;
    assert_eq!((ui.stream, ui.session), (Some(-3), Some(-1_362_093_805)));
    for name in ["messages", "log"] {
        let args = parse(&[&[name], ids.as_slice()].concat())?;
        let Some(
            Command::Messages {
                stream, session, ..
            }
            | Command::Log {
                stream, session, ..
            },
        ) = args.command
        else {
            return Err(name.into());
        };
        assert_eq!((stream, session), (Some(-3), Some(-1_362_093_805)));
    }
    // A flag after a forgotten value is still a mistake.
    assert!(parse(&["messages", "--session", "--follow"]).is_err());
    Ok(())
}

/// The screen's `--stream` is not the command's: read before a command it
/// would be dropped, and another stream's messages shown.
#[test]
fn a_stream_named_before_the_command_is_refused_not_ignored() -> TestResult {
    let stream = car_stream("cli-early-stream", 3015, 1)?;
    let dir = stream.fx.dir.display().to_string();
    let out = run(&["--aeron-dir", &dir, "--stream", "9", "messages"])?;
    let err = String::from_utf8(out.stderr)?;
    assert_eq!(out.status.code(), Some(2), "{err}");
    assert_eq!(out.stdout, b"");
    assert!(
        err.contains("--stream") && err.contains("after the command"),
        "{err}"
    );
    Ok(())
}

/// A label the table shortens is not a row that is missing: only the second
/// is partial data. JSON holds the label whole.
#[test]
fn a_shortened_label_is_not_reported_as_partial_data() -> TestResult {
    let fx = Fixture::start("cli-long-label")?;
    let (_ctx, aeron) = fx.client()?;
    let uri = std::ffi::CString::new(format!(
        "aeron:ipc?term-length=65536|alias={}",
        "x".repeat(170)
    ))?;
    let _p = aeron.add_publication(&uri, 3016, Duration::from_secs(5))?;
    fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12))?;
    let dir = fx.dir.display().to_string();
    let counters = |format: &str| run(&["counters", "--aeron-dir", &dir, "--format", format]);
    let table = counters("table")?;
    assert!(String::from_utf8(table.stdout)?.contains('…'));
    let err = String::from_utf8(table.stderr)?;
    assert!(!err.contains("partial data"), "{err}");
    assert!(
        err.contains("160 characters") && err.contains("--format json"),
        "{err}"
    );
    let json = counters("json")?;
    assert!(String::from_utf8(json.stdout)?.contains(&"x".repeat(170)));
    assert_eq!(String::from_utf8(json.stderr)?, "");
    Ok(())
}

/// `messages` with `ERGON_SCHEMA_DIR` set and the given extra arguments.
fn messages_with_env(
    dir: &str,
    env: &std::ffi::OsStr,
    more: &[&str],
) -> Result<(String, String), Box<dyn std::error::Error>> {
    let mut args = vec![
        "messages",
        "--aeron-dir",
        dir,
        "--stream",
        "3003",
        "--format",
        "compact",
    ];
    args.extend(more);
    let out = common::ergo_aeron_tools()
        .env(ergo_aeron_tools::schema_env::ENV, env)
        .args(&args)
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok((
        String::from_utf8(out.stdout)?,
        String::from_utf8(out.stderr)?,
    ))
}

#[test]
fn messages_finds_its_schemas_in_ergon_schema_dir_unless_a_flag_is_given() -> TestResult {
    use ergo_aeron_tools::schema_env::ENV;
    let stream = car_stream("cli-schema-env", 3003, 2)?;
    let dir = stream.fx.dir.display().to_string();
    let schemas = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cli-schema-env");
    std::fs::create_dir_all(&schemas)?;
    std::fs::copy(car_schema(), schemas.join("car.xml"))?;
    let want =
        std::fs::read_to_string(format!("{ROOT}/../sbe/inspect/tests/book/car.compact.txt"))?;

    // The variable alone: the messages decode, and standard error says where
    // the schemas came from.
    let (out, err) = messages_with_env(&dir, schemas.as_os_str(), &[])?;
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        vec![want.trim_end(); 2],
        "{err}"
    );
    assert!(
        err.contains(&format!(
            "schemas: {} from {ENV}, 1 files",
            schemas.display()
        )),
        "{err}"
    );

    // A flag wins: the variable is not read, so a bad one is not mentioned.
    let (out, err) = messages_with_env(
        &dir,
        std::ffi::OsStr::new("/no/such/schemas"),
        &["--schema", &car_schema()],
    )?;
    assert_eq!(out.lines().collect::<Vec<_>>(), vec![want.trim_end(); 2]);
    assert!(!err.contains(ENV), "{err}");

    // A bad directory is a warning, never an error: the bytes are shown.
    let (out, err) = messages_with_env(&dir, std::ffi::OsStr::new("/no/such/schemas"), &[])?;
    assert!(err.contains(&format!("{ENV}=/no/such/schemas")), "{err}");
    assert_eq!(out.lines().count(), 2, "{out}");
    assert!(!out.contains("Car"), "{out}");
    Ok(())
}

#[test]
fn the_schema_count_is_of_the_files_that_loaded() -> TestResult {
    use ergo_aeron_tools::schema_env::ENV;
    let stream = car_stream("cli-schema-count", 3003, 2)?;
    let dir = stream.fx.dir.display().to_string();
    let schemas = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cli-schema-count");
    if schemas.exists() {
        std::fs::remove_dir_all(&schemas)?;
    }
    std::fs::create_dir_all(&schemas)?;
    std::fs::copy(car_schema(), schemas.join("car.xml"))?;
    std::fs::write(schemas.join("broken.xml"), "<not-a-schema/>")?;
    let (_, err) = messages_with_env(&dir, schemas.as_os_str(), &[])?;
    // The broken file is named and skipped, and the count is of what loaded.
    assert!(err.contains("broken.xml"), "{err}");
    assert!(
        err.contains(&format!(
            "schemas: {} from {ENV}, 1 files",
            schemas.display()
        )),
        "{err}"
    );
    Ok(())
}

#[test]
fn a_schema_directory_is_never_taken_for_a_url() -> TestResult {
    let stream = car_stream("cli-schema-url", 3003, 2)?;
    let dir = stream.fx.dir.display().to_string();
    let base = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cli-schema-url");
    let schemas = base.join("https:/sub");
    std::fs::create_dir_all(&schemas)?;
    std::fs::copy(car_schema(), schemas.join("car.xml"))?;
    // The value as typed has `://` in it: the files in it are still files.
    let typed = format!("{}/https://sub", base.display());
    let (out, err) = messages_with_env(&dir, std::ffi::OsStr::new(&typed), &[])?;
    assert!(out.contains("Car"), "{out} {err}");
    assert!(!err.contains("warning"), "{err}");
    Ok(())
}

#[test]
fn messages_raw_flag_shows_hex_and_ascii_for_json_and_sbe() -> TestResult {
    let json = stream_with("cli-json-raw", 3014, 1, br#"{"event":1}"#)?;
    let sbe = car_stream("cli-sbe-raw", 3015, 1)?;
    for (stream, raw_hex, ascii) in [
        (&json, "7b 22 65 76", r#"|{"event":1}|"#),
        (&sbe, "43 69 76 69 63", "Civic"),
    ] {
        let out = run(&[
            "messages",
            "--aeron-dir",
            &stream.fx.dir.display().to_string(),
            "--schema",
            &car_schema(),
            "--format",
            "pretty",
            "--raw",
        ])?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8(out.stdout)?;
        assert!(text.contains(raw_hex) && text.contains(ascii), "{text}");
        assert!(
            !text.contains("\"event\": 1") && !text.contains("model:"),
            "{text}"
        );
    }
    Ok(())
}

#[test]
fn messages_interprets_its_values_when_asked() -> TestResult {
    let stream = stream_with("cli-interpret", 3010, 1, &trade())?;
    let dir = stream.fx.dir.display().to_string();
    let schema = trade_schema();
    let base = [
        "messages",
        "--aeron-dir",
        dir.as_str(),
        "--stream",
        "3010",
        "--schema",
        schema.as_str(),
    ];

    // Without the flag, the values are as they are on the wire.
    let mut plain = base.to_vec();
    plain.extend(["--format", "compact"]);
    let plain = run(&plain)?;
    assert!(
        plain.status.success(),
        "{}",
        String::from_utf8_lossy(&plain.stderr)
    );
    let text = String::from_utf8(plain.stdout)?;
    assert!(text.contains("ts: 1764547200000000000,"), "{text}");
    assert!(!text.contains("->"), "{text}");

    // With it: the raw value first, what it means next to it, and a guess
    // marked with a question mark.
    let mut with = base.to_vec();
    with.extend(["--interpret", "--format", "compact"]);
    let out = run(&with)?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout)?;
    assert!(
        text.contains("ts: 1764547200000000000 -> 2025-12-01 00:00:00.000000000 UTC (ns, name?)"),
        "{text}"
    );
    assert!(
        text.contains("value: 123450000000 -> 1234.5 (1e-8, schema)"),
        "{text}"
    );

    // The JSON carries the raw value and what it means.
    let mut with = base.to_vec();
    with.extend(["--interpret", "--format", "json"]);
    let out = run(&with)?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let line = String::from_utf8(out.stdout)?;
    let v: serde_json::Value = serde_json::from_str(line.trim())?;
    assert_eq!(v["interpreted"]["ts"]["raw"], 1_764_547_200_000_000_000i64);
    assert_eq!(
        v["interpreted"]["ts"]["interpreted"]["value"],
        "2025-12-01 00:00:00.000000000 UTC"
    );
    assert_eq!(v["interpreted"]["ts"]["interpreted"]["how"], "name");
    assert_eq!(v["interpreted"]["price.value"]["raw"], 123_450_000_000i64);
    assert_eq!(
        v["interpreted"]["price.value"]["interpreted"]["value"],
        "1234.5"
    );

    // The pretty form says it too, one field per line.
    let mut with = base.to_vec();
    with.extend(["--interpret", "--format", "pretty"]);
    let out = run(&with)?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout)?;
    assert!(
        text.contains("ts: 1764547200000000000 -> 2025-12-01 00:00:00.000000000 UTC (ns, name?)"),
        "{text}"
    );
    Ok(())
}

#[test]
fn messages_reads_a_converters_file_named_by_the_flag_or_the_environment() -> TestResult {
    let stream = stream_with("cli-converters", 3011, 1, &trade())?;
    let dir = stream.fx.dir.display().to_string();
    let schema = trade_schema();
    let file = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cli-converters.toml");
    std::fs::write(
        &file,
        "[[rule]]\nmessage = \"Trade\"\nfield = \"ts\"\nconverter = \"epoch\"\nunit = \"ns\"\n\n\
         [[rule]]\ntype = \"Side\"\nconverter = \"enum\"\n\n\
         [[rule]]\ntype = \"Price\"\nconverter = \"scaled\"\nexponent = -6\n",
    )?;
    let base = [
        "messages",
        "--aeron-dir",
        dir.as_str(),
        "--stream",
        "3011",
        "--schema",
        schema.as_str(),
        "--format",
        "compact",
    ];

    // The flag names the file: its rules win over the standard ones.
    let mut with = base.to_vec();
    with.extend(["--converters", file.to_str().unwrap_or_default()]);
    let out = run(&with)?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout)?;
    assert!(
        text.contains(
            "ts: 1764547200000000000 -> 2025-12-01 00:00:00.000000000 UTC (ns, converter)"
        ),
        "{text}"
    );
    assert!(text.contains("side: 1 -> BUY (converter)"), "{text}");
    assert!(
        text.contains("value: 123450000000 -> 123450 (1e-6, converter)"),
        "{text}"
    );

    // The environment variable is the fallback for the flag.
    let out = common::ergo_aeron_tools()
        .env("ERGO_AERON_CONVERTERS", &file)
        .args(base)
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout)?;
    assert!(
        text.contains(
            "ts: 1764547200000000000 -> 2025-12-01 00:00:00.000000000 UTC (ns, converter)"
        ),
        "{text}"
    );
    assert!(text.contains("side: 1 -> BUY (converter)"), "{text}");
    Ok(())
}

#[test]
fn a_converters_file_that_cannot_be_read_is_an_error_naming_it() -> TestResult {
    let stream = stream_with("cli-converters-bad", 3012, 1, &trade())?;
    let dir = stream.fx.dir.display().to_string();
    let schema = trade_schema();
    let missing = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("no-such-file.toml");

    // A file that is not there: the path is named, and nothing is printed.
    let out = run(&[
        "messages",
        "--aeron-dir",
        &dir,
        "--stream",
        "3012",
        "--schema",
        &schema,
        "--converters",
        missing.to_str().unwrap_or_default(),
    ])?;
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout, b"");
    let err = String::from_utf8(out.stderr)?;
    assert!(err.contains(missing.to_str().unwrap_or_default()), "{err}");
    assert!(err.starts_with("ergo-aeron-tools: "), "{err}");

    // A rule that is not valid: the file, the line and the field are named.
    let bad = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cli-bad-converters.toml");
    std::fs::write(&bad, "[[rule]]\ntype = \"Side\"\nconverter = \"nope\"\n")?;
    let out = run(&[
        "messages",
        "--aeron-dir",
        &dir,
        "--stream",
        "3012",
        "--schema",
        &schema,
        "--converters",
        bad.to_str().unwrap_or_default(),
    ])?;
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8(out.stderr)?;
    assert!(err.contains(bad.to_str().unwrap_or_default()), "{err}");
    assert!(err.contains("converter: unknown converter 'nope'"), "{err}");

    // The environment variable names it too: a file that is not there is an
    // error, not a shrug.
    let out = common::ergo_aeron_tools()
        .env("ERGO_AERON_CONVERTERS", &missing)
        .args([
            "messages",
            "--aeron-dir",
            &dir,
            "--stream",
            "3012",
            "--schema",
            &schema,
        ])
        .output()?;
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8(out.stderr)?;
    assert!(err.contains(missing.to_str().unwrap_or_default()), "{err}");
    Ok(())
}

#[test]
fn messages_names_the_streams_when_it_cannot_choose_and_formats_are_checked() -> TestResult {
    let stream = car_stream("cli-messages-two", 3002, 1)?;
    let fx = &stream.fx;
    let _other = stream
        .aeron
        .add_publication(c"aeron:ipc", 3003, Duration::from_secs(5))?;
    fx.wait_for(|s| s.counters.iter().filter(|c| c.type_id == 12).count() == 2)?;
    let dir = fx.dir.display().to_string();
    let out = run(&["messages", "--aeron-dir", &dir])?;
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8(out.stderr)?;
    assert!(
        err.contains("--stream") && err.contains("3002") && err.contains("3003"),
        "{err}"
    );
    let out = run(&["messages", "--aeron-dir", &dir, "--stream", "9"])?;
    assert_eq!(out.status.code(), Some(2));
    let out = run(&["counters", "--aeron-dir", &dir, "--format", "compact"])?;
    assert_eq!(out.status.code(), Some(2), "compact is for messages");
    Ok(())
}

/// `messages --format raw` of one message of `len` bytes, published to a
/// stream of its own on a 32 MiB term (so Aeron itself accepts it).
fn print_one_message(
    name: &str,
    stream: i32,
    len: usize,
) -> Result<(Vec<u8>, String), Box<dyn std::error::Error>> {
    let fx = Fixture::start(name)?;
    let (_ctx, aeron) = fx.client()?;
    let uri = c"aeron:ipc?term-length=33554432";
    let _sub = aeron.add_subscription(uri, stream, Duration::from_secs(5))?;
    let p = aeron.add_publication(uri, stream, Duration::from_secs(5))?;
    let big = vec![0x5a_u8; len];
    let until = Instant::now() + Duration::from_secs(5);
    while p.offer(&big).is_err() {
        assert!(Instant::now() < until, "offer");
    }
    fx.wait_for(|s| {
        s.counters
            .iter()
            .any(|c| c.type_id == 12 && c.value >= i64::try_from(len).unwrap_or(i64::MAX))
    })?;
    let dir = fx.dir.display().to_string();
    let stream = stream.to_string();
    let out = run(&[
        "messages",
        "--aeron-dir",
        &dir,
        "--stream",
        &stream,
        "--format",
        "raw",
    ])?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok((
        out.stdout,
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

#[test]
fn messages_without_follow_prints_a_message_larger_than_one_read() -> TestResult {
    // 1.5 MiB: more than one 1 MiB read, within the 2 MiB a message may be.
    let len = 3 << 19;
    let (out, _) = print_one_message("cli-big", 3005, len)?;
    assert_eq!(out.len(), 4 + len, "the whole message, once");
    Ok(())
}

/// A message over the budget is not held to print it: nothing is printed
/// for it, the command still ends (the tool's memory has a bound), and it
/// says on stderr that a message was cut.
#[test]
fn messages_without_follow_prints_nothing_of_a_message_over_the_budget() -> TestResult {
    let (out, err) = print_one_message("cli-over", 3006, ergo_aeron_tools::budget::MESSAGE + 1)?;
    assert!(out.is_empty(), "{} bytes printed", out.len());
    assert!(err.contains("1 message over 2 MiB cut"), "stderr: {err}");
    assert!(
        !err.contains("skipped 0 bytes"),
        "a size cut is not a skip: {err}"
    );
    Ok(())
}

#[test]
fn t18_a_follow_into_a_pipe_nobody_reads_never_holds_the_publisher() -> TestResult {
    let fx = Fixture::start("cli-follow")?;
    let (_ctx, aeron) = fx.client()?;
    let uri = c"aeron:ipc?term-length=65536";
    let consumer = aeron.add_subscription(uri, 3004, Duration::from_secs(5))?;
    let p = aeron.add_publication(uri, 3004, Duration::from_secs(5))?;
    fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12))?;
    let dir = fx.dir.display().to_string();
    let mut child = common::ergo_aeron_tools()
        .args([
            "messages",
            "--aeron-dir",
            &dir,
            "--stream",
            "3004",
            "--follow",
            "--format",
            "raw",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::sleep(Duration::from_millis(300));
    // Four term windows, each offer given half a second; the pipe is never read.
    let msg = [5_u8; 200];
    for _ in 0..4 * 65536 / 256 {
        let until = Instant::now() + Duration::from_millis(500);
        while p.offer(&msg).is_err() {
            assert!(Instant::now() < until, "the publisher was held");
            consumer.poll_fragments(|_, _| {}, 100)?;
        }
        consumer.poll_fragments(|_, _| {}, 100)?;
    }
    assert!(child.try_wait()?.is_none(), "still following");
    child.kill()?;
    child.wait()?;
    Ok(())
}

/// Frames in one of the stalled follow's 64 KiB terms: 200 bytes of message
/// and the header are 256 bytes, so no term ends in padding.
const FRAMES_PER_TERM: u16 = 256;

/// An attached `messages --follow` that has printed message 0 and is then not
/// read while 32 terms go by: some 500 KB of lines, far more than a pipe
/// holds, so it is stuck in a write. Fields drop in order: the child's pipes,
/// publication and subscription, the client, then the driver.
struct Stalled {
    child: std::process::Child,
    lines: BufReader<std::process::ChildStdout>,
    /// Standard error, read from the start: only standard output is stalled.
    said: std::thread::JoinHandle<std::io::Result<Vec<u8>>>,
    p: ergo_aeron::AeronPublication,
    consumer: ergo_aeron::AeronSubscription,
    _aeron: ergo_aeron::Aeron,
    _ctx: ergo_aeron::AeronContext,
    _fx: Fixture,
}

/// The last message [`stalled_follow`] publishes.
const LAST: u16 = 32 * FRAMES_PER_TERM;

/// Publish message `seq`, keeping the publisher's one subscriber drained.
fn offer_seq(
    p: &ergo_aeron::AeronPublication,
    consumer: &ergo_aeron::AeronSubscription,
    seq: u16,
) -> TestResult {
    let mut msg = [0_u8; 200];
    msg[..2].copy_from_slice(&seq.to_le_bytes());
    let until = Instant::now() + Duration::from_millis(500);
    while p.offer(&msg).is_err() {
        assert!(Instant::now() < until, "the publisher was held");
        consumer.poll_fragments(|_, _| {}, 100)?;
    }
    consumer.poll_fragments(|_, _| {}, 100)?;
    Ok(())
}

fn stalled_follow(name: &str, stream: i32) -> Result<Stalled, Box<dyn std::error::Error>> {
    let fx = Fixture::start(name)?;
    let (ctx, aeron) = fx.client()?;
    let uri = c"aeron:ipc?term-length=65536";
    let consumer = aeron.add_subscription(uri, stream, Duration::from_secs(5))?;
    let p = aeron.add_publication(uri, stream, Duration::from_secs(5))?;
    fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12))?;
    offer_seq(&p, &consumer, 0)?;
    let dir = fx.dir.display().to_string();
    let stream = stream.to_string();
    let mut child = common::ergo_aeron_tools()
        .args([
            "messages",
            "--aeron-dir",
            &dir,
            "--stream",
            &stream,
            "--follow",
            "--format",
            "compact",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let said = common::drain(child.stderr.take().ok_or("no stderr")?);
    let mut lines = BufReader::new(child.stdout.take().ok_or("no stdout")?);
    // Printed: it is following, its interrupt handler long installed.
    if lines.read_line(&mut String::new())? == 0 {
        return Err("printed nothing".into());
    }
    for seq in 1..=LAST {
        offer_seq(&p, &consumer, seq)?;
        // Paced, so the child writes what it reads until the pipe is full.
        if seq % 16 == 0 {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    Ok(Stalled {
        child,
        lines,
        said,
        p,
        consumer,
        _aeron: aeron,
        _ctx: ctx,
        _fx: fx,
    })
}

fn signal(child: &std::process::Child, name: &str) -> TestResult {
    let status = std::process::Command::new("kill")
        .args([format!("-{name}"), child.id().to_string()])
        .status()?;
    assert!(status.success());
    Ok(())
}

/// The child's exit status, killing it if it is still there after 10 s.
fn exit_within_10s(
    child: &mut std::process::Child,
) -> Result<std::process::ExitStatus, Box<dyn std::error::Error>> {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(s) = child.try_wait()? {
            return Ok(s);
        }
        if Instant::now() >= until {
            child.kill()?;
            child.wait()?;
            return Err("still running 10 s after the signal".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The sequence number a compact line shows in its first two bytes:
/// `200 bytes  LL HH ..`.
fn sequence(line: &str) -> Result<u16, Box<dyn std::error::Error>> {
    let mut hex = line.split_whitespace().skip(2);
    let mut byte = || -> Result<u8, Box<dyn std::error::Error>> {
        Ok(u8::from_str_radix(hex.next().ok_or("short line")?, 16)?)
    };
    Ok(u16::from_le_bytes([byte()?, byte()?]))
}

/// An interrupted attached follow ends the run itself, so what it lost and
/// had not yet said is said, rather than being killed by the signal.
#[test]
fn an_interrupted_attached_follow_says_what_it_lost_and_exits_0() -> TestResult {
    for (n, sig) in (0..).zip(["INT", "TERM", "HUP"]) {
        let mut f = stalled_follow(&format!("cli-int-{sig}"), 3006 + n)?;
        // Read again, on a thread so that no wait here is without a limit.
        let (tx, rx) = std::sync::mpsc::channel();
        let lines = f.lines;
        std::thread::spawn(move || {
            lines
                .lines()
                .map_while(Result::ok)
                .try_for_each(|l| tx.send(l))
        });
        let mut printed = 1_u64;
        // Quiet: it has caught up, or skipped to the head.
        while rx.recv_timeout(Duration::from_millis(500)).is_ok() {
            printed += 1;
            assert!(printed <= u64::from(LAST) + 1, "SIG{sig}: never quiet");
        }
        // One more, printed after every loss before it was counted. The tap
        // may skip it (its subscriber is already past it), so until one shows.
        let mut published = u64::from(LAST) + 1;
        loop {
            assert!(published < u64::from(LAST) + 50, "SIG{sig}: gone quiet");
            offer_seq(&f.p, &f.consumer, LAST + 1)?;
            published += 1;
            if let Ok(line) = rx.recv_timeout(Duration::from_millis(200)) {
                assert_eq!(sequence(&line)?, LAST + 1, "SIG{sig}");
                printed += 1;
                break;
            }
        }
        let lost = (published - printed) * 256;
        assert!(lost > 0, "SIG{sig}: it never fell behind");
        signal(&f.child, sig)?;
        let status = exit_within_10s(&mut f.child)?;
        let said = String::from_utf8(f.said.join().map_err(|_| "stderr thread")??)?;
        assert_eq!(status.code(), Some(0), "SIG{sig}: {status:?}: {said}");
        let skipped: u64 = said
            .lines()
            .filter_map(|l| {
                l.split_once("skipped ")?
                    .1
                    .split_once(" bytes")?
                    .0
                    .parse::<u64>()
                    .ok()
            })
            .sum();
        assert_eq!(skipped, lost, "SIG{sig}: {said}");
    }
    Ok(())
}

/// A write to a pipe nobody reads never returns, so the interrupt cannot be
/// seen by the loop: the run still ends, with status 130.
#[test]
fn an_interrupt_ends_a_follow_stuck_on_a_pipe_nobody_reads() -> TestResult {
    let mut f = stalled_follow("cli-int-stuck", 3009)?;
    std::thread::sleep(Duration::from_millis(300));
    assert!(f.child.try_wait()?.is_none(), "still following");
    signal(&f.child, "INT")?;
    let status = exit_within_10s(&mut f.child)?;
    assert_eq!(status.code(), Some(130), "{status:?}");
    Ok(())
}

/// A real error on a driver's file is not made again or swallowed: the run
/// ends with status 2 and says which file and why.
#[cfg(unix)]
#[test]
fn a_log_the_follow_may_not_read_ends_it_with_status_2_and_says_why() -> TestResult {
    use std::os::unix::fs::PermissionsExt as _;
    let fx = Fixture::start("cli-eacces")?;
    let (_ctx, aeron) = fx.client()?;
    let uri = c"aeron:ipc?term-length=65536";
    let consumer = aeron.add_subscription(uri, 3030, Duration::from_secs(5))?;
    let p = aeron.add_publication(uri, 3030, Duration::from_secs(5))?;
    fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12))?;
    offer_seq(&p, &consumer, 0)?;
    let dir = fx.dir.display().to_string();
    let mut child = common::ergo_aeron_tools()
        .args(["messages", "--aeron-dir", &dir, "--stream", "3030"])
        .args(["--follow", "--format", "compact"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let said = common::drain(child.stderr.take().ok_or("no stderr")?);
    let mut lines = BufReader::new(child.stdout.take().ok_or("no stdout")?);
    if lines.read_line(&mut String::new())? == 0 {
        return Err("printed nothing".into());
    }
    let rest = common::discard(lines);
    // The follow reads the log again after a batch: it may not now.
    let log = std::fs::read_dir(fx.dir.join("publications"))?
        .map(|e| e.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .find(|p| p.extension().is_some_and(|e| e == "logbuffer"))
        .ok_or("no log")?;
    std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o000))?;
    offer_seq(&p, &consumer, 1)?;
    let status = exit_within_10s(&mut child)?;
    rest.join().map_err(|_| "stdout thread")??;
    let said = String::from_utf8(said.join().map_err(|_| "stderr thread")??)?;
    std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o644))?;
    assert_eq!(status.code(), Some(2), "{status:?}: {said}");
    assert!(
        said.contains("logbuffer") && said.contains("Permission denied"),
        "{said}"
    );
    Ok(())
}

fn run(args: &[&str]) -> Result<std::process::Output, std::io::Error> {
    common::ergo_aeron_tools().args(args).output()
}

#[test]
fn every_tab_has_a_subcommand_that_prints_that_tab() -> TestResult {
    let names = subcommands();
    for t in TABS {
        assert!(
            names.iter().any(|n| n == t.subcommand),
            "{:?}",
            t.subcommand
        );
        // `replay` names the recording it replays.
        let id: &[&str] = if t.tab == Tab::Payload { &["0"] } else { &[] };
        let args = Args::try_parse_from([&["ergo-aeron-tools", t.subcommand], id].concat())?;
        let command = args.command.ok_or("no subcommand")?;
        assert_eq!(command.tab(), Some(t.tab));
    }
    assert!(names.iter().any(|n| n == "health"));
    assert!(names.iter().any(|n| n == "snapshot"));
    // The log inspector and the driver action (phase 3c).
    assert!(names.iter().any(|n| n == "log"));
    Args::try_parse_from(["ergo-aeron-tools", "log", "--file", "x.logbuffer"])?;
    Args::try_parse_from(["ergo-aeron-tools", "driver", "terminate", "--write"])?;
    Ok(())
}

#[test]
fn each_subcommand_prints_the_cores_table_and_json() -> TestResult {
    let fx = Fixture::start("cli")?;
    // A frozen copy, so two reads see the same values.
    let frozen = fx.frozen("cli-frozen")?;
    let dir = frozen.display().to_string();
    let s = read(&frozen, common::driver::now_ms())?;
    let src = Source {
        now: &s,
        previous: None,
        mark: None,
    };
    // `messages` reads a stream's log, not the driver's counters: its own
    // tests are below. The archive tabs read an archive (`tests/archive*.rs`
    // and the java lane).
    for t in TABS
        .iter()
        .filter(|t| t.tab != Tab::Messages && !t.tab.is_archive())
    {
        let out = run(&[t.subcommand, "--aeron-dir", &dir, "--format", "table"])?;
        assert!(
            out.status.success(),
            "{}: {}",
            t.subcommand,
            String::from_utf8_lossy(&out.stderr)
        );
        // Every line, not the header only; the driver tab's heartbeat age is
        // the one value that moves with the clock.
        let keep = |text: &str| -> Vec<String> {
            text.lines()
                .filter(|l| !l.starts_with("heartbeat age ms"))
                .map(str::to_owned)
                .collect()
        };
        assert_eq!(
            keep(&String::from_utf8(out.stdout)?),
            keep(&table(t.tab, src).render()),
            "{}",
            t.subcommand
        );
        // In a pipe, JSON is the default: one object per line, the core's.
        let out = run(&[t.subcommand, "--aeron-dir", &dir])?;
        assert!(out.status.success());
        let mut lines: Vec<serde_json::Value> = String::from_utf8(out.stdout)?
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        let mut want = json(t.tab, src);
        for v in lines.iter_mut().chain(want.iter_mut()) {
            assert!(v.is_object(), "{v}");
            if let Some(age) = v.get_mut("heartbeat_age_ms") {
                *age = serde_json::Value::Null;
            }
        }
        assert_eq!(lines, want, "{}", t.subcommand);
    }
    let out = run(&["counters", "--aeron-dir", &dir, "--type", "0"])?;
    let lines: Vec<serde_json::Value> = String::from_utf8(out.stdout)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    assert_eq!(lines.len(), 46);
    assert!(lines.iter().all(|v| v["type_id"] == 0));
    Ok(())
}

#[test]
fn health_warns_on_driver_errors_and_alarms_when_the_count_rises() -> TestResult {
    let args = Args::try_parse_from(["tool", "health", "--between", "0", "--format", "json"])?;
    let command = args.command.as_ref().ok_or("no subcommand")?;
    for (before, verdict, code, reason) in [
        (1, "WARN", 0, "Errors: 1"),
        (0, "ALARM", 1, "Errors: rose by 1 to 1"),
    ] {
        let mut sample = common::healthy(10_000);
        sample.counters[15].label = "Errors".into();
        common::set(&mut sample, 15, before);
        let mut out = Vec::new();
        let status = ergo_aeron_tools::cli::run_with(&args, command, &mut out, false, || {
            let read = sample.clone();
            common::set(&mut sample, 15, 1);
            Ok(read)
        })?;
        let health: serde_json::Value = serde_json::from_slice(&out)?;
        assert_eq!(health["verdict"], verdict, "{health}");
        assert_eq!(health["reasons"][0], reason);
        assert_eq!(status, code);
    }
    Ok(())
}

#[test]
fn health_and_snapshot_on_a_live_driver() -> TestResult {
    let fx = Fixture::start("cli-health")?;
    let dir = fx.dir.display().to_string();
    let out = run(&[
        "health",
        "--aeron-dir",
        &dir,
        "--between",
        "100",
        "--format",
        "json",
    ])?;
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(v["verdict"], "OK", "{}", v["reasons"]);
    // The table form is the same verdict and then its reasons, one per line.
    let out = run(&[
        "health",
        "--aeron-dir",
        &dir,
        "--between",
        "100",
        "--format",
        "table",
    ])?;
    assert_eq!(String::from_utf8(out.stdout)?, "OK\n");
    let out = run(&["snapshot", "--aeron-dir", &dir])?;
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    for key in [
        "driver", "health", "streams", "counters", "errors", "losses", "notes",
    ] {
        assert!(v.get(key).is_some(), "snapshot has no {key}");
    }
    Ok(())
}

#[test]
fn a_reader_that_closes_the_pipe_ends_the_run_with_success() -> TestResult {
    let fx = Fixture::start("cli-pipe")?;
    let dir = fx.dir.display().to_string();
    let mut child = common::ergo_aeron_tools()
        .args(["counters", "--aeron-dir", &dir, "--watch", "0.1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let said = common::drain(child.stderr.take().ok_or("no stderr")?);
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let mut first = String::new();
    BufReader::new(stdout).read_line(&mut first)?;
    assert!(first.starts_with('{'), "{first}");
    // The reader is gone (`| head -1`); the next write fails with EPIPE.
    let until = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() > until {
            child.kill()?;
            return Err("still running 10 s after the pipe closed".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let said = String::from_utf8(said.join().map_err(|_| "stderr thread")??)?;
    assert_eq!(status.code(), Some(0), "{said}");
    Ok(())
}

#[test]
fn the_bare_binary_refuses_a_pipe_and_writes_no_screen_codes() -> TestResult {
    let out = run(&[])?;
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout, b"");
    let err = String::from_utf8(out.stderr)?;
    assert!(!err.contains('\u{1b}'));
    for name in subcommands() {
        assert!(err.contains(&name), "{name} not listed: {err}");
    }
    Ok(())
}

#[test]
fn the_tab_flag_takes_every_tab_name_and_nothing_else() {
    for t in TABS {
        let args = Args::try_parse_from(["ergo-aeron-tools", "--tab", t.subcommand]);
        assert_eq!(
            args.ok().and_then(|a| a.tab).as_deref(),
            Some(t.subcommand),
            "{}",
            t.subcommand
        );
    }
    assert!(Args::try_parse_from(["ergo-aeron-tools", "--tab", "nowhere"]).is_err());
    // `--stream` opens on the Messages tab, so the two cannot both be given.
    assert!(
        Args::try_parse_from(["ergo-aeron-tools", "--tab", "streams", "--stream", "1"]).is_err()
    );
}

#[test]
fn the_monitor_opens_on_the_named_tab_when_it_is_shown() {
    let mut m = ergo_aeron_tools::Monitor::new(common::BUILT);
    assert_ne!(m.tab(), ergo_aeron_tools::Tab::Streams);
    assert!(m.select_named("streams"));
    assert_eq!(m.tab(), ergo_aeron_tools::Tab::Streams);
    // A tab no driver or archive shows, and a name no tab has, change nothing.
    assert!(!m.select_named("recordings"));
    assert!(!m.select_named("nowhere"));
    assert_eq!(m.tab(), ergo_aeron_tools::Tab::Streams);
    let mut m = ergo_aeron_tools::Monitor::new(common::BUILT)
        .with_archive_tabs(&[ergo_aeron_tools::Tab::Recordings]);
    assert!(m.select_named("recordings"));
    assert_eq!(m.tab(), ergo_aeron_tools::Tab::Recordings);
}

/// What the terminal UI draws in the first `wait` of a run under a terminal
/// (`script` gives the binary one), with `args` after `--aeron-dir`.
#[cfg(all(feature = "tui", unix))]
fn terminal_output(
    dir: &std::path::Path,
    args: &[&str],
    until: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    use std::io::Read as _;
    let bin = std::env::var_os("ERGO_AERON_BIN")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_ergo-aeron-tools").into());
    let mut line = vec![bin.to_string_lossy().into_owned(), "--no-history".into()];
    line.extend(["--aeron-dir".into(), dir.display().to_string()]);
    line.extend(args.iter().map(|a| (*a).to_owned()));
    // The pty starts with no size: give it one, then run the binary in it.
    // macOS drops `DYLD_*` at `script` and `sh`: the shell sets them again.
    line.splice(
        0..0,
        ["DYLD_LIBRARY_PATH", "DYLD_FALLBACK_LIBRARY_PATH"]
            .map(|name| std::env::var(name).unwrap_or_default()),
    );
    let sized = [
        "sh",
        "-c",
        "stty rows 50 cols 200; [ -z \"$1\" ] || export DYLD_LIBRARY_PATH=\"$1\"; \
         [ -z \"$2\" ] || export DYLD_FALLBACK_LIBRARY_PATH=\"$2\"; shift 2; exec \"$@\"",
        "sh",
    ];
    let mut script = std::process::Command::new("script");
    if cfg!(target_os = "macos") {
        script.args(["-q", "/dev/null"]).args(sized).args(&line);
    } else {
        let mut all: Vec<&str> = sized.to_vec();
        all.extend(line.iter().map(String::as_str));
        let quoted: Vec<String> = all
            .iter()
            .map(|a| format!("'{}'", a.replace('\'', "'\\''")))
            .collect();
        script.args(["-qfec", &quoted.join(" "), "/dev/null"]);
    }
    let mut child = script
        .env("TERM", "xterm-256color")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut out = child.stdout.take().ok_or("no stdout")?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0_u8; 4096];
        while let Ok(n) = out.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut seen = Vec::new();
    let end = Instant::now() + Duration::from_secs(8);
    while Instant::now() < end && !String::from_utf8_lossy(&seen).contains(until) {
        if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(100)) {
            seen.extend(chunk);
        }
    }
    child.kill()?;
    child.wait()?;
    Ok(String::from_utf8_lossy(&seen).into_owned())
}

/// The binary on a real driver, under a terminal: `--tab` decides which
/// tab's table is drawn first.
#[cfg(all(feature = "tui", unix))]
#[test]
fn the_binary_opens_on_the_tab_it_was_asked_for() -> TestResult {
    let fx = Fixture::start("tab-binary")?;
    // A header only the Streams table has, and one only the Counters table has.
    let streams = terminal_output(&fx.dir, &["--tab", "streams"], "headroom")?;
    assert!(streams.contains("headroom"), "{streams:?}");
    let counters = terminal_output(&fx.dir, &[], "label")?;
    assert!(counters.contains("label"), "{counters:?}");
    assert!(
        !counters.contains("headroom"),
        "the default tab is not Streams: {counters:?}"
    );
    Ok(())
}

#[test]
fn no_driver_is_exit_status_two_with_a_reason() -> TestResult {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aeron-tools-cli-none");
    std::fs::create_dir_all(&dir)?;
    for sub in ["driver", "health", "snapshot"] {
        let out = run(&[sub, "--aeron-dir", &dir.display().to_string()])?;
        assert_eq!(out.status.code(), Some(2), "{sub}");
        assert_eq!(out.stdout, b"");
        let err = String::from_utf8(out.stderr)?;
        assert!(
            err.starts_with("ergo-aeron-tools: cannot read the Aeron driver at "),
            "{err}"
        );
        // Aeron's own error text spans lines; a diagnostic is one line.
        assert_eq!(err.lines().count(), 1, "{err}");
    }
    Ok(())
}

#[test]
fn a_directory_no_driver_ran_in_is_said_to_be_that() -> TestResult {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cli-wrong-dir");
    std::fs::create_dir_all(&dir)?;
    for dir in [dir.join("missing"), dir] {
        let out = run(&["streams", "--aeron-dir", &dir.display().to_string()])?;
        let err = String::from_utf8(out.stderr)?;
        assert_eq!(out.status.code(), Some(2), "{err}");
        assert!(err.contains("no driver has run in this directory"), "{err}");
        assert!(!err.contains("Timed out"), "{err}");
    }
    Ok(())
}

#[test]
fn a_hostile_directory_name_cannot_move_the_cursor_through_stderr() -> TestResult {
    for dir in ["/tmp/a\nb", "/tmp/\r\u{1b}[2J", "/tmp/\u{9b}c\td"] {
        for sub in ["driver", "health", "snapshot"] {
            let out = run(&[sub, "--aeron-dir", dir])?;
            assert_eq!(out.status.code(), Some(2), "{sub}");
            let err = String::from_utf8(out.stderr)?;
            assert_eq!(err.lines().count(), 1, "{err:?}");
            let line = err.trim_end_matches('\n');
            assert!(!line.chars().any(char::is_control), "{err:?}");
            assert!(line.contains("tmp"), "{err:?}");
        }
    }
    Ok(())
}

#[test]
fn health_has_no_watch_and_says_so() -> TestResult {
    let fx = Fixture::start("cli-health-watch")?;
    let dir = fx.dir.display().to_string();
    let out = run(&["health", "--aeron-dir", &dir, "--watch", "1"])?;
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout, b"");
    let err = String::from_utf8(out.stderr)?;
    assert!(err.contains("health") && err.contains("--watch"), "{err}");
    assert_eq!(err.lines().count(), 1, "{err}");
    Ok(())
}

#[test]
fn health_json_says_which_driver_it_judged() -> TestResult {
    let args = Args::try_parse_from(["tool", "health", "--between", "0", "--format", "json"])?;
    let command = args.command.as_ref().ok_or("no subcommand")?;
    let sample = common::healthy(10_000);
    let mut out = Vec::new();
    let status =
        ergo_aeron_tools::cli::run_with(&args, command, &mut out, false, || Ok(sample.clone()))?;
    assert_eq!(status, 0);
    let health: serde_json::Value = serde_json::from_slice(&out)?;
    assert_eq!(
        health,
        serde_json::json!({
            "verdict": "OK",
            "reasons": [],
            "dir": "/dev/shm/aeron-test",
            "pid": 4121,
            "heartbeat_age_ms": 3,
        })
    );
    Ok(())
}
