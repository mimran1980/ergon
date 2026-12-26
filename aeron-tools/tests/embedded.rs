//! T24: embedded mode (spec 8.7). The tool's own driver starts in a fresh
//! directory and removes it on exit, on interrupt and on a failed start; it
//! never takes over another directory, live or not, whatever the environment
//! says; every viewer subscription carries every guard option whatever the
//! typed URI says, and sends no NAK under loss; `fc=min` is refused; a
//! frozen viewer leaves within its bound and rejoins at the live position
//! while the publisher keeps publishing; the driver sleeps when idle.
//!
//! Every directory is a throwaway one under the test scratch.

#![cfg(feature = "cli")]

mod common;

use std::collections::BTreeMap;
use std::ffi::CString;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, Instant};

use common::TestResult;
use common::driver::{Fixture, now_ms};
use ergo_aeron::{
    Aeron, AeronCError, AeronDriverErrorCode, AeronErrorType, AeronPublication, AeronSubscription,
    ChannelStatus, NativeIdleStrategy,
};
use ergo_aeron_tools::embedded::{
    Embedded, EmbeddedError, IDLE_STRATEGY, REJOIN_ATTEMPTS, RESTING_TIMEOUT, Viewer,
    WINDOW_LIMIT_TIMEOUT, retry_later, viewer_channel,
};
use ergo_aeron_tools::{Snapshot, read};

/// A path under the test scratch that does not exist yet.
fn scratch(name: &str) -> PathBuf {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let path = base.join(format!("emb-{name}-{}-{}", std::process::id(), now_ms()));
    assert!(!path.exists(), "{} exists", path.display());
    path
}

/// A UDP port nothing on this host holds right now, from 20000 up to 30000:
/// below every OS's ephemeral range, because the system hands a released
/// ephemeral port to the next socket that asks (Aeron's own senders, the other
/// tests, a second copy of this binary) before the test binds it, which
/// failed a run with "Address already in use". Each process starts at a port
/// picked by its pid and the clock and counts up, never back to one it gave
/// out: a test that lets go of its port for a while (a viewer that left and
/// rejoins) must not see it given to another test of the same process. Two
/// copies of this binary started in the same millisecond can still pick
/// ranges that overlap (seen twice in 200 runs of four copies at once); one
/// `cargo test` runs it once.
fn port() -> Result<u16, std::io::Error> {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    static FIRST: OnceLock<u16> = OnceLock::new();
    const SPAN: u64 = 9_000;
    const RUN: u16 = 200;
    let first = *FIRST.get_or_init(|| {
        let seed =
            u64::from(std::process::id()).wrapping_mul(2_654_435_761) ^ now_ms().unsigned_abs();
        20_000 + u16::try_from(seed % SPAN).unwrap_or(0)
    });
    loop {
        let offset = NEXT.fetch_add(1, Ordering::Relaxed);
        if offset >= RUN {
            return Err(std::io::Error::other("this process used up its ports"));
        }
        let candidate = first + offset;
        if std::net::UdpSocket::bind(("127.0.0.1", candidate)).is_ok() {
            return Ok(candidate);
        }
    }
}

/// The tests' ports stay below every OS's ephemeral range (Linux starts at
/// 32768, macOS and BSD at 49152), where no other socket is handed one, and
/// none is given out twice.
#[test]
fn the_test_ports_are_outside_the_ephemeral_range_and_never_repeat() -> TestResult {
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..50 {
        let p = port()?;
        assert!(p < 32_768, "port {p} is in an ephemeral range");
        assert!(seen.insert(p), "port {p} was given out twice");
    }
    Ok(())
}

/// The parameters of an `aeron:udp?...` URI, in a map (duplicates fail).
fn params(uri: &str) -> BTreeMap<String, String> {
    let (_, query) = uri.split_once('?').unwrap_or((uri, ""));
    let mut map = BTreeMap::new();
    for pair in query.split('|').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        assert!(
            map.insert(k.to_owned(), v.to_owned()).is_none(),
            "{k} twice in {uri}"
        );
    }
    map
}

const fn guard_options() -> [(&'static str, &'static str); 5] {
    [
        ("reliable", "false"),
        ("tether", "false"),
        ("group", "false"),
        ("untethered-window-limit-timeout", WINDOW_LIMIT_TIMEOUT),
        ("untethered-resting-timeout", RESTING_TIMEOUT),
    ]
}

#[test]
fn every_guard_option_is_set_whatever_the_typed_uri_says() -> TestResult {
    let typed = "aeron:udp?endpoint=localhost:4000|control=localhost:4001|reliable=true|tether=true|group=true|gtag=99|untethered-window-limit-timeout=30s|untethered-resting-timeout=60s|rejoin=false|cc=cubic|session-id=5";
    let got = params(&viewer_channel(typed, None)?);
    for (k, v) in guard_options() {
        assert_eq!(got.get(k).map(String::as_str), Some(v), "{k} in {got:?}");
    }
    // Cubic congestion control would send round-trip probes to the publisher.
    assert!(!got.contains_key("cc"), "cc kept: {got:?}");
    assert!(!got.contains_key("gtag"), "gtag kept: {got:?}");
    assert!(
        !got.contains_key("rejoin"),
        "rejoin not left at its default: {got:?}"
    );
    assert_eq!(
        got.get("endpoint").map(String::as_str),
        Some("localhost:4000")
    );
    assert_eq!(
        got.get("control").map(String::as_str),
        Some("localhost:4001")
    );
    assert_eq!(got.get("session-id").map(String::as_str), Some("5"));
    // --session picks one publisher, over the typed one.
    let one = params(&viewer_channel(typed, Some(77))?);
    assert_eq!(one.get("session-id").map(String::as_str), Some("77"));
    // A URI with no parameters gets them all too.
    let bare = params(&viewer_channel("aeron:udp?endpoint=localhost:4000", None)?);
    for (k, v) in guard_options() {
        assert_eq!(bare.get(k).map(String::as_str), Some(v), "{k}");
    }
    Ok(())
}

#[test]
fn a_uri_the_viewer_cannot_guard_is_refused() {
    let refused = [
        ("aeron:udp?endpoint=localhost:4000|fc=min", "fc=min"),
        ("aeron:udp?endpoint=localhost:4000|fc=min,t:5s", "fc=min"),
        ("aeron:udp?endpoint=localhost:4000|fc=MIN,g:1", "fc=min"),
        ("aeron:ipc", "IPC"),
        ("aeron:ipc?term-length=65536", "IPC"),
        ("aeron-spy:aeron:udp?endpoint=localhost:4000", "spy"),
        (
            "aeron:udp?endpoint=localhost:4000|endpoint=localhost:4002",
            "twice",
        ),
        ("aeron:udp?endpoint", "key=value"),
        (
            "aeron:udp?endpoint=local\u{1b}[2Jhost:4000",
            "control character",
        ),
        ("aeron:udp?endpoint=local\0host:4000", "control character"),
        ("udp://localhost:4000", "aeron:udp"),
        ("", "aeron:udp"),
    ];
    for (uri, why) in refused {
        let got = viewer_channel(uri, None);
        assert!(
            got.as_ref().is_err_and(|e| e.contains(why)),
            "{uri:?}: {got:?}"
        );
    }
    // A refusal never prints a control character it was given.
    let e = viewer_channel("aeron:udp?endpoint=a\u{1b}b|fc=min", None).err();
    assert!(e.is_some_and(|e| !e.contains('\u{1b}')));
}

#[test]
fn the_embedded_driver_sleeps_in_shared_mode_on_small_terms_and_cleans_up() -> TestResult {
    let dir = scratch("settings");
    {
        let e = Embedded::start(&dir)?;
        let s = e.settings();
        assert_eq!(s.threading_mode, "SHARED");
        assert_eq!(s.idle_strategy, Some(IDLE_STRATEGY));
        assert_eq!(
            s.idle_strategy,
            Some(NativeIdleStrategy::Sleeping(Duration::from_millis(1)))
        );
        assert_eq!(s.term_length, 64 * 1024);
        assert_eq!(s.ipc_term_length, 64 * 1024);
        assert!(s.sparse);
        let snapshot = read(e.dir(), now_ms())?;
        assert_eq!(snapshot.driver.pid, i64::from(std::process::id()));
        assert!(dir.join("cnc.dat").exists());
    }
    assert!(!dir.exists(), "{} left behind", dir.display());
    Ok(())
}

#[test]
fn a_fresh_directory_is_named_not_made() -> TestResult {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let fresh = ergo_aeron_tools::embedded::fresh_dir(Some(&base))?;
    assert_eq!(fresh.parent(), Some(base.as_path()));
    let name = fresh.file_name().and_then(|n| n.to_str()).unwrap_or("");
    assert!(
        name.starts_with(&format!("ergo-aeron-embedded-{}-", std::process::id())),
        "{name}"
    );
    assert!(!fresh.exists());
    Ok(())
}

/// The names under `dir`, sorted, recursively.
fn listing(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            out.push(p.strip_prefix(dir).unwrap_or(&p).display().to_string());
            if p.is_dir() {
                todo.push(p);
            }
        }
    }
    out.sort();
    out
}

#[test]
fn it_never_starts_on_a_directory_that_exists() -> TestResult {
    // An empty directory someone else made: refused and left as it is.
    let empty = scratch("existing");
    std::fs::create_dir_all(&empty)?;
    std::fs::write(empty.join("keep.txt"), "not yours")?;
    let got = Embedded::start(&empty);
    assert!(
        matches!(got, Err(EmbeddedError::Exists { live: false, .. })),
        "{got:?}"
    );
    assert_eq!(
        std::fs::read_to_string(empty.join("keep.txt"))?,
        "not yours"
    );
    // A live driver's directory: refused, said so, and the driver untouched.
    let fx = Fixture::start("emb-live")?;
    let before = read(&fx.dir, now_ms())?;
    let files = listing(&fx.dir);
    let got = Embedded::start(&fx.dir);
    assert!(
        matches!(got, Err(EmbeddedError::Exists { live: true, .. })),
        "{got:?}"
    );
    let after = read(&fx.dir, now_ms())?;
    assert_eq!(after.driver.start_ms, before.driver.start_ms);
    assert_eq!(listing(&fx.dir), files);
    std::fs::remove_dir_all(&empty)?;
    Ok(())
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[test]
fn the_binary_removes_its_directory_on_exit_and_names_it() -> TestResult {
    let dir = scratch("exit");
    let d = dir.display().to_string();
    let out = common::ergo_aeron_tools()
        .args([
            "--embedded",
            "--embedded-dir",
            &d,
            "driver",
            "--format",
            "json",
        ])
        .output()?;
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    let shown: serde_json::Value = serde_json::from_str(stdout.trim())?;
    assert_eq!(
        shown["driver"]["dir"].as_str(),
        Some(d.as_str()),
        "{stdout}"
    );
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains("embedded driver") && stderr.contains(&d),
        "{stderr}"
    );
    assert!(stderr.contains("EMBEDDED: embedded driver"), "{stderr}");
    assert!(!dir.exists(), "{d} left behind");
    Ok(())
}

#[test]
fn a_failed_start_removes_its_directory() -> TestResult {
    let dir = scratch("failed");
    let d = dir.display().to_string();
    // Accepted by the context, refused by the driver after it made the files.
    let out = common::ergo_aeron_tools()
        .env("AERON_PUBLICATION_UNBLOCK_TIMEOUT", "1000")
        .args(["--embedded", "--embedded-dir", &d, "driver"])
        .output()?;
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    let stderr = text(&out.stderr);
    assert!(stderr.contains("embedded driver"), "{stderr}");
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(!dir.exists(), "{d} left behind");
    Ok(())
}

#[test]
fn the_environment_cannot_aim_it_at_a_live_driver() -> TestResult {
    let fx = Fixture::start("emb-env")?;
    let (_ctx, aeron) = fx.client()?;
    let _p = aeron.add_publication(c"aeron:ipc?term-length=65536", 3201, Duration::from_secs(5))?;
    let before = fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12))?;
    let files = listing(&fx.dir);
    let dir = scratch("env");
    let d = dir.display().to_string();
    let out = common::ergo_aeron_tools()
        .env("AERON_DIR", &fx.dir)
        .env("AERON_DIR_DELETE_ON_START", "true")
        .env("AERON_DIR_DELETE_ON_SHUTDOWN", "true")
        .args([
            "--embedded",
            "--embedded-dir",
            &d,
            "driver",
            "--format",
            "json",
        ])
        .output()?;
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let shown: serde_json::Value = serde_json::from_str(text(&out.stdout).trim())?;
    assert_eq!(shown["driver"]["dir"].as_str(), Some(d.as_str()));
    let after = read(&fx.dir, now_ms())?;
    assert_eq!(after.driver.start_ms, before.driver.start_ms);
    assert_eq!(listing(&fx.dir), files);
    assert!(!dir.exists());
    // Pointed at the live directory itself: refused, nothing touched.
    let fd = fx.dir.display().to_string();
    let out = common::ergo_aeron_tools()
        .args(["--embedded", "--embedded-dir", &fd, "driver"])
        .output()?;
    assert_eq!(out.status.code(), Some(2));
    assert!(
        text(&out.stderr).contains("live driver"),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(listing(&fx.dir), files);
    assert_eq!(
        read(&fx.dir, now_ms())?.driver.start_ms,
        before.driver.start_ms
    );
    Ok(())
}

#[test]
fn fc_min_ipc_and_a_channel_without_embedded_are_refused_before_any_driver() -> TestResult {
    let cases: [(&[&str], &str); 3] = [
        (
            &[
                "--embedded",
                "messages",
                "--channel",
                "aeron:udp?endpoint=localhost:4000|fc=min",
                "--stream",
                "1",
            ],
            "fc=min",
        ),
        (
            &[
                "--embedded",
                "messages",
                "--channel",
                "aeron:ipc",
                "--stream",
                "1",
            ],
            "IPC",
        ),
        (
            &[
                "messages",
                "--channel",
                "aeron:udp?endpoint=localhost:4000",
                "--stream",
                "1",
            ],
            "--embedded",
        ),
    ];
    for (args, why) in cases {
        let dir = scratch("refused");
        let d = dir.display().to_string();
        let mut all = vec!["--embedded-dir", d.as_str()];
        all.extend_from_slice(args);
        let out = common::ergo_aeron_tools().args(&all).output()?;
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(
            text(&out.stderr).contains(why),
            "{args:?}: {}",
            text(&out.stderr)
        );
        assert!(!dir.exists(), "{args:?} made {d}");
    }
    // With no live driver, attached mode names the flag that starts one.
    let none = scratch("none").display().to_string();
    let out = common::ergo_aeron_tools()
        .args(["--aeron-dir", &none, "counters"])
        .output()?;
    assert_eq!(out.status.code(), Some(2));
    assert!(
        text(&out.stderr).contains("--embedded"),
        "{}",
        text(&out.stderr)
    );
    Ok(())
}

/// Wait up to five seconds for `ok` on a read of `dir`.
fn wait_read(
    dir: &Path,
    ok: impl Fn(&Snapshot) -> bool,
) -> Result<Snapshot, Box<dyn std::error::Error>> {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(s) = read(dir, now_ms())
            && ok(&s)
        {
            return Ok(s);
        }
        if Instant::now() >= until {
            return Err(format!("{}: condition not met in 5 s", dir.display()).into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// CPU seconds `pid` has used, from `ps` (macOS `M:SS.ss`, Linux `[DD-]HH:MM:SS`).
fn cpu_seconds(pid: u32) -> Result<f64, Box<dyn std::error::Error>> {
    let out = std::process::Command::new("ps")
        .args(["-o", "time=", "-p", &pid.to_string()])
        .output()?;
    let t = text(&out.stdout);
    let t = t.trim();
    let (days, rest): (f64, &str) = t
        .split_once('-')
        .map_or((0.0, t), |(d, r)| (d.parse().unwrap_or(0.0), r));
    let secs = rest.split(':').try_fold(0.0_f64, |acc, part| {
        part.parse::<f64>().map(|v| acc.mul_add(60.0, v))
    })?;
    Ok(days.mul_add(86_400.0, secs))
}

/// A spawned binary that is interrupted, then killed, if the test ends
/// before it does: a failed assertion never leaves a driver running.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = signal(&self.0, "INT");
            std::thread::sleep(Duration::from_millis(500));
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn signal(child: &Child, name: &str) -> TestResult {
    let status = std::process::Command::new("kill")
        .args([format!("-{name}"), child.id().to_string()])
        .status()?;
    assert!(status.success());
    Ok(())
}

fn wait_exit(child: &mut Child) -> Result<std::process::ExitStatus, Box<dyn std::error::Error>> {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(s) = child.try_wait()? {
            return Ok(s);
        }
        if Instant::now() >= until {
            child.kill()?;
            return Err("did not exit within 10 s".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn an_interrupt_removes_its_directory_and_the_idle_driver_never_spins() -> TestResult {
    for sig in ["INT", "TERM", "HUP"] {
        let dir = scratch(&format!("signal-{sig}"));
        let d = dir.display().to_string();
        let channel = format!("aeron:udp?endpoint=localhost:{}", port()?);
        let mut child = Running(
            common::ergo_aeron_tools()
                .args([
                    "--embedded",
                    "--embedded-dir",
                    &d,
                    "messages",
                    "--channel",
                    &channel,
                    "--stream",
                    "3203",
                    "--follow",
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        );
        // Subscribed: its receive channel's status counter (type 7) is there.
        wait_read(&dir, |s| s.counters.iter().any(|c| c.type_id == 7))?;
        let start = cpu_seconds(child.0.id())?;
        std::thread::sleep(Duration::from_secs(3));
        let used = cpu_seconds(child.0.id())? - start;
        assert!(used < 1.0, "SIG{sig}: {used} CPU seconds in 3 s idle");
        signal(&child.0, sig)?;
        let status = wait_exit(&mut child.0)?;
        assert!(
            status.code().is_some(),
            "SIG{sig}: killed, not stopped: {status:?}"
        );
        assert!(!dir.exists(), "SIG{sig}: {d} left behind");
    }
    Ok(())
}

/// A message whose first eight bytes are its sequence number.
fn message(seq: u64, len: usize) -> Vec<u8> {
    let mut m = seq.to_le_bytes().to_vec();
    m.resize(len.max(8), 0x5a);
    m
}

fn seq_of(bytes: &[u8]) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(..8)?.try_into().ok()?))
}

fn subscribe(
    aeron: &ergo_aeron::Aeron,
    uri: &str,
    stream: i32,
) -> Result<AeronSubscription, Box<dyn std::error::Error>> {
    Ok(aeron.add_subscription(&CString::new(uri)?, stream, Duration::from_secs(5))?)
}

/// Offer within `within`, polling `fast` between tries; how long it took,
/// or `None` if the publisher stayed back-pressured that long.
fn offer(
    p: &AeronPublication,
    bytes: &[u8],
    fast: &AeronSubscription,
    within: Duration,
) -> Result<Option<Duration>, Box<dyn std::error::Error>> {
    let t = Instant::now();
    loop {
        fast.poll_fragments(|_, _| {}, 100)?;
        match p.offer(bytes) {
            Ok(_) => return Ok(Some(t.elapsed())),
            Err(e) if e.is_retryable() && t.elapsed() < within => {}
            Err(e) if e.is_retryable() => return Ok(None),
            Err(e) => return Err(format!("offer: {e:?}").into()),
        }
    }
}

/// A publisher on a multi-destination channel (default flow control, 64 KiB
/// terms) with one fast receiver on its own driver.
struct Feed {
    publication: AeronPublication,
    fast: AeronSubscription,
    control: u16,
    _aeron: ergo_aeron::Aeron,
    _ctx: ergo_aeron::AeronContext,
    fx: Fixture,
}

fn feed(name: &str, stream: i32) -> Result<Feed, Box<dyn std::error::Error>> {
    feed_with(name, stream, 64 * 1024)
}

/// [`feed`] with terms of `term` bytes.
fn feed_with(name: &str, stream: i32, term: usize) -> Result<Feed, Box<dyn std::error::Error>> {
    feed_on(name, stream, term, "", "")
}

/// [`feed_with`] with `publisher` and `receiver` added to the publication's
/// and the fast receiver's URI (each empty, or starting with `|`).
fn feed_on(
    name: &str,
    stream: i32,
    term: usize,
    publisher: &str,
    receiver: &str,
) -> Result<Feed, Box<dyn std::error::Error>> {
    let fx = Fixture::start(name)?;
    let (ctx, aeron) = fx.client()?;
    let control = port()?;
    let publication = aeron.add_publication(
        &CString::new(format!(
            "aeron:udp?control=localhost:{control}|control-mode=dynamic|term-length={term}{publisher}"
        ))?,
        stream,
        Duration::from_secs(5),
    )?;
    let fast = subscribe(
        &aeron,
        &format!(
            "aeron:udp?endpoint=localhost:{}|control=localhost:{control}{receiver}",
            port()?
        ),
        stream,
    )?;
    Ok(Feed {
        publication,
        fast,
        control,
        _aeron: aeron,
        _ctx: ctx,
        fx,
    })
}

#[test]
fn a_frozen_viewer_leaves_within_its_bound_and_rejoins_live_while_the_publisher_keeps_going()
-> TestResult {
    let f = feed("emb-freeze", 3301)?;
    let e = Embedded::start(&scratch("freeze"))?;
    let typed = format!(
        "aeron:udp?endpoint=localhost:{}|control=localhost:{}",
        port()?,
        f.control
    );
    let mut viewer = Viewer::open(e.dir(), &typed, 3301, None)?;
    // Joined: the viewer reads what is published.
    let mut seq = 0_u64;
    let until = Instant::now() + Duration::from_secs(10);
    let mut seen = false;
    while !seen && Instant::now() < until {
        offer(
            &f.publication,
            &message(seq, 512),
            &f.fast,
            Duration::from_secs(1),
        )?;
        seq += 1;
        seen = !viewer.poll(1 << 20)?.messages.is_empty();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(seen, "the viewer never joined");
    // Frozen: four term windows published, never held back for long.
    let frozen_from = seq;
    let mut slowest = Duration::ZERO;
    for _ in 0..256 {
        let took = offer(
            &f.publication,
            &message(seq, 1024),
            &f.fast,
            Duration::from_secs(1),
        )?
        .ok_or("the frozen viewer held the publisher for 1 s")?;
        slowest = slowest.max(took);
        seq += 1;
    }
    let frozen_to = seq;
    // Frozen longer than the viewer's lag check period (10 ms). Its driver
    // drops nobody (the viewer is the only subscriber of its image): the
    // leave below is the viewer's own, and the only guard there is. Its
    // receiver has taken what it will (three quarters of its 32 KiB window
    // at least) before the thaw.
    wait_for_lag(e.dir(), 3301, 24 * 1024)?;
    std::thread::sleep(Duration::from_millis(50));
    // Thawed: its receiver is at the edge of its window (32 KiB on these
    // terms), where it drops frames and the stream would not resume, so the first poll leaves at once, reading none of the backlog,
    // without waiting for three checks.
    let thawed = viewer.poll(1 << 20)?;
    assert!(
        thawed.left.iter().any(|why| why.contains("behind")),
        "did not leave: {:?} ({} messages read)",
        thawed.left,
        thawed.messages.len()
    );
    assert!(thawed.messages.is_empty(), "read the backlog first");
    // Rejoined at the live position: new messages, none of the backlog.
    let mut after = Vec::new();
    let until = Instant::now() + Duration::from_secs(10);
    while after.len() < 20 && Instant::now() < until {
        offer(
            &f.publication,
            &message(seq, 512),
            &f.fast,
            Duration::from_secs(1),
        )?;
        seq += 1;
        let b = viewer.poll(1 << 20)?;
        assert!(b.left.is_empty(), "left again: {:?}", b.left);
        after.extend(b.messages.iter().filter_map(|m| seq_of(&m.bytes)));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(after.len() >= 20, "did not rejoin: {after:?}");
    assert!(
        after.iter().all(|s| *s >= frozen_to),
        "backlog {frozen_from}..{frozen_to} read after rejoining: {after:?}"
    );
    // The feed's own clients close before its driver (field order); a driver
    // dropped first makes a client's default error handler exit the process.
    drop(viewer);
    Ok(())
}

/// Every join holds a publisher that waits for this receiver until the
/// viewer leaves again, so one that keeps leaving waits longer each time.
#[test]
fn a_viewer_that_leaves_again_waits_longer_before_it_rejoins() -> TestResult {
    let f = feed("emb-backoff", 3316)?;
    let e = Embedded::start(&scratch("backoff"))?;
    let typed = format!(
        "aeron:udp?endpoint=localhost:{}|control=localhost:{}",
        port()?,
        f.control
    );
    let mut viewer = Viewer::open(e.dir(), &typed, 3316, None)?;
    let mut said = Vec::new();
    for _ in 0..2 {
        let mut seq = join(&f, &mut viewer)?;
        burst(&f, &mut seq, 64, 1024)?;
        wait_for_lag(e.dir(), 3316, 24 * 1024)?;
        std::thread::sleep(Duration::from_millis(50));
        said.extend(viewer.poll(1 << 20)?.left);
    }
    assert!(
        said.len() == 2 && said[0].ends_with(" in 1 s") && said[1].ends_with(" in 2 s"),
        "{said:?}"
    );
    let left = Instant::now();
    join(&f, &mut viewer)?;
    assert!(
        left.elapsed() >= Duration::from_millis(1800),
        "rejoined after {:?}",
        left.elapsed()
    );
    drop(viewer);
    Ok(())
}

/// What the screen and the command line call the stream says what joining it
/// can do to its publisher.
#[test]
fn the_receivers_name_says_it_can_slow_a_publisher() {
    let feed = ergo_aeron_tools::tap::Feed::viewer(
        std::path::Path::new("/nonexistent"),
        "aeron:udp?endpoint=localhost:1",
        1,
        None,
    );
    assert!(
        feed.label().contains("can slow a publisher"),
        "{}",
        feed.label()
    );
}

/// The driver's refusal `code`, as the client reports it.
fn refused(code: AeronDriverErrorCode) -> AeronCError {
    AeronErrorType::Native(-code.code()).into()
}

/// A viewer whose driver is still closing the endpoint it left (seen once
/// under load on the rejoin), or whose command buffer is full, tries again
/// instead of failing.
#[test]
fn a_driver_still_closing_the_endpoint_is_a_retry_not_a_failure() {
    assert!(retry_later(&refused(
        AeronDriverErrorCode::ResourceTemporarilyUnavailable
    )));
    assert!(retry_later(&AeronErrorType::ClientErrorBufferFull.into()));
    assert!(retry_later(
        &AeronErrorType::ClientErrorDriverBufferFull.into()
    ));
    assert!(!retry_later(&refused(AeronDriverErrorCode::InvalidChannel)));
    assert!(!retry_later(&AeronErrorType::TimedOut.into()));
}

/// `n` refusals to retry; the one at the limit is another kind, so an error
/// shows which refusal it came from.
fn retries(n: u32) -> Vec<AeronCError> {
    (1..=n)
        .map(|i| {
            if i == REJOIN_ATTEMPTS {
                AeronErrorType::ClientErrorDriverBufferFull.into()
            } else {
                refused(AeronDriverErrorCode::ResourceTemporarilyUnavailable)
            }
        })
        .collect()
}

/// Leave `viewer`'s stream, make the next joins fail with `reasons`, and poll
/// until it has joined again, a poll fails, or 10 s have passed. How long it
/// took, or the error that poll returned.
fn rejoin(viewer: &mut Viewer, reasons: Vec<AeronCError>) -> Result<Duration, String> {
    viewer.rejoin_failing(reasons).map_err(|e| e.to_string())?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        viewer.poll(1 << 20).map_err(|e| e.to_string())?;
        if viewer.joined() {
            return Ok(start.elapsed());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err("still not joined after 10 s".into())
}

/// A join the driver keeps asking to retry is tried again a bounded number
/// of times, then fails loudly with the driver's own words; a refusal that is
/// not "retry" fails at once; a join that works starts the count again.
#[test]
fn a_rejoin_the_driver_keeps_asking_to_retry_is_bounded_and_loud() -> TestResult {
    let e = Embedded::start(&scratch("retry"))?;
    let typed = format!("aeron:udp?endpoint=localhost:{}", port()?);
    let mut viewer = Viewer::open(e.dir(), &typed, 3310, None)?;
    // One refusal short of the limit: the last try works.
    let took = rejoin(&mut viewer, retries(REJOIN_ATTEMPTS - 1))?;
    assert!(viewer.joined());
    assert!(
        took >= Duration::from_millis(100),
        "no wait between tries: {took:?}"
    );
    // A join works, so the count starts again: the same run joins a second time.
    rejoin(&mut viewer, retries(REJOIN_ATTEMPTS - 1))?;
    // At the limit: the poll fails, names the last refusal, and the viewer
    // is not joined.
    let err = rejoin(&mut viewer, retries(REJOIN_ATTEMPTS + 5))
        .err()
        .ok_or("a join the driver never accepts did not fail")?;
    let last = AeronCError::from(AeronErrorType::ClientErrorDriverBufferFull).to_string();
    assert!(
        err.contains(&last),
        "the error does not carry the last refusal ({last}): {err}"
    );
    assert!(!viewer.joined());
    // A refusal that is not "retry" fails on the first try, with no wait.
    let started = Instant::now();
    let invalid = refused(AeronDriverErrorCode::InvalidChannel);
    let said = invalid.to_string();
    let err = rejoin(&mut viewer, vec![invalid])
        .err()
        .ok_or("a refusal that is not retry did not fail")?;
    assert!(err.contains(&said), "{err}");
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "waited: {:?}",
        started.elapsed()
    );
    drop(viewer);
    drop(e);
    Ok(())
}

/// Join `viewer` to the stream the publisher on `f` feeds: publish until it
/// reads a message, or fail after 10 s. Returns the next sequence number.
fn join(f: &Feed, viewer: &mut Viewer) -> Result<u64, Box<dyn std::error::Error>> {
    let mut seq = 0_u64;
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until {
        offer(
            &f.publication,
            &message(seq, 512),
            &f.fast,
            Duration::from_secs(1),
        )?;
        seq += 1;
        if !viewer.poll(1 << 20)?.messages.is_empty() {
            return Ok(seq);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    Err("the viewer never joined".into())
}

/// The self-leave bound is half the receiver window, and the window is the
/// driver's 128 KiB capped at half the term: on 1 MiB terms that is 64 KiB,
/// well under a quarter of the term (256 KiB), which was the bound before.
#[test]
fn a_viewer_behind_by_more_than_half_the_receiver_window_leaves() -> TestResult {
    let f = feed_with("emb-window", 3305, 1024 * 1024)?;
    let e = Embedded::start(&scratch("window"))?;
    let typed = format!(
        "aeron:udp?endpoint=localhost:{}|control=localhost:{}",
        port()?,
        f.control
    );
    let mut viewer = Viewer::open(e.dir(), &typed, 3305, None)?;
    let first = join(&f, &mut viewer)?;
    // A viewer that finds itself 80 frames of 1056 bytes (84 KiB) behind at
    // each check: past the bound (64 KiB) and short of three quarters of the
    // window (96 KiB), where it would leave on one check. It leaves on the
    // third check in a row, not the first or second.
    let mut seq = first;
    let mut left_at = None;
    for round in 1..=6 {
        burst(&f, &mut seq, 80, 1024)?;
        wait_for_lag(e.dir(), 3305, 80 * FRAME_1K)?;
        std::thread::sleep(Duration::from_millis(50));
        let polled = viewer.poll(1 << 20)?;
        if !polled.left.is_empty() {
            let said = polled.left.join("; ");
            assert!(
                said.contains("half the receiver window of 131072")
                    && said.contains("more than 65536"),
                "left, but not at half the window: {said:?}"
            );
            left_at = Some(round);
            break;
        }
    }
    assert_eq!(left_at, Some(3), "round of the first leave");
    drop(viewer);
    Ok(())
}

/// Publish `n` messages of `len` bytes, none held for long.
fn burst(f: &Feed, seq: &mut u64, n: u32, len: usize) -> Result<(), Box<dyn std::error::Error>> {
    for _ in 0..n {
        offer(
            &f.publication,
            &message(*seq, len),
            &f.fast,
            Duration::from_secs(1),
        )?
        .ok_or("the viewer held the publisher for 1 s")?;
        *seq += 1;
    }
    Ok(())
}

/// Poll both receivers until the publisher may send `bytes` more. Under
/// `fc=min` its sender limit (counter type 9) is the slower receiver's last
/// status message plus its window, so the viewer's receiver accepts at least
/// that far. `fc=min` alone is not enough: the sender counts only the header
/// of a term-end padding frame against the limit, the receiver all of it.
fn wait_for_send_window(f: &Feed, viewer: &mut Viewer, stream: i32, bytes: i64) -> TestResult {
    let end = f.publication.position() + bytes;
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        f.fast.poll_fragments(|_, _| {}, 100)?;
        let b = viewer.poll(1 << 20)?;
        assert!(b.left.is_empty(), "left between bursts: {:?}", b.left);
        let s = read(&f.fx.dir, now_ms())?;
        let limit = s
            .counters
            .iter()
            .find(|c| c.type_id == 9 && c.stream.as_ref().is_some_and(|k| k.stream_id == stream));
        if limit.is_some_and(|c| c.value >= end) {
            return Ok(());
        }
        let seen = limit.map(|c| c.value);
        if Instant::now() >= until {
            return Err(format!("sender limit {seen:?}, not {end}, after 10 s").into());
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// On 64 KiB terms the bound is 16 KiB. A viewer that a busy machine kept
/// off the CPU for a moment finds itself past it, catches up on its next
/// reads, and stays: only a lag that is still there on three checks in a row
/// makes it leave. Each round is 20 frames (21 KiB) behind, found by one
/// check, then a quiet check; it never leaves in any of them.
#[test]
fn a_short_lag_on_a_small_term_is_caught_up_not_left() -> TestResult {
    // `fc=min`: the viewer paces the publisher too. Paced by the fast receiver
    // alone, a burst sent before the viewer's status message for its last
    // read goes out overruns its receive window, and it leaves for that drop.
    let f = feed_on("emb-short-lag", 3307, 64 * 1024, "|fc=min", "")?;
    let e = Embedded::start(&scratch("short-lag"))?;
    let typed = format!(
        "aeron:udp?endpoint=localhost:{}|control=localhost:{}",
        port()?,
        f.control
    );
    let mut viewer = Viewer::open(e.dir(), &typed, 3307, None)?;
    let mut seq = join(&f, &mut viewer)?;
    for round in 1..=5 {
        // Room for the burst and the padding a term end may add to it.
        wait_for_send_window(&f, &mut viewer, 3307, 21 * FRAME_1K)?;
        // Past the bound by the time of the first check of the round.
        burst(&f, &mut seq, 20, 1024)?;
        // The burst has reached the viewer's driver (a busy host can take
        // longer than any fixed sleep), and a lag check is due.
        wait_for_lag(e.dir(), 3307, 20 * FRAME_1K)?;
        std::thread::sleep(Duration::from_millis(15));
        let lagging = viewer.poll(1 << 20)?;
        assert!(
            lagging.left.is_empty(),
            "round {round}: left on the first check past the bound: {:?}",
            lagging.left
        );
        assert!(
            lagging.messages.len() >= 15,
            "round {round}: the backlog was not read: {}",
            lagging.messages.len()
        );
        // The next check finds it caught up, which ends the streak.
        std::thread::sleep(Duration::from_millis(15));
        let quiet = viewer.poll(1 << 20)?;
        assert!(quiet.left.is_empty(), "round {round}: {:?}", quiet.left);
    }
    Ok(())
}

/// A publisher whose next message does not fit what is left of its term
/// writes a padding frame over that space and the message in the next term. A
/// viewer that has read everything before the padding then finds only the
/// padding in the first read of the backlog, which holds no message: its poll
/// must go on to the term after it, not return an empty batch with 20 messages
/// waiting (seen on a busy host, where the join took longer, so the burst
/// landed with the viewer exactly there).
#[test]
fn f03_short_messages_charge_frame_and_batch_storage() -> TestResult {
    let f = feed("emb-poll-budget", 3341)?;
    let e = Embedded::start(&scratch("poll-budget"))?;
    let typed = format!(
        "aeron:udp?endpoint=localhost:{}|control=localhost:{}",
        port()?,
        f.control
    );
    let mut viewer = Viewer::open(e.dir(), &typed, 3341, None)?;
    join(&f, &mut viewer)?;
    for _ in 0..16 {
        offer(&f.publication, &[7], &f.fast, Duration::from_secs(1))?.ok_or("held")?;
    }
    wait_for_lag(e.dir(), 3341, 16 * 64)?;
    let batch = viewer.poll(128)?;
    assert!(
        (1..=2).contains(&batch.messages.len()),
        "{} messages",
        batch.messages.len()
    );
    Ok(())
}

#[test]
fn a_padding_frame_ahead_of_the_backlog_does_not_end_the_poll() -> TestResult {
    const TERM: i64 = 64 * 1024;
    let f = feed("emb-padding", 3340)?;
    let e = Embedded::start(&scratch("padding"))?;
    let typed = format!(
        "aeron:udp?endpoint=localhost:{}|control=localhost:{}",
        port()?,
        f.control
    );
    let mut viewer = Viewer::open(e.dir(), &typed, 3340, None)?;
    let mut seq = join(&f, &mut viewer)?;
    // Fill the term, leaving less of it than one 1056-byte frame.
    // The viewer reads each frame before the next goes out, so it stands
    // where the padding will be and its receiver's window never fills.
    loop {
        let left = TERM - f.publication.position() % TERM;
        let len = if left >= 2 * FRAME_1K {
            1024
        } else {
            usize::try_from(left - 544 - 32)?
        };
        offer(
            &f.publication,
            &message(seq, len),
            &f.fast,
            Duration::from_secs(1),
        )?
        .ok_or("held")?;
        seq += 1;
        let end = f.publication.position();
        let until = Instant::now() + Duration::from_secs(10);
        while !viewer_at(&read(e.dir(), now_ms())?, 3340, end) {
            assert!(Instant::now() < until, "the viewer never reached {end}");
            let b = viewer.poll(1 << 20)?;
            assert!(b.left.is_empty(), "left while filling: {:?}", b.left);
            std::thread::sleep(Duration::from_millis(1));
        }
        if left < 2 * FRAME_1K {
            break;
        }
    }
    let left = TERM - f.publication.position() % TERM;
    assert!(
        (1..FRAME_1K).contains(&left),
        "{left} bytes of the term left"
    );
    burst(&f, &mut seq, 20, 1024)?;
    wait_for_lag(e.dir(), 3340, 20 * FRAME_1K)?;
    std::thread::sleep(Duration::from_millis(15));
    let polled = viewer.poll(1 << 20)?;
    assert!(polled.left.is_empty(), "left: {:?}", polled.left);
    assert_eq!(polled.messages.len(), 20, "the backlog was not read");
    Ok(())
}

/// A receiver takes frames only up to its last status message plus half the
/// term; past that every frame is dropped and the stream stays silent until
/// the image times out (10 s). A viewer that is off the CPU for less than a
/// check period while the publisher gets ahead then drains what the receiver
/// took in one poll, and every later check reads a lag of 0. It must still
/// leave. The pause is exact: no check runs between the poll before the burst
/// and the poll after it.
#[test]
fn a_short_pause_between_two_checks_cannot_hide_a_stream_the_driver_stopped_taking() -> TestResult {
    let f = feed("emb-overrun", 3322)?;
    let e = Embedded::start(&scratch("overrun"))?;
    let typed = format!(
        "aeron:udp?endpoint=localhost:{}|control=localhost:{}",
        port()?,
        f.control
    );
    let mut viewer = Viewer::open(e.dir(), &typed, 3322, None)?;
    let mut seq = join(&f, &mut viewer)?;
    // The last check saw nothing; no other runs until the test says so.
    viewer.check_every(Duration::from_secs(3600));
    // 96 KiB with the viewer not polling: three times the 32 KiB past its
    // last status message that its receiver will take.
    burst(&f, &mut seq, 96, 1024)?;
    // Let the receiver take what it will: no check runs meanwhile.
    std::thread::sleep(Duration::from_millis(50));
    let drained = viewer.poll(1 << 20)?;
    assert!(
        drained.left.is_empty(),
        "left without a check: {:?}",
        drained.left
    );
    assert!(
        !drained.messages.is_empty(),
        "the poll read nothing of what the receiver took"
    );
    // Checks are back, 10 ms apart, and the stream goes on. The viewer says
    // it left within two seconds, not after the image's 10 s timeout.
    viewer.check_every(Duration::from_millis(10));
    let mut said = Vec::new();
    let until = Instant::now() + Duration::from_secs(2);
    while said.is_empty() && Instant::now() < until {
        offer(
            &f.publication,
            &message(seq, 512),
            &f.fast,
            Duration::from_secs(1),
        )?;
        seq += 1;
        said.extend(viewer.poll(1 << 20)?.left);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        said.iter()
            .any(|why| why.contains("beyond its receiver window")),
        "no leave in 2 s while its driver dropped every frame: {said:?}"
    );
    // And it is back at the live position afterwards.
    let from = seq;
    let mut after = Vec::new();
    let until = Instant::now() + Duration::from_secs(10);
    while after.len() < 10 && Instant::now() < until {
        offer(
            &f.publication,
            &message(seq, 512),
            &f.fast,
            Duration::from_secs(1),
        )?;
        seq += 1;
        let b = viewer.poll(1 << 20)?;
        // Frames the old image went on dropping while the viewer rested are
        // not the new subscription's: no second leave.
        assert!(b.left.is_empty(), "left again: {:?}", b.left);
        after.extend(b.messages.iter().filter_map(|m| seq_of(&m.bytes)));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(after.len() >= 10, "did not rejoin: {after:?}");
    assert!(after.iter().all(|s| *s >= from), "{after:?}");
    Ok(())
}

/// The count of dropped frames is one counter for the whole driver, so a
/// second viewer on the same driver could leave for the first one's drops
/// (and the first for the second's). One viewer per embedded driver: the
/// second is refused, with a clear error, and the first is not disturbed; a
/// viewer that has been dropped makes room for the next.
#[test]
fn a_second_viewer_on_one_embedded_driver_is_refused_until_the_first_is_dropped() -> TestResult {
    let e = Embedded::start(&scratch("one-viewer"))?;
    let typed = format!("aeron:udp?endpoint=localhost:{}", port()?);
    let first = Viewer::open(e.dir(), &typed, 3327, None)?;
    let other = format!("aeron:udp?endpoint=localhost:{}", port()?);
    let refused = Viewer::open(e.dir(), &other, 3328, None).err();
    let said = refused.map(|why| why.to_string()).unwrap_or_default();
    assert!(
        said.contains("already") && said.contains("one viewer"),
        "second viewer not refused: {said:?}"
    );
    assert!(first.joined());
    drop(first);
    let again = Viewer::open(e.dir(), &other, 3328, None)?;
    assert!(again.joined());
    Ok(())
}

/// The refusal is about the driver, not the spelling of its directory: a
/// path with `..` in it, a relative path, a symlink to it and its canonical
/// form (on macOS the scratch under `/var` is `/private/var`) all name the
/// same driver. A failed open does not keep the claim.
#[cfg(unix)]
#[test]
fn a_second_viewer_is_refused_whatever_way_the_driver_directory_is_spelled() -> TestResult {
    let e = Embedded::start(&scratch("one-viewer-alias"))?;
    let dir = e.dir().to_path_buf();
    let name = dir.file_name().ok_or("no name")?.to_owned();
    let parent = dir.parent().ok_or("no parent")?.to_path_buf();
    let link = parent.join(format!("{}-link", name.to_string_lossy()));
    std::os::unix::fs::symlink(&dir, &link)?;
    // One ".." per component of the working directory reaches the root from
    // wherever the target directory is, even outside the checkout.
    let up: PathBuf = std::env::current_dir()?
        .components()
        .filter(|c| matches!(c, std::path::Component::Normal(_)))
        .map(|_| "..")
        .collect();
    let relative = up.join(dir.strip_prefix("/")?);
    let aliases = [
        (
            "dot-dot",
            parent
                .join("..")
                .join(parent.file_name().ok_or("no parent name")?)
                .join(&name),
        ),
        ("relative", relative),
        ("symlink", link.clone()),
        ("canonical", std::fs::canonicalize(&dir)?),
    ];
    let first = Viewer::open(
        &dir,
        &format!("aeron:udp?endpoint=localhost:{}", port()?),
        3329,
        None,
    )?;
    for (form, alias) in &aliases {
        let refused = Viewer::open(
            alias,
            &format!("aeron:udp?endpoint=localhost:{}", port()?),
            3330,
            None,
        )
        .err();
        assert!(
            refused.is_some_and(|why| why.to_string().contains("already")),
            "{form}: {} was not refused",
            alias.display()
        );
    }
    drop(first);
    // Every refusal and the drop left nothing claimed: the next one opens,
    // through any of the spellings.
    let again = Viewer::open(
        &link,
        &format!("aeron:udp?endpoint=localhost:{}", port()?),
        3331,
        None,
    )?;
    assert!(again.joined());
    drop(again);
    std::fs::remove_file(&link)?;
    Ok(())
}

/// A directory is named by what it is, not by how its path is spelled: on a
/// case-insensitive file system (macOS's default) `EMB-x` and `emb-x` are one
/// driver, and `realpath` keeps the case it was given. Where the file system
/// is case-sensitive the variant names nothing, so the test asserts that
/// instead (a real check, not a pass without one).
#[cfg(unix)]
#[test]
fn a_case_variant_of_the_driver_directory_is_the_same_driver_where_the_file_system_says_so()
-> TestResult {
    let e = Embedded::start(&scratch("one-viewer-case"))?;
    let dir = e.dir().to_path_buf();
    // The whole path in the other case: `realpath` keeps the case it is given.
    let variant = PathBuf::from(dir.to_string_lossy().to_uppercase());
    let first = Viewer::open(
        &dir,
        &format!("aeron:udp?endpoint=localhost:{}", port()?),
        3333,
        None,
    )?;
    let said = Viewer::open(
        &variant,
        &format!("aeron:udp?endpoint=localhost:{}", port()?),
        3334,
        None,
    )
    .err()
    .map(|why| why.to_string())
    .unwrap_or_default();
    if variant.exists() {
        assert!(
            said.contains("already"),
            "case variant not refused: {said:?}"
        );
    } else {
        // Case-sensitive: the variant is another, missing, directory.
        assert!(!said.is_empty() && !said.contains("already"), "{said:?}");
    }
    drop(first);
    Ok(())
}

/// When the directory cannot be identified (it is gone, or a parent cannot
/// be read) there is nothing to compare, so the claim is refused with that
/// reason, never made on a spelling of the path that cannot be compared with
/// the claims already held.
#[test]
fn a_driver_directory_that_cannot_be_identified_is_refused_with_that_reason() -> TestResult {
    let said = Viewer::open(
        &scratch("one-viewer-missing"),
        &format!("aeron:udp?endpoint=localhost:{}", port()?),
        3335,
        None,
    )
    .err()
    .map(|why| why.to_string())
    .unwrap_or_default();
    assert!(said.contains("cannot identify"), "{said:?}");
    Ok(())
}

/// The driver's count of dropped frames outlives a viewer: one opened later
/// on the same driver starts from the count it finds, and does not leave for
/// frames dropped before it existed.
#[test]
fn a_viewer_opened_after_frames_were_dropped_does_not_leave_for_them() -> TestResult {
    let f = feed("emb-overrun-two", 3325)?;
    let e = Embedded::start(&scratch("overrun-two"))?;
    let typed = format!(
        "aeron:udp?endpoint=localhost:{}|control=localhost:{}",
        port()?,
        f.control
    );
    let mut first = Viewer::open(e.dir(), &typed, 3325, None)?;
    let mut seq = join(&f, &mut first)?;
    first.check_every(Duration::from_secs(3600));
    burst(&f, &mut seq, 96, 1024)?;
    std::thread::sleep(Duration::from_millis(50));
    let drained = first.poll(1 << 20)?;
    assert!(drained.messages.len() > 1, "the first poll read nothing");
    drop(first);
    // Another stream, on a driver of its own, through the same embedded
    // driver (a fresh image: nothing of the first one's is stuck in it).
    let g = feed("emb-overrun-three", 3326)?;
    let typed = format!(
        "aeron:udp?endpoint=localhost:{}|control=localhost:{}",
        port()?,
        g.control
    );
    let mut second = Viewer::open(e.dir(), &typed, 3326, None)?;
    let mut seq = 0;
    let mut read = 0;
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
        offer(
            &g.publication,
            &message(seq, 512),
            &g.fast,
            Duration::from_secs(1),
        )?;
        seq += 1;
        let b = second.poll(1 << 20)?;
        assert!(
            b.left.is_empty(),
            "left for frames dropped before it: {:?}",
            b.left
        );
        read += b.messages.len();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(read > 0, "the second viewer read nothing");
    Ok(())
}

/// On 64 KiB terms the window is 32 KiB and the bound 16 KiB. A viewer that
/// is polled every few milliseconds on a modest stream never leaves, however
/// busy the machine: a stability check, repeated by the lane (the bound is
/// the same as before on terms this small).
#[test]
fn a_viewer_that_keeps_up_on_a_small_term_never_leaves() -> TestResult {
    let f = feed("emb-steady", 3306)?;
    let e = Embedded::start(&scratch("steady"))?;
    let typed = format!(
        "aeron:udp?endpoint=localhost:{}|control=localhost:{}",
        port()?,
        f.control
    );
    let mut viewer = Viewer::open(e.dir(), &typed, 3306, None)?;
    let mut seq = join(&f, &mut viewer)?;
    let until = Instant::now() + Duration::from_secs(3);
    let mut read = 0_usize;
    while Instant::now() < until {
        for _ in 0..4 {
            offer(
                &f.publication,
                &message(seq, 1024),
                &f.fast,
                Duration::from_secs(1),
            )?;
            seq += 1;
        }
        let b = viewer.poll(1 << 20)?;
        assert!(b.left.is_empty(), "flapped: {:?}", b.left);
        read += b.messages.len();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(read > 100, "read only {read} messages");
    Ok(())
}

/// How far the viewer's subscriber position (type 4) is behind its
/// receiver position (type 5, the gap-free end) on `stream`, at most.
fn viewer_lag(s: &Snapshot, stream: i32) -> Option<i64> {
    let on = |t: i32| {
        s.counters.iter().filter(move |c| {
            c.type_id == t && c.stream.as_ref().is_some_and(|k| k.stream_id == stream)
        })
    };
    let ready = on(5).map(|c| c.value).max()?;
    on(4).map(|c| ready.saturating_sub(c.value)).max()
}

/// Whether the viewer's subscription on `stream` has read up to `position`.
fn viewer_at(s: &Snapshot, stream: i32, position: i64) -> bool {
    s.counters.iter().any(|c| {
        c.type_id == 4
            && c.value == position
            && c.stream.as_ref().is_some_and(|k| k.stream_id == stream)
    })
}

/// The bytes one 1024-byte message takes in a term: 32 of header, aligned to 32.
const FRAME_1K: i64 = 1056;

/// Wait up to ten seconds until the viewer's subscription on `stream`, in the
/// driver in `dir`, is at least `bytes` behind its receiver: what the
/// publisher sent has reached the viewer's driver. The read touches the `CnC`
/// file only, so no viewer check runs meanwhile. A fixed sleep before a poll
/// guesses the delivery time, and a busy host makes the guess wrong. Fails
/// with the last lag read.
fn wait_for_lag(dir: &Path, stream: i32, bytes: i64) -> TestResult {
    let until = Instant::now() + Duration::from_secs(10);
    let mut seen = None;
    while Instant::now() < until {
        if let Ok(s) = read(dir, now_ms()) {
            seen = viewer_lag(&s, stream);
            if seen.is_some_and(|lag| lag >= bytes) {
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    Err(format!("stream {stream}: only {seen:?} of {bytes} bytes delivered in 10 s").into())
}

#[test]
fn a_stalled_pipe_never_stalls_the_receiver_and_a_closed_one_ends_it_cleanly() -> TestResult {
    let f = feed_with("emb-stall", 3303, 1024 * 1024)?;
    let dir = scratch("stall");
    let d = dir.display().to_string();
    let typed = format!(
        "aeron:udp?endpoint=localhost:{}|control=localhost:{}",
        port()?,
        f.control
    );
    let said = PathBuf::from(format!("{d}.stderr"));
    // Stdout is a pipe nobody reads: the command's writes block once it is full.
    let mut child = Running(
        common::ergo_aeron_tools()
            // raw: every message's 1 KiB, so the pipe fills after a few dozen.
            .args([
                "--embedded",
                "--embedded-dir",
                &d,
                "messages",
                "--channel",
                &typed,
                "--stream",
                "3303",
                "--follow",
                "--format",
                "raw",
            ])
            .stdout(Stdio::piped())
            .stderr(std::fs::File::create(&said)?)
            .spawn()?,
    );
    let said_text = || std::fs::read_to_string(&said).unwrap_or_default();
    let stalled = child.0.stdout.take().ok_or("no stdout")?;
    wait_read(&dir, |s| s.counters.iter().any(|c| c.type_id == 4))?;
    // Eight receiver windows (128 KiB: the socket buffer, under half the
    // 1 MiB term) of 1 KiB messages, far more than a pipe holds.
    let mut worst = 0;
    for seq in 0..1024_u64 {
        offer(
            &f.publication,
            &message(seq, 1024),
            &f.fast,
            Duration::from_secs(1),
        )?
        .ok_or("held")?;
        if seq % 8 == 0 {
            std::thread::sleep(Duration::from_millis(2));
            if let Some(lag) = read(&dir, now_ms()).ok().and_then(|s| viewer_lag(&s, 3303)) {
                worst = worst.max(lag);
            }
        }
    }
    std::thread::sleep(Duration::from_millis(200));
    let s = read(&dir, now_ms())?;
    let settled = viewer_lag(&s, 3303);
    // A subscription polled from the stalled loop sits a whole window
    // behind; the viewer's own thread stays well inside half of one.
    assert!(
        worst <= 64 * 1024,
        "the viewer fell {worst} bytes behind while stdout stalled; stderr: {}",
        said_text()
    );
    assert_eq!(
        settled,
        Some(0),
        "the viewer stopped reading while stdout stalled; stderr: {}",
        said_text()
    );
    // The reader goes away: at its next write the command ends with status
    // 0 and removes its driver.
    drop(stalled);
    let until = Instant::now() + Duration::from_secs(10);
    let mut seq = 1_000_u64;
    while child.0.try_wait()?.is_none() && Instant::now() < until {
        offer(
            &f.publication,
            &message(seq, 1024),
            &f.fast,
            Duration::from_secs(1),
        )?;
        seq += 1;
        std::thread::sleep(Duration::from_millis(5));
    }
    let status = wait_exit(&mut child.0)?;
    assert_eq!(status.code(), Some(0));
    assert!(!dir.exists(), "{d} left behind");
    Ok(())
}

#[test]
fn the_default_directory_sits_beside_aerons_and_is_removed() -> TestResult {
    // Aeron's default directory follows AERON_DIR, so the fresh one lands
    // beside it, here under the test scratch.
    let base = scratch("default-base");
    std::fs::create_dir_all(&base)?;
    let out = common::ergo_aeron_tools()
        .env("AERON_DIR", base.join("aeron"))
        .args(["--embedded", "driver", "--format", "json"])
        .output()?;
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let shown: serde_json::Value = serde_json::from_str(text(&out.stdout).trim())?;
    let used = PathBuf::from(shown["driver"]["dir"].as_str().ok_or("no dir")?);
    assert_eq!(used.parent(), Some(base.as_path()), "{}", used.display());
    assert!(!used.exists(), "{} left behind", used.display());
    assert_eq!(
        std::fs::read_dir(&base)?.count(),
        0,
        "something left in the base"
    );
    std::fs::remove_dir(&base)?;
    Ok(())
}

/// The value of the system counter labelled `label` in `s`.
fn system(s: &Snapshot, label: &str) -> Option<i64> {
    s.counters
        .iter()
        .find(|c| c.type_id == 0 && c.label == label)
        .map(|c| c.value)
}

#[test]
fn under_loss_the_viewer_sends_no_nak_and_its_subscription_carries_every_option() -> TestResult {
    let f = feed("emb-loss", 3302)?;
    let dir = scratch("loss");
    let d = dir.display().to_string();
    let typed = format!(
        "aeron:udp?endpoint=localhost:{}|control=localhost:{}|reliable=true|tether=true|group=true|gtag=99|untethered-window-limit-timeout=30s|untethered-resting-timeout=60s|rejoin=false",
        port()?,
        f.control
    );
    let mut child = Running(
        common::ergo_aeron_tools()
            // Data frames (type 1, mask bit 1 << 1) dropped at the viewer's driver.
            .env("AERON_UDP_CHANNEL_INCOMING_INTERCEPTORS", "loss")
            .env(
                "AERON_UDP_CHANNEL_TRANSPORT_BINDINGS_LOSS_ARGS",
                "rate=0.2|recv-msg-mask=0x2",
            )
            .args([
                "--embedded",
                "--embedded-dir",
                &d,
                "messages",
                "--channel",
                &typed,
                "--stream",
                "3302",
                "--follow",
                "--format",
                "compact",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?,
    );
    let stdout = child.0.stdout.take().ok_or("no stdout")?;
    let stderr = child.0.stderr.take().ok_or("no stderr")?;
    let lines = std::thread::spawn(move || BufReader::new(stdout).lines().count());
    let said = std::thread::spawn(move || {
        BufReader::new(stderr)
            .lines()
            .map_while(Result::ok)
            .collect::<Vec<_>>()
    });
    let joined = wait_read(&dir, |s| s.counters.iter().any(|c| c.type_id == 4))?;
    let label = joined
        .counters
        .iter()
        .find(|c| c.type_id == 4)
        .map(|c| c.label.clone())
        .unwrap_or_default();
    for (k, v) in guard_options() {
        assert!(
            label.contains(&format!("{k}={v}")),
            "{k}={v} not in {label}"
        );
    }
    for gone in [
        "gtag",
        "rejoin",
        "reliable=true",
        "tether=true",
        "=30s",
        "=60s",
    ] {
        assert!(!label.contains(gone), "{gone} in {label}");
    }
    // Paced (about 1 MB/s) so a viewer that keeps up never has to leave.
    for seq in 0..3000 {
        offer(
            &f.publication,
            &message(seq, 200),
            &f.fast,
            Duration::from_secs(1),
        )?
        .ok_or("held")?;
        if seq % 5 == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    std::thread::sleep(Duration::from_millis(500));
    let s = read(&dir, now_ms())?;
    let naks = system(&s, "NAKs sent");
    let gaps = system(&s, "Loss gap fills");
    let publisher = read(&f.fx.dir, now_ms())?;
    signal(&child.0, "INT")?;
    let status = wait_exit(&mut child.0)?;
    let printed = lines.join().map_err(|_| "reader thread")?;
    assert_eq!(naks, Some(0), "the viewer asked for retransmits");
    assert!(
        gaps.is_some_and(|g| g > 0),
        "no loss happened: gap fills {gaps:?}"
    );
    assert_eq!(system(&publisher, "NAKs received"), Some(0));
    let said = said.join().map_err(|_| "stderr thread")?;
    assert!(printed > 0, "printed nothing; stderr: {said:?}");
    // It never had to leave: a gap is not lag.
    assert!(!said.iter().any(|l| l.contains("behind by")), "{said:?}");
    assert_eq!(status.code(), Some(0));
    assert!(!dir.exists());
    Ok(())
}

/// The bytes between `skipped ` and ` bytes` in a command-line loss line.
fn skipped_bytes(line: &str) -> Option<u64> {
    let (_, rest) = line.split_once("skipped ")?;
    let (n, _) = rest.split_once(" bytes")?;
    n.parse().ok()
}

/// `messages --follow` through an embedded receiver that loses the start of
/// the stream, with 100 messages of 64 bytes (96-byte frames) published. The
/// fixture is Aeron's fixed-loss interceptor: at the viewer's driver it drops
/// the datagrams that start in the first 4096 bytes of term 0.
fn gapped_follow(
    aeron: &Aeron,
    name: &str,
) -> Result<(AeronPublication, PathBuf, Running), Box<dyn std::error::Error>> {
    let port = port()?;
    // The publisher starts at term 0 offset 0, so the dropped region is the
    // stream's first frames, and one session keeps the loss report rows one.
    let publication = aeron.add_publication(
        &CString::new(format!(
            "aeron:udp?endpoint=localhost:{port}|init-term-id=0|term-id=0|term-offset=0|session-id=77"
        ))?,
        3305,
        Duration::from_secs(5),
    )?;
    let dir = scratch(name);
    let own = dir.display().to_string();
    let typed = format!("aeron:udp?endpoint=localhost:{port}");
    let child = Running(
        common::ergo_aeron_tools()
            // Data frames of the named term and region are dropped at the
            // viewer's driver.
            .env("AERON_UDP_CHANNEL_INCOMING_INTERCEPTORS", "fixed-loss")
            .env(
                "AERON_UDP_CHANNEL_TRANSPORT_BINDINGS_FIXED_LOSS_ARGS",
                "term-id=0|term-offset=0|length=4096",
            )
            .args([
                "--embedded",
                "--embedded-dir",
                &own,
                "messages",
                "--channel",
                &typed,
                "--stream",
                "3305",
                "--session",
                "77",
                "--follow",
                "--format",
                "compact",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?,
    );
    // Joined, then published only once the viewer's driver is known at the
    // publisher: the first frame the publisher sends is the first dropped.
    wait_read(&dir, |s| s.counters.iter().any(|c| c.type_id == 4))?;
    let until = Instant::now() + Duration::from_secs(5);
    while !publication.is_connected() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        publication.is_connected(),
        "the viewer never reached the publisher"
    );
    for seq in 0..100 {
        let sent = message(seq, 64);
        let since = Instant::now();
        loop {
            match publication.offer(&sent) {
                Ok(_) => break,
                Err(e) if e.is_retryable() && since.elapsed() < Duration::from_secs(1) => {}
                Err(e) if e.is_retryable() => return Err("back-pressured for 1 s".into()),
                Err(e) => return Err(format!("offer: {e:?}").into()),
            }
        }
    }
    Ok((publication, dir, child))
}

/// Loss the driver gap-fills with padding is counted: the bytes its loss
/// report records for the tapped stream and session are added to the
/// viewer's `skipped`, which the command line reports.
#[test]
fn the_bytes_the_driver_gap_fills_are_counted_as_skipped() -> TestResult {
    let fx = Fixture::start("emb-gapcount")?;
    let (ctx, aeron) = fx.client()?;
    let (p, dir, mut child) = gapped_follow(&aeron, "gapcount")?;
    let stdout = child.0.stdout.take().ok_or("no stdout")?;
    let stderr = child.0.stderr.take().ok_or("no stderr")?;
    let lines = std::thread::spawn(move || {
        BufReader::new(stdout)
            .lines()
            .map_while(Result::ok)
            .collect::<Vec<_>>()
    });
    let (tx, rx) = std::sync::mpsc::channel();
    let said = std::thread::spawn(move || {
        let mut all = Vec::new();
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let _ = tx.send(line.clone());
            all.push(line);
        }
        all
    });
    // The command line reports the loss-report bytes of stream 3305 session
    // 77 on standard error, at most a second after it counted them.
    let mut skipped = 0_u64;
    let mut loss_lines = Vec::new();
    let until = Instant::now() + Duration::from_secs(30);
    while Instant::now() < until {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(line) => {
                if let Some(n) = skipped_bytes(&line) {
                    skipped += n;
                    loss_lines.push(line);
                    break;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    let s = read(&dir, now_ms())?;
    let lost: i64 = s
        .losses
        .iter()
        .filter(|l| l.stream_id == 3305 && l.session_id == 77)
        .map(|l| l.bytes)
        .sum();
    signal(&child.0, "INT")?;
    let status = wait_exit(&mut child.0)?;
    let printed = lines.join().map_err(|_| "stdout thread")?;
    let said = said.join().map_err(|_| "stderr thread")?;
    assert!(
        lost > 0,
        "the fixture lost nothing: gap fills {:?}, losses {:?}",
        system(&s, "Loss gap fills"),
        s.losses
    );
    assert_eq!(
        u64::try_from(lost).unwrap_or(0),
        skipped,
        "the command line said {skipped} bytes, its driver's loss report says {lost}: {loss_lines:?}, gap fills {:?}, rows {:?}, first messages {:?}",
        system(&s, "Loss gap fills"),
        s.losses,
        printed.iter().take(3).collect::<Vec<_>>()
    );
    assert!(!printed.is_empty(), "printed nothing; stderr: {said:?}");
    assert!(
        !said.iter().any(|l| l.contains("left the stream")),
        "{said:?}"
    );
    assert_eq!(status.code(), Some(0));
    assert!(!dir.exists());
    // Keep the publisher's client and driver alive to here.
    drop(p);
    drop(aeron);
    drop(ctx);
    drop(fx);
    Ok(())
}

/// A loss counted less than a second before an interrupt is still said: the
/// command line holds its loss line back for a second between lines.
#[test]
fn an_interrupt_does_not_swallow_the_bytes_the_driver_gap_filled() -> TestResult {
    let fx = Fixture::start("emb-gapstop")?;
    let (ctx, aeron) = fx.client()?;
    let (p, _dir, mut child) = gapped_follow(&aeron, "gapstop")?;
    let mut printed = BufReader::new(child.0.stdout.take().ok_or("no stdout")?);
    let stderr = child.0.stderr.take().ok_or("no stderr")?;
    let said = std::thread::spawn(move || {
        BufReader::new(stderr)
            .lines()
            .map_while(Result::ok)
            .collect::<Vec<_>>()
    });
    // Interrupted as soon as the first message after the gap is out.
    let mut first = String::new();
    if printed.read_line(&mut first)? == 0 {
        return Err("printed nothing".into());
    }
    // The rest is read too: a pipe nobody reads fills (it may hold only 512
    // bytes) and the run would be stuck in a write, never saying its loss.
    let rest = common::discard(printed);
    signal(&child.0, "INT")?;
    let status = wait_exit(&mut child.0)?;
    rest.join().map_err(|_| "stdout thread")??;
    let said = said.join().map_err(|_| "stderr thread")?;
    // `64 bytes  38 00 ..`: its sequence number is the count of the frames
    // lost before it.
    let seq = first.split_whitespace().nth(2).ok_or("no sequence")?;
    let lost = u64::from_str_radix(seq, 16)? * 96;
    assert!(lost > 0, "the fixture lost nothing: {first}");
    assert_eq!(
        said.iter().filter_map(|l| skipped_bytes(l)).sum::<u64>(),
        lost,
        "{said:?}"
    );
    assert_eq!(status.code(), Some(0));
    drop(p);
    drop(aeron);
    drop(ctx);
    drop(fx);
    Ok(())
}

/// A receive channel in error (Aeron's channel status -1) is a dead
/// subscription: it never gets another frame, and the viewer would return
/// empty batches for ever. The poll names it and ends the stream, which the
/// command line reports with exit status 2. Aeron 1.54.4's C driver never
/// sets that status, so the test reads it through a seam; a healthy channel
/// (status 1, active) is not an error.
#[test]
fn a_receive_channel_in_error_ends_the_stream_with_the_reason() -> TestResult {
    let e = Embedded::start(&scratch("channel-error"))?;
    let typed = format!("aeron:udp?endpoint=localhost:{}", port()?);
    let mut viewer = Viewer::open(e.dir(), &typed, 3332, None)?;
    viewer.check_every(Duration::from_millis(1));
    std::thread::sleep(Duration::from_millis(5));
    viewer.pretend_channel_status(Some(ChannelStatus::Active));
    assert!(
        viewer.poll(1 << 20).is_ok(),
        "an active channel ended the stream"
    );
    viewer.pretend_channel_status(Some(ChannelStatus::NoStatus));
    std::thread::sleep(Duration::from_millis(5));
    let said = viewer
        .poll(1 << 20)
        .err()
        .map(|why| why.to_string())
        .unwrap_or_default();
    assert!(
        said.contains("receive channel") && said.contains("error"),
        "{said:?}"
    );
    // The seam is clearable: the real status (active) is read again.
    viewer.pretend_channel_status(None);
    std::thread::sleep(Duration::from_millis(5));
    assert!(
        viewer.poll(1 << 20).is_ok(),
        "the real status was not read after clearing the seam"
    );
    Ok(())
}

/// The embedded driver's images grow in shared memory that other drivers
/// use too: the 64 MiB checked at the start is not enough for a run. While
/// the viewer runs, the free space is checked again, and a viewer that finds
/// less than it must keep free ends the stream with the reason, so that the
/// image it holds goes with it. (A real tmpfs cannot be filled by a test, so
/// the amount to keep free is raised past what exists.)
#[test]
fn a_viewer_ends_the_stream_when_the_shared_memory_runs_low() -> TestResult {
    let e = Embedded::start(&scratch("space-low"))?;
    let typed = format!("aeron:udp?endpoint=localhost:{}", port()?);
    let mut viewer = Viewer::open(e.dir(), &typed, 3334, None)?;
    assert!(viewer.poll(1 << 20).is_ok(), "ended with space to spare");
    viewer.keep_free(u64::MAX);
    viewer.check_space_every(Duration::ZERO);
    let said = viewer
        .poll(1 << 20)
        .err()
        .map(|why| why.to_string())
        .unwrap_or_default();
    assert!(
        said.contains("free") && said.contains("shared memory"),
        "{said:?}"
    );
    Ok(())
}

/// A joined stream can take three of its publisher's terms of shared memory,
/// and its terms are the publisher's to choose: the room a viewer keeps is
/// counted from the term of the image it joined, not only from a fixed
/// margin. (A real tmpfs cannot be filled by a test, so the margin is set to
/// what is free less 12 MiB: enough for the margin alone, not for three
/// 8 MiB terms on top of it.)
#[test]
fn a_viewer_keeps_room_for_three_terms_of_the_stream_it_joined() -> TestResult {
    let f = feed_with("emb-space-terms", 3335, 8 << 20)?;
    let e = Embedded::start(&scratch("space-terms"))?;
    let typed = format!(
        "aeron:udp?endpoint=localhost:{}|control=localhost:{}",
        port()?,
        f.control
    );
    let mut viewer = Viewer::open(e.dir(), &typed, 3335, None)?;
    let _ = join(&f, &mut viewer)?;
    // The term is read from the image's log at a lag check (10 ms apart): one
    // poll after that wait has read it.
    std::thread::sleep(Duration::from_millis(50));
    let _ = viewer.poll(1 << 20)?;
    let parent = e.dir().parent().ok_or("no parent")?;
    let stat = rustix::fs::statvfs(parent)?;
    let free = stat.f_bavail.saturating_mul(stat.f_frsize);
    viewer.check_space_every(Duration::ZERO);
    // Room for the margin and three terms and more: the stream goes on.
    viewer.keep_free(free.saturating_sub(100 << 20));
    assert!(viewer.poll(1 << 20).is_ok(), "ended with room to spare");
    // Room for the margin alone: it ends, and says what it needs.
    viewer.keep_free(free.saturating_sub(12 << 20));
    let said = viewer
        .poll(1 << 20)
        .err()
        .map(|why| why.to_string())
        .unwrap_or_default();
    assert!(
        said.contains("shared memory") && said.contains("3 terms of 8 MiB"),
        "{said:?}"
    );
    Ok(())
}

/// An error Aeron's client conductor raises (here: the driver goes away under
/// the client, which a suspend longer than the driver timeout looks like to
/// it) reaches Aeron's default handler, which calls `exit()` from a C thread
/// and skips every clean-up. The viewer records it instead: the next poll
/// returns it. (That the command then removes its directory is proved by the
/// binary test of a suspended process; dropping the driver here removes the
/// directory first.)
#[test]
fn a_client_error_is_returned_by_the_next_poll_and_never_exits_the_process() -> TestResult {
    let dir = scratch("client-error");
    let e = Embedded::start(&dir)?;
    let typed = format!("aeron:udp?endpoint=localhost:{}", port()?);
    let mut viewer = Viewer::open(e.dir(), &typed, 3323, None)?;
    drop(e);
    let until = Instant::now() + Duration::from_secs(5);
    let said = loop {
        match viewer.poll(1 << 20) {
            Err(why) => break why.to_string(),
            Ok(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(5)),
            Ok(_) => return Err("the client's error never reached a poll".into()),
        }
    };
    assert!(said.contains("MediaDriver"), "{said}");
    // Polled again, the viewer still answers: the error stays its last word.
    assert!(viewer.poll(1 << 20).is_err());
    drop(viewer);
    assert!(!dir.exists(), "{} left behind", dir.display());
    Ok(())
}

/// When the driver goes away, Aeron's client conductor closes every
/// subscription first and only then raises the error (`MediaDriver has been
/// shutdown`). A closed subscription reads channel status -1, the same number
/// as an errored receive channel, so a poll in between reported "its receive
/// channel is in error" and the client's own error came after it. The handler is held where it has the fatal
/// error and has not recorded it, so the order is forced, not hoped for: in
/// that window the poll says nothing yet, and the next one after the handler
/// is released returns the client's error.
#[test]
fn a_closed_subscription_is_no_channel_error_before_the_client_error() -> TestResult {
    let dir = scratch("client-error-order");
    let e = Embedded::start(&dir)?;
    let typed = format!("aeron:udp?endpoint=localhost:{}", port()?);
    let mut viewer = Viewer::open(e.dir(), &typed, 3325, None)?;
    viewer.check_every(Duration::from_millis(1));
    viewer.hold_fatal_client_error(true);
    drop(e);
    let until = Instant::now() + Duration::from_secs(10);
    while !viewer.fatal_client_error_held() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(2));
    }
    let reached = viewer.fatal_client_error_held();
    // Polls in the window; failures are asserted after the handler is let go,
    // which Aeron's close waits for.
    let mut in_window = Vec::new();
    for _ in 0..20 {
        in_window.push(viewer.poll(1 << 20).err().map(|why| why.to_string()));
        std::thread::sleep(Duration::from_millis(2));
    }
    viewer.hold_fatal_client_error(false);
    let until = Instant::now() + Duration::from_secs(5);
    let said = loop {
        match viewer.poll(1 << 20) {
            Err(why) => break Some(why.to_string()),
            Ok(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(2)),
            Ok(_) => break None,
        }
    };
    drop(viewer);
    assert!(reached, "the client never raised its error");
    assert_eq!(
        in_window.iter().flatten().next(),
        None,
        "a poll returned an error before the client's was recorded"
    );
    let said = said.ok_or("the client's error never reached a poll")?;
    assert!(said.contains("MediaDriver"), "{said}");
    assert!(!dir.exists(), "{} left behind", dir.display());
    Ok(())
}

/// The reviewer's case: the whole process is suspended (Ctrl-Z, a laptop
/// asleep, a paused VM) for longer than the client liveness timeout. On
/// resume the client conductor finds it was not serviced in time (1002), or
/// first reads the driver's notice that it timed the client out (1001), and
/// calls the error handler; Aeron's own handler would `exit()` from that
/// thread, skipping the clean-up and leaving the directory (and a raw
/// terminal) behind. Here the command reports the error and ends the normal
/// way. (The terminal's restore is the same normal exit; it needs a terminal
/// and is not run here.)
///
/// The driver timeout is left alone: the driver is in the same process, so
/// after a resume it may refresh its heartbeat before the client reads it,
/// and then nothing is wrong and no error is due.
///
/// What it proves: that a handler is installed and the process does not
/// `exit()`; it fails without one (exit status 1, directory left) and passes
/// with any handler that records the fatal error, so it would also pass on
/// the first handler (a first-error `OnceLock`). That the atomics keep the
/// last fatal error and a transient one cannot hide it is proved by
/// `embedded::tests::a_transient_error_does_not_hide_the_fatal_one_after_it`
/// (red on the first handler).
#[test]
fn a_process_suspended_past_the_client_timeout_ends_with_the_reason_and_removes_its_directory()
-> TestResult {
    let dir = scratch("suspend");
    let d = dir.display().to_string();
    let said = PathBuf::from(format!("{d}.stderr"));
    let typed = format!("aeron:udp?endpoint=localhost:{}", port()?);
    let mut child = Running(
        common::ergo_aeron_tools()
            .env("AERON_CLIENT_LIVENESS_TIMEOUT", "2s")
            .args([
                "--embedded",
                "--embedded-dir",
                &d,
                "messages",
                "--channel",
                &typed,
                "--stream",
                "3324",
                "--follow",
            ])
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&said)?)
            .spawn()?,
    );
    // Subscribed: its receive channel's status counter (type 7) is there.
    wait_read(&dir, |s| s.counters.iter().any(|c| c.type_id == 7))?;
    // The client is still waiting for the driver's answer to the join when
    // that counter appears; let it finish before the suspend.
    std::thread::sleep(Duration::from_millis(500));
    // Still running: what ends it below is the suspend.
    assert!(child.0.try_wait()?.is_none(), "ended before the suspend");
    signal(&child.0, "STOP")?;
    std::thread::sleep(Duration::from_secs(3));
    signal(&child.0, "CONT")?;
    let status = wait_exit(&mut child.0);
    let said_text = std::fs::read_to_string(&said)?;
    let status = status.map_err(|why| format!("{why}: {said_text}"))?;
    assert_eq!(status.code(), Some(2), "{status:?}: {said_text}");
    assert!(
        said_text.contains("Aeron error 1002") || said_text.contains("Aeron error 1001"),
        "{said_text}"
    );
    assert!(!dir.exists(), "{d} left behind: {said_text}");
    std::fs::remove_file(&said)?;
    Ok(())
}

/// Run the binary on a throwaway embedded directory with `args`, wait until it
/// has said `cue` (on standard output or error), send SIGINT 300 ms later, and
/// return its status and what it said on standard error, failing if it has not
/// exited 10 s later.
///
/// The cue is something the run printed, never a time since it started: how
/// long the embedded driver takes to start varies by over a second, and a
/// signal that arrives before the command's work rightly cancels it.
fn interrupted_run(
    name: &str,
    cue: &str,
    args: &[&str],
) -> Result<(std::process::ExitStatus, String, PathBuf), Box<dyn std::error::Error>> {
    let dir = scratch(name);
    let d = dir.display().to_string();
    let said = PathBuf::from(format!("{d}.stderr"));
    let out = PathBuf::from(format!("{d}.stdout"));
    let mut all = vec!["--embedded", "--embedded-dir", d.as_str()];
    all.extend_from_slice(args);
    let mut child = Running(
        common::ergo_aeron_tools()
            .args(&all)
            .stdout(std::fs::File::create(&out)?)
            .stderr(std::fs::File::create(&said)?)
            .spawn()?,
    );
    let has_cue = |file| std::fs::read_to_string(file).is_ok_and(|text| text.contains(cue));
    let until = Instant::now() + Duration::from_secs(30);
    while !has_cue(&out) && !has_cue(&said) {
        if Instant::now() >= until || child.0.try_wait()?.is_some() {
            let text = std::fs::read_to_string(&said)?;
            return Err(format!("never said {cue:?}: {text}").into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // Let it go on from what it said into its wait.
    std::thread::sleep(Duration::from_millis(300));
    signal(&child.0, "INT")?;
    let status = wait_exit(&mut child.0)?;
    assert!(!dir.exists(), "{d} left behind");
    std::fs::remove_file(&out)?;
    Ok((status, std::fs::read_to_string(&said)?, said))
}

/// A second `health` read is `--between` after the first; an interrupt in
/// between ends the command at once, with no verdict and the reason.
#[test]
fn an_interrupt_ends_health_between_its_two_reads() -> TestResult {
    let fx = Fixture::start("emb-health-int")?;
    let aeron_dir = fx.dir.display().to_string();
    // Its driver is up: the first read follows.
    let (status, said, file) = interrupted_run(
        "health-int",
        "embedded driver in ",
        &["--aeron-dir", &aeron_dir, "health", "--between", "60000"],
    )?;
    assert_eq!(status.code(), Some(2), "{said}");
    assert!(said.contains("interrupted"), "{said}");
    std::fs::remove_file(file)?;
    Ok(())
}

/// An interrupt while `driver terminate` waits ends the wait at once and says
/// what is known: the request was sent, and is not confirmed.
#[test]
fn an_interrupt_ends_the_terminate_wait_and_says_the_request_was_sent() -> TestResult {
    // The default validator denies the request, so the driver never stops.
    let fx = Fixture::start("emb-terminate-int")?;
    let aeron_dir = fx.dir.display().to_string();
    let token = ergo_aeron_tools::snapshot::pulse(&fx.dir)?.confirm_token();
    // Said once the request is written, before the wait.
    let (status, said, file) = interrupted_run(
        "terminate-int",
        "termination requested of driver pid ",
        &[
            "--aeron-dir",
            &aeron_dir,
            "driver",
            "terminate",
            "--write",
            "--confirm",
            &token,
            "--wait",
            "60000",
        ],
    )?;
    assert_eq!(status.code(), Some(1), "{said}");
    assert!(
        said.contains("interrupted")
            && said.contains("was requested")
            && said.contains("not confirmed"),
        "{said}"
    );
    assert!(read(&fx.dir, now_ms()).is_ok(), "the driver was touched");
    std::fs::remove_file(file)?;
    Ok(())
}

/// `AERON_*` variables that would move a setting the guards rest on: a group
/// tag (the viewer's status messages would count in a tagged flow-control
/// group), a group, reliability, tether or rejoin default, and the timers
/// that decide how long a stalled image stays silent.
const HOSTILE_ENV: [(&str, &str); 8] = [
    ("AERON_RECEIVER_GROUP_TAG", "7"),
    ("AERON_RECEIVER_GROUP_CONSIDERATION", "true"),
    ("AERON_RELIABLE_STREAM", "true"),
    ("AERON_TETHER_SUBSCRIPTIONS", "true"),
    ("AERON_REJOIN_STREAM", "false"),
    ("AERON_RCV_STATUS_MESSAGE_TIMEOUT", "2s"),
    ("AERON_IMAGE_LIVENESS_TIMEOUT", "60s"),
    ("AERON_UNTETHERED_LINGER_TIMEOUT", "60s"),
];

/// A variable in the environment of the test process cannot be set by the
/// test itself (no `unsafe`), so the test runs itself again with them set:
/// the child starts a driver and checks what it reads back.
#[test]
fn no_aeron_variable_moves_a_setting_the_guards_rest_on() -> TestResult {
    if std::env::var_os("ERGO_AERON_TEST_CHILD").is_some() {
        let e = Embedded::start(&scratch("env-pins"))?;
        let s = e.settings();
        assert_eq!(s.receiver_group_tag, None, "a group tag is set: {s:?}");
        assert!(!s.reliable, "{s:?}");
        assert!(!s.tether, "{s:?}");
        assert!(s.rejoin, "{s:?}");
        assert!(s.group_forced_false, "{s:?}");
        assert_eq!(
            s.status_message_timeout,
            Duration::from_millis(200),
            "{s:?}"
        );
        assert_eq!(s.image_liveness_timeout, Duration::from_secs(10), "{s:?}");
        assert_eq!(
            s.untethered_linger_timeout,
            Duration::from_millis(500),
            "{s:?}"
        );
        return Ok(());
    }
    let out = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "no_aeron_variable_moves_a_setting_the_guards_rest_on",
            "--test-threads=1",
            "--nocapture",
        ])
        .env("ERGO_AERON_TEST_CHILD", "1")
        .envs(HOSTILE_ENV)
        .output()?;
    assert!(
        out.status.success(),
        "{}\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    Ok(())
}

/// A congestion control chosen by the environment (cubic sends round-trip
/// probes to the publisher and breaks the receiver window the leave bound is
/// a share of) cannot be switched off from here without `unsafe`, so the
/// start is refused, with the variable's name, and leaves nothing behind.
#[test]
fn a_congestion_control_in_the_environment_refuses_the_start() -> TestResult {
    let dir = scratch("cc-env");
    let d = dir.display().to_string();
    let out = common::ergo_aeron_tools()
        .env("AERON_CONGESTIONCONTROL_SUPPLIER", "cubic")
        .args(["--embedded", "--embedded-dir", &d, "driver"])
        .output()?;
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert!(
        text(&out.stderr).contains("AERON_CONGESTIONCONTROL_SUPPLIER"),
        "{}",
        text(&out.stderr)
    );
    assert!(!dir.exists(), "{d} left behind");
    Ok(())
}

/// The supplier names Aeron itself ships for the static and default window
/// (`aeron_congestion_control.c`) change nothing the viewer relies on: they
/// start. Cubic and any name of a library's own are refused.
#[test]
fn a_stock_congestion_control_in_the_environment_starts_and_any_other_is_refused() -> TestResult {
    let stock = [
        "default",
        "static",
        "aeron_congestion_control_default_strategy_supplier",
        "aeron_static_window_congestion_control_strategy_supplier",
    ];
    for value in stock {
        let dir = scratch("cc-stock");
        let d = dir.display().to_string();
        let out = common::ergo_aeron_tools()
            .env("AERON_CONGESTIONCONTROL_SUPPLIER", value)
            .args(["--embedded", "--embedded-dir", &d, "driver"])
            .output()?;
        assert_eq!(out.status.code(), Some(0), "{value}: {}", text(&out.stderr));
        assert!(!dir.exists(), "{d} left behind");
    }
    for value in [
        "cubic",
        "aeron_cubic_congestion_control_strategy_supplier",
        "my_supplier",
        "",
    ] {
        let dir = scratch("cc-other");
        let d = dir.display().to_string();
        let out = common::ergo_aeron_tools()
            .env("AERON_CONGESTIONCONTROL_SUPPLIER", value)
            .args(["--embedded", "--embedded-dir", &d, "driver"])
            .output()?;
        assert_eq!(
            out.status.code(),
            Some(2),
            "{value:?}: {}",
            text(&out.stderr)
        );
        assert!(!dir.exists(), "{d} left behind");
    }
    Ok(())
}

/// Under a publisher with tagged flow control (`fc=tagged,g:7`) only
/// receivers that send tag 7 count. `AERON_RECEIVER_GROUP_TAG=7` in the
/// viewer's environment must not make it one: stopped for good, the viewer
/// holds the publisher back for no time at all.
#[test]
fn a_group_tag_in_the_environment_never_makes_the_viewer_hold_a_tagged_publisher() -> TestResult {
    let f = feed_on("emb-tagged", 3321, 64 * 1024, "|fc=tagged,g:7", "|gtag=7")?;
    let dir = scratch("tagged");
    let d = dir.display().to_string();
    let typed = format!(
        "aeron:udp?endpoint=localhost:{}|control=localhost:{}",
        port()?,
        f.control
    );
    let said = PathBuf::from(format!("{d}.stderr"));
    let mut child = Running(
        common::ergo_aeron_tools()
            .env("AERON_RECEIVER_GROUP_TAG", "7")
            .args([
                "--embedded",
                "--embedded-dir",
                &d,
                "messages",
                "--channel",
                &typed,
                "--stream",
                "3321",
                "--follow",
                "--format",
                "compact",
            ])
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&said)?)
            .spawn()?,
    );
    // Joined and receiving: its subscriber position has moved.
    wait_read(&dir, |s| s.counters.iter().any(|c| c.type_id == 4))?;
    let mut seq = 0_u64;
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until {
        offer(
            &f.publication,
            &message(seq, 512),
            &f.fast,
            Duration::from_secs(1),
        )?;
        seq += 1;
        std::thread::sleep(Duration::from_millis(2));
        let moved = read(&dir, now_ms())
            .is_ok_and(|s| s.counters.iter().any(|c| c.type_id == 4 && c.value > 4096));
        if moved {
            break;
        }
    }
    // The viewer is stopped: its last status message is all the publisher
    // ever hears from it. Eight windows published, none held for 1 s.
    signal(&child.0, "STOP")?;
    let mut held = None;
    for n in 0..256 {
        let took = offer(
            &f.publication,
            &message(seq, 1024),
            &f.fast,
            Duration::from_secs(1),
        )?;
        seq += 1;
        if took.is_none() {
            held = Some(n);
            break;
        }
    }
    signal(&child.0, "CONT")?;
    signal(&child.0, "INT")?;
    let status = wait_exit(&mut child.0)?;
    let said_text = std::fs::read_to_string(&said).unwrap_or_default();
    assert_eq!(
        held, None,
        "the stopped viewer held the tagged publisher back at message {held:?}; stderr: {said_text}"
    );
    assert_eq!(status.code(), Some(0), "{said_text}");
    assert!(!dir.exists(), "{d} left behind");
    std::fs::remove_file(&said)?;
    Ok(())
}

/// Aeron's client heartbeat counters (`AERON_COUNTER_CLIENT_HEARTBEAT_TIMESTAMP_TYPE_ID`):
/// one per client attached to the driver at `dir`.
#[cfg(feature = "archive")]
const CLIENT_HEARTBEAT: i32 = 11;

#[cfg(feature = "archive")]
fn clients(dir: &Path) -> usize {
    read(dir, now_ms()).map_or(0, |s| {
        s.counters
            .iter()
            .filter(|c| c.type_id == CLIENT_HEARTBEAT)
            .count()
    })
}

/// Spec 8.7: with both modes the stats come from the attached driver and the
/// archive session goes through the tool's own, so the attached driver (the
/// production one) gains no client. No archive runs: the session fails to
/// connect, which is all the driver counts need.
#[cfg(feature = "archive")]
#[test]
fn with_both_modes_the_archive_session_goes_through_the_embedded_driver() -> TestResult {
    let attached = Fixture::start("both-attached")?;
    let own = scratch("both-own");
    let control = format!("aeron:udp?endpoint=localhost:{}", port()?);
    let mut run = common::spawn_drained(
        common::ergo_aeron_tools()
            .arg("--aeron-dir")
            .arg(&attached.dir)
            .arg("--embedded")
            .arg("--embedded-dir")
            .arg(&own)
            .args(["--control", &control, "recordings"]),
    )?;
    let (mut on_attached, mut on_own) = (0, 0);
    let until = Instant::now() + Duration::from_secs(30);
    while run.child.try_wait()?.is_none() {
        if Instant::now() >= until {
            // Ended and reaped, so it cannot outlive the test.
            run.child.kill()?;
            run.child.wait()?;
            return Err("the command did not end in 30 s".into());
        }
        on_attached = on_attached.max(clients(&attached.dir));
        on_own = on_own.max(clients(&own));
        std::thread::sleep(Duration::from_millis(25));
    }
    let status = run.child.wait()?;
    let out = run.output(status)?;
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert_eq!(on_attached, 0, "the attached driver gained a client");
    assert!(on_own >= 1, "the tool's own driver never had a client");
    assert!(!own.exists(), "{} left behind", own.display());
    Ok(())
}

/// An archive whose control channel is `aeron:ipc` is reachable only through
/// its own driver, so with `--embedded` it is refused before any driver
/// starts, and says which flag to use instead.
#[test]
fn an_ipc_control_channel_is_refused_with_embedded_before_any_driver() -> TestResult {
    let attached = Fixture::start("ipc-refused")?;
    let own = scratch("ipc-refused-own");
    let dir = attached.dir.display().to_string();
    for args in [vec!["--aeron-dir", dir.as_str()], vec![]] {
        let start = Instant::now();
        let out = common::ergo_aeron_tools()
            .args(&args)
            .arg("--embedded")
            .arg("--embedded-dir")
            .arg(&own)
            .args(["--control", "aeron:ipc", "recordings"])
            .output()?;
        let err = text(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{err}");
        assert_eq!(err.trim_end().lines().count(), 1, "{err}");
        assert!(
            err.contains("aeron:ipc") && err.contains("--aeron-dir") && err.contains("--embedded"),
            "{err}"
        );
        assert!(start.elapsed() < Duration::from_secs(5), "{err}");
        assert!(!own.exists(), "a driver was started: {err}");
    }
    Ok(())
}
