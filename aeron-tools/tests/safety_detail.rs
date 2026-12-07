//! The Streams detail reads a stream's log metadata and nothing else, which
//! is why it needs no warning before it, as a tap of the messages does: no
//! message is read, nothing larger than the header is kept, and the file is
//! closed again.

#![cfg(all(feature = "cli", any(target_os = "linux", target_os = "macos")))]

mod common;

use std::ffi::OsString;
use std::time::{Duration, Instant};

use common::TestResult;
use common::driver::{Fixture, now_ms};
use ergo_aeron_tools::log::stream_fields;
use ergo_aeron_tools::safe;
use ergo_aeron_tools::{Action, Monitor, TABS, Tab};
use rusteron_client::Handlers;

/// The files this process holds open or mapped.
#[cfg(target_os = "linux")]
fn held() -> std::io::Result<String> {
    let pid = std::process::id();
    let mut all = std::fs::read_to_string(format!("/proc/{pid}/maps"))?;
    for fd in std::fs::read_dir(format!("/proc/{pid}/fd"))? {
        if let Ok(to) = std::fs::read_link(fd?.path()) {
            all.push_str(&to.to_string_lossy());
            all.push('\n');
        }
    }
    Ok(all)
}

#[cfg(target_os = "macos")]
fn held() -> std::io::Result<String> {
    let out = std::process::Command::new("lsof")
        .args(["-p", &std::process::id().to_string(), "-Fn"])
        .output()?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The lines of [`held`] that name a log file under `dir`.
fn logs(dir: &str) -> std::io::Result<Vec<String>> {
    Ok(held()?
        .lines()
        .filter(|l| l.contains(dir) && l.contains(".logbuffer"))
        .map(str::to_owned)
        .collect())
}

#[test]
fn the_streams_detail_keeps_the_header_only_and_holds_no_file() -> TestResult {
    let fx = Fixture::start("detail-header")?;
    let (_ctx, aeron) = fx.client()?;
    let uri = c"aeron:ipc?term-length=65536";
    let _sub = aeron.add_subscription(
        uri,
        4101,
        Handlers::NONE,
        Handlers::NONE,
        Duration::from_secs(5),
    )?;
    let p = aeron.add_publication(uri, 4101, Duration::from_secs(5))?;
    let message = [b"SECRET-PAYLOAD-".as_slice(), &[b'x'; 4000]].concat();
    let until = Instant::now() + Duration::from_secs(5);
    let mut sent = 0;
    while sent < 8 && Instant::now() < until {
        if p.offer(&message).is_ok() {
            sent += 1;
        }
    }
    assert_eq!(sent, 8, "the messages were not published");
    fx.wait_for(|s| {
        s.counters
            .iter()
            .any(|c| c.type_id == 12 && c.value > 8 * 4000)
    })?;
    let snapshot = ergo_aeron_tools::read(&fx.dir, now_ms())?;
    let dir = fx.dir.canonicalize()?.display().to_string();
    let before = logs(&dir)?;

    let fields = stream_fields(&snapshot, 4101, p.session_id());
    let text = format!("{fields:?}");
    assert!(fields.len() <= 10, "{text}");
    assert!(text.len() < 2048, "{} bytes: {text}", text.len());
    assert!(
        !text.contains("SECRET"),
        "message bytes in the detail: {text}"
    );
    assert!(
        fields.iter().any(|(k, _)| k == "term length"),
        "no header read: {text}"
    );

    // The test's own driver and client hold the log mapped, so what counts
    // is that the read added nothing to what was held before it.
    let after = logs(&dir)?;
    assert_eq!(after, before, "the read left a log file held");

    // The same through the screen's own path: the Streams detail of a
    // production run shows the header and reads no message.
    let safe = safe::detect(
        false,
        |name| (name == "ERGO_AERON_PROD").then(|| OsString::from("eu-1")),
        "box-1",
    );
    let mut m = Monitor::new(common::BUILT).with_safe(safe);
    m.update(snapshot);
    let at = TABS
        .iter()
        .position(|t| t.tab == Tab::Streams)
        .ok_or("no Streams tab")?;
    m.apply(Action::SelectTab(at));
    m.apply(Action::Open);
    let shown: String = m
        .screen()
        .detail
        .unwrap_or_default()
        .iter()
        .map(|(k, v)| [k.as_str(), ": ", v, "\n"].concat())
        .collect();
    assert!(
        !shown.contains("SECRET") && !shown.contains("53 45 43 52 45 54"),
        "message bytes in the detail: {shown}"
    );
    assert!(shown.contains("term length"), "no header read: {shown}");
    assert!(shown.contains("not read in production"), "{shown}");
    assert_eq!(logs(&dir)?, before, "the detail left a log file held");
    Ok(())
}
