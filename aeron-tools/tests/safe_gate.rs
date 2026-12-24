//! Safe mode refuses by what a call does, not by the flag that asked for it:
//! the calls that reach the live system (a driver of the tool's own, a
//! viewer, an archive client, a termination request) are refused once safe
//! mode is engaged, and every such call in the sources asks first.

#![cfg(feature = "cli")]

mod common;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use common::TestResult;
use common::driver::Fixture;
use ergo_aeron_tools::actions::{Outcome, Target, Terminate, request_termination, terminate};
use ergo_aeron_tools::embedded::{Embedded, Viewer};
use ergo_aeron_tools::safe::{self, Safe};
use ergo_aeron_tools::snapshot::pulse;
use ergo_aeron_tools::{ACTIONS, action_log, gate};
use ergo_aeron_tools::{now_ms, read};

/// The one test that engages safe mode, because it cannot be switched off
/// again in this process: everything here runs in order inside it.
#[test]
fn every_way_to_the_live_system_is_refused_once_safe_mode_is_on() -> TestResult {
    // A driver that would obey a termination request, started while the tool
    // may still start one.
    let asked = Arc::new(AtomicBool::new(false));
    let hook = Arc::clone(&asked);
    let fx = Fixture::start_with("safe-gate", move |ctx| {
        ctx.set_driver_termination_validator(Some(|_: &mut [u8]| true))?;
        ctx.set_driver_termination_hook(Some(move || hook.store(true, Ordering::SeqCst)))?;
        Ok(())
    })?;
    let previewed = pulse(&fx.dir)?;
    let token = previewed.confirm_token();
    let logs = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("safe-gate-{}", now_ms()));
    assert!(safe::allow("anything").is_ok(), "on before it was engaged");

    safe::engage(Safe::forced());

    let report = terminate(
        &Terminate {
            dir: &fx.dir,
            write: true,
            confirm: Some(&token),
            previewed,
            log: Some(&logs.join("terminate.log")),
            wait: Duration::from_millis(300),
        },
        || false,
        || {},
    );
    let Outcome::Refused(why) = &report.outcome else {
        return Err(format!("terminate was not refused: {:?}", report.outcome).into());
    };
    assert!(why.to_string().contains("safe mode"), "{why}");
    // The write itself asks too, for a caller that approved it another way.
    let action = ACTIONS.first().ok_or("no action")?;
    let target = Target::driver(&previewed);
    let approved = gate(action, true, Some(&target.token()), &target, &fx.dir)?;
    let (_, sent) = request_termination(action_log::intent(&logs.join("write.log"), approved)?);
    let why = sent.err().map(|e| e.to_string());
    assert!(why.is_some_and(|w| w.contains("safe mode")), "sent");
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        !asked.load(Ordering::SeqCst),
        "a request reached the driver"
    );

    let own = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("safe-gate-{}", now_ms()));
    let why = Embedded::start(&own).err().map(|e| e.to_string());
    assert!(why.is_some_and(|w| w.contains("safe mode")), "started");
    assert!(!own.exists(), "its directory was made");

    let viewer = Viewer::open(&fx.dir, "aeron:udp?endpoint=localhost:40123", 1, None);
    let why = viewer.err().map(|e| e.to_string());
    assert!(why.is_some_and(|w| w.contains("safe mode")), "joined");

    #[cfg(feature = "archive")]
    {
        use ergo_aeron_tools::archive::{Control, Online};
        let control = Control {
            channel: "aeron:ipc".into(),
            stream_id: 10,
            response: None,
        };
        let why = Online::connect(&fx.dir, &control, Duration::from_millis(500))
            .err()
            .map(|e| e.to_string());
        assert!(why.is_some_and(|w| w.contains("safe mode")), "attached");
    }

    let s = read(&fx.dir, now_ms())?;
    assert!(s.heartbeat_age_ms() < 2_000, "the driver stopped");
    Ok(())
}

/// The calls that attach to the live system or act on it.
/// `add_` also catches the `async_add_` form.
const CALLS: [&str; 16] = [
    "request_driver_termination(",
    "Aeron::new(",
    "Aeron::connect_default(",
    "Aeron::connect_dir(",
    "AeronDriver::new(",
    "AeronDriver::launch_embedded(",
    "add_subscription(",
    "add_subscription_with_handlers(",
    "add_publication(",
    "add_exclusive_publication(",
    "add_counter(",
    "add_static_counter(",
    // `AeronArchiveContext`'s two ways to connect.
    "async_connect(",
    ".connect(",
    "AeronArchiveContext::connect(",
    "AeronArchive::connect(",
];

/// The calls with no [`safe::allow`] before them in their own function, and
/// how many there are in each file: each is reached only through a call that
/// asks. A new one, or one more in the same file, fails the scan.
const EXEMPT: [(&str, &str, usize); 2] = [
    // The subscription of `Viewer::open`, which asks first.
    ("embedded.rs", "add_subscription(", 1),
    // A replay exists only on an `Online` session, which asked to connect.
    ("archive/replay.rs", "add_subscription(", 1),
];

/// The calls in `text`, as (line, call), that no `safe::allow(` before them
/// in their own function covers.
fn ungated(text: &str) -> Vec<(usize, &'static str)> {
    let mut out = Vec::new();
    let mut asked = false;
    for (n, line) in text.lines().enumerate() {
        let code = line.trim_start();
        if code.starts_with("//") {
            continue;
        }
        if code.split_whitespace().take(5).any(|w| w == "fn") {
            asked = false;
        }
        if code.contains("safe::allow(") {
            asked = true;
        }
        for call in CALLS {
            if code.contains(call) && !asked {
                out.push((n + 1, call));
            }
        }
    }
    out
}

/// A control for the scan below: a call that asks in one function does not
/// cover one in the next, and a comment is not a call.
#[test]
fn the_scan_counts_per_call_and_per_function() {
    let text = "fn a() {\n    safe::allow(\"x\");\n    Aeron::new(&c);\n}\n\
                fn b() {\n    // Aeron::new(&c);\n    Aeron::new(&c);\n    c.add_subscription(1);\n}\n";
    assert_eq!(
        ungated(text),
        [(7, "Aeron::new("), (8, "add_subscription(")]
    );
}

/// A control for the list of calls: each spelling that attaches is found once,
/// unless its function asked first, and a name that only looks like one is not.
#[test]
fn the_scan_finds_every_spelling_that_attaches() {
    for line in [
        "AeronContext::request_driver_termination(&d, &[])",
        "Aeron::new(&ctx)",
        "ergo_aeron::Aeron::connect_default()",
        "Aeron::connect_dir(dir)",
        "AeronDriver::new(&ctx)",
        "AeronDriver::launch_embedded(ctx)",
        "aeron.add_subscription(uri, 1, wait)",
        "aeron.async_add_subscription(uri, 1)",
        "aeron.add_subscription_with_handlers(uri, 1, a, b, wait)",
        "aeron.async_add_subscription_with_handlers(uri, 1, a, b)",
        "aeron.async_add_publication(uri, 1)",
        "aeron.async_add_exclusive_publication(uri, 1)",
        "aeron.add_counter(1, key, label, wait)",
        "aeron.async_add_counter(1, key, label)",
        "aeron.add_static_counter(1, key, label, 2, wait)",
        "aeron.async_add_static_counter(1, key, label, 2)",
        "ctx.async_connect()",
        "ctx.connect(timeout)",
        "AeronArchiveContext::connect(&ctx, timeout)",
        "AeronArchive::connect(&aeron, a, b, wait)",
    ] {
        let bare = format!("fn a() {{\n    {line}?;\n}}\n");
        assert_eq!(ungated(&bare).len(), 1, "{line}");
        let asked = format!("fn a() {{\n    safe::allow(\"x\")?;\n    {line}?;\n}}\n");
        assert!(ungated(&asked).is_empty(), "{line}");
    }
    for line in [
        "p.is_connected()",
        "self.reconnect(timeout)",
        "Online::connect(dir)",
        "s.connected(1)",
        "s.remove_subscription(id)",
        "ctx.add_available_counter_handler(f)",
    ] {
        let text = format!("fn a() {{\n    {line};\n}}\n");
        assert!(ungated(&text).is_empty(), "{line}");
    }
}

/// A new call to Aeron that attaches or acts must ask [`safe::allow`] first
/// in its own function, or be named in [`EXEMPT`]; this keeps a new flag or
/// key from slipping past.
#[test]
fn every_call_that_reaches_the_live_system_asks_first() -> TestResult {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![src.clone()];
    let mut found = std::collections::BTreeMap::<(String, &str), usize>::new();
    let mut all = 0;
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path)?;
                all += text
                    .lines()
                    .filter(|l| !l.trim_start().starts_with("//"))
                    .map(|l| CALLS.iter().filter(|c| l.contains(**c)).count())
                    .sum::<usize>();
                let name = path.strip_prefix(&src)?.to_string_lossy().into_owned();
                for (_, call) in ungated(&text) {
                    *found.entry((name.clone(), call)).or_default() += 1;
                }
            }
        }
    }
    assert!(all >= 7, "the scan found {all} calls: is it looking?");
    let expected: std::collections::BTreeMap<_, _> = EXEMPT
        .iter()
        .map(|&(file, call, n)| ((file.to_owned(), call), n))
        .collect();
    assert_eq!(
        found, expected,
        "calls to Aeron that attach or act with no safe::allow before them in their function"
    );
    Ok(())
}
