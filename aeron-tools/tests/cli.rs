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
use rusteron_client::Handlers;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

fn car_schema() -> String {
    format!("{ROOT}/../sbe/tests/fixtures/schemas/car.xml")
}

/// A driver with an IPC stream holding car messages, kept by a subscriber
/// that never polls. Fields drop in order: publication and subscription,
/// then the client, then the driver.
struct CarStream {
    _p: rusteron_client::AeronPublication,
    _sub: rusteron_client::AeronSubscription,
    aeron: rusteron_client::Aeron,
    _ctx: rusteron_client::AeronContext,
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
    let sub = aeron.add_subscription(
        uri,
        stream,
        Handlers::NONE,
        Handlers::NONE,
        Duration::from_secs(5),
    )?;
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
    let out = common::ergo_aeron()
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
    assert!(err.starts_with("ergo-aeron: "), "{err}");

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
    let out = common::ergo_aeron()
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

#[test]
fn messages_without_follow_prints_a_message_larger_than_one_read() -> TestResult {
    let fx = Fixture::start("cli-big")?;
    let (_ctx, aeron) = fx.client()?;
    let uri = c"aeron:ipc?term-length=33554432";
    let _sub = aeron.add_subscription(
        uri,
        3005,
        Handlers::NONE,
        Handlers::NONE,
        Duration::from_secs(5),
    )?;
    let p = aeron.add_publication(uri, 3005, Duration::from_secs(5))?;
    let big = vec![0x5a_u8; 3 << 20];
    let until = Instant::now() + Duration::from_secs(5);
    while p.offer(&big).is_err() {
        assert!(Instant::now() < until, "offer");
    }
    fx.wait_for(|s| {
        s.counters
            .iter()
            .any(|c| c.type_id == 12 && c.value >= 3 << 20)
    })?;
    let dir = fx.dir.display().to_string();
    let out = run(&[
        "messages",
        "--aeron-dir",
        &dir,
        "--stream",
        "3005",
        "--format",
        "raw",
    ])?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout.len(), 4 + big.len(), "the whole message, once");
    Ok(())
}

#[test]
fn t18_a_follow_into_a_pipe_nobody_reads_never_holds_the_publisher() -> TestResult {
    let fx = Fixture::start("cli-follow")?;
    let (_ctx, aeron) = fx.client()?;
    let uri = c"aeron:ipc?term-length=65536";
    let consumer = aeron.add_subscription(
        uri,
        3004,
        Handlers::NONE,
        Handlers::NONE,
        Duration::from_secs(5),
    )?;
    let p = aeron.add_publication(uri, 3004, Duration::from_secs(5))?;
    fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12))?;
    let dir = fx.dir.display().to_string();
    let mut child = common::ergo_aeron()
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
            consumer.poll_fn(|_, _| {}, 100)?;
        }
        consumer.poll_fn(|_, _| {}, 100)?;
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
    p: rusteron_client::AeronPublication,
    consumer: rusteron_client::AeronSubscription,
    _aeron: rusteron_client::Aeron,
    _ctx: rusteron_client::AeronContext,
    _fx: Fixture,
}

/// The last message [`stalled_follow`] publishes.
const LAST: u16 = 32 * FRAMES_PER_TERM;

/// Publish message `seq`, keeping the publisher's one subscriber drained.
fn offer_seq(
    p: &rusteron_client::AeronPublication,
    consumer: &rusteron_client::AeronSubscription,
    seq: u16,
) -> TestResult {
    let mut msg = [0_u8; 200];
    msg[..2].copy_from_slice(&seq.to_le_bytes());
    let until = Instant::now() + Duration::from_millis(500);
    while p.offer(&msg).is_err() {
        assert!(Instant::now() < until, "the publisher was held");
        consumer.poll_fn(|_, _| {}, 100)?;
    }
    consumer.poll_fn(|_, _| {}, 100)?;
    Ok(())
}

fn stalled_follow(name: &str, stream: i32) -> Result<Stalled, Box<dyn std::error::Error>> {
    let fx = Fixture::start(name)?;
    let (ctx, aeron) = fx.client()?;
    let uri = c"aeron:ipc?term-length=65536";
    let consumer = aeron.add_subscription(
        uri,
        stream,
        Handlers::NONE,
        Handlers::NONE,
        Duration::from_secs(5),
    )?;
    let p = aeron.add_publication(uri, stream, Duration::from_secs(5))?;
    fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12))?;
    offer_seq(&p, &consumer, 0)?;
    let dir = fx.dir.display().to_string();
    let stream = stream.to_string();
    let mut child = common::ergo_aeron()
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
        assert_eq!(status.code(), Some(0), "SIG{sig}: {status:?}");
        let said = std::io::read_to_string(f.child.stderr.take().ok_or("no stderr")?)?;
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

fn run(args: &[&str]) -> Result<std::process::Output, std::io::Error> {
    common::ergo_aeron().args(args).output()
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
        let args = Args::try_parse_from([&["ergo-aeron", t.subcommand], id].concat())?;
        let command = args.command.ok_or("no subcommand")?;
        assert_eq!(command.tab(), Some(t.tab));
    }
    assert!(names.iter().any(|n| n == "health"));
    assert!(names.iter().any(|n| n == "snapshot"));
    // The log inspector and the driver action (phase 3c).
    assert!(names.iter().any(|n| n == "log"));
    Args::try_parse_from(["ergo-aeron", "log", "--file", "x.logbuffer"])?;
    Args::try_parse_from(["ergo-aeron", "driver", "terminate", "--write"])?;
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
    let mut child = common::ergo_aeron()
        .args(["counters", "--aeron-dir", &dir, "--watch", "0.1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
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
    assert_eq!(status.code(), Some(0));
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
fn no_driver_is_exit_status_two_with_a_reason() -> TestResult {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aeron-tools-cli-none");
    std::fs::create_dir_all(&dir)?;
    for sub in ["driver", "health", "snapshot"] {
        let out = run(&[sub, "--aeron-dir", &dir.display().to_string()])?;
        assert_eq!(out.status.code(), Some(2), "{sub}");
        assert_eq!(out.stdout, b"");
        let err = String::from_utf8(out.stderr)?;
        assert!(
            err.starts_with("ergo-aeron: cannot read the Aeron driver at "),
            "{err}"
        );
        // Aeron's own error text spans lines; a diagnostic is one line.
        assert_eq!(err.lines().count(), 1, "{err}");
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
