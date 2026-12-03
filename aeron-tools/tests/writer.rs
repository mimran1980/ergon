//! W12, W14 and the terminal's writer flow: the confirm flow lives in the
//! core (T21), the terminal only draws it. A write leaves the core only after
//! the exact token is typed, and goes through the same gate and action log as
//! the command line's.

#![cfg(feature = "tui")]

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use common::driver::Fixture;
use common::{BUILT, TestResult};
use ergo_aeron_tools::actions::{Outcome, Report, TERMINATE, Target, request_digest};
use ergo_aeron_tools::snapshot::pulse;
use ergo_aeron_tools::tui::{Regions, draw};
use ergo_aeron_tools::writer::{InFlight, Request, View, Writes};
use ergo_aeron_tools::{Action, Key, Monitor, Refusal, TABS, Tab, gate, now_ms, read};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

fn allowing(name: &str) -> Result<(Fixture, Arc<AtomicUsize>), Box<dyn std::error::Error>> {
    let asked = Arc::new(AtomicUsize::new(0));
    let hook = Arc::clone(&asked);
    let fx = Fixture::start_with(name, move |ctx| {
        ctx.set_driver_termination_validator(Some(|_: &mut [u8]| true))?;
        ctx.set_driver_termination_hook(Some(move || {
            hook.fetch_add(1, Ordering::SeqCst);
        }))?;
        Ok(())
    })?;
    Ok((fx, asked))
}

fn log_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("writer-{name}-{}/actions.log", std::process::id()))
}

fn tab(tab: Tab) -> Action {
    Action::SelectTab(TABS.iter().position(|t| t.tab == tab).unwrap_or(0))
}

/// A monitor of the driver in `dir` on its Driver tab, with writes on.
fn writing(dir: &Path, log: &Path) -> Result<Monitor, Box<dyn std::error::Error>> {
    let mut m = Monitor::new(BUILT).with_writes(Writes {
        dir: dir.to_path_buf(),
        log: Some(log.to_path_buf()),
        wait: Duration::from_millis(300),
    });
    m.update(read(dir, now_ms())?);
    m.apply(tab(Tab::Driver));
    Ok(m)
}

fn type_text(m: &mut Monitor, text: &str) {
    for c in text.chars() {
        m.key(Key::Char(c));
    }
}

/// The confirm box's typed text and its "does not match" flag.
fn typed(m: &Monitor) -> Option<(String, bool)> {
    match m.screen().writer {
        Some(View::Confirm { typed, wrong, .. }) => Some((typed, wrong)),
        _ => None,
    }
}

/// Open the menu, then the one action in it.
fn open_confirm(m: &mut Monitor) {
    m.key(Key::Char('a'));
    m.key(Key::Enter);
}

#[test]
fn without_write_the_action_key_only_says_so() -> TestResult {
    let (fx, asked) = allowing("writer-read-only")?;
    let mut m = Monitor::new(BUILT);
    m.update(read(&fx.dir, now_ms())?);
    m.apply(tab(Tab::Driver));
    for key in [Key::Char('a'), Key::F(2)] {
        m.key(key);
        let s = m.screen();
        assert!(!s.write);
        assert_eq!(s.writer, None);
        assert!(
            s.status.contains("read-only: start with --write"),
            "{}",
            s.status
        );
        m.key(Key::Enter);
        assert!(m.take_write().is_none());
        m.key(Key::Esc);
    }
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    Ok(())
}

#[test]
fn w12_only_the_exact_token_sends_and_only_once() -> TestResult {
    let (fx, asked) = allowing("writer-flow")?;
    let log = log_path("flow");
    let token = pulse(&fx.dir)?.confirm_token();
    let mut m = writing(&fx.dir, &log)?;
    assert!(m.screen().write);

    m.key(Key::Char('a'));
    let Some(View::Menu { items, selected }) = m.screen().writer else {
        return Err(format!("no menu: {:?}", m.screen().writer).into());
    };
    assert_eq!(selected, 0);
    assert_eq!(items.len(), 1, "{items:?}");
    assert!(items[0].contains("driver terminate"), "{items:?}");
    assert!(items[0].contains("not reversible"), "{items:?}");

    m.key(Key::Enter);
    let Some(View::Confirm {
        lines,
        token: shown,
        ..
    }) = m.screen().writer
    else {
        return Err("no confirm box".into());
    };
    assert_eq!(shown, token);
    let text = lines.join("\n");
    assert!(text.contains("DriverTool terminate"), "{text}");
    assert!(
        text.contains(&format!("--write --confirm {token}")),
        "{text}"
    );

    // Keys that move, quit or switch tabs elsewhere are only text here, and
    // the mouse does nothing.
    type_text(&mut m, "qjgt?");
    m.apply(Action::SelectTab(0));
    m.apply(Action::Click(0));
    assert_eq!(typed(&m), Some(("qjgt?".into(), false)));
    assert!(!m.quit());
    assert_eq!(m.tab(), Tab::Driver);

    // A wrong token keeps the box open and sends nothing.
    m.key(Key::Enter);
    assert_eq!(typed(&m), Some(("qjgt?".into(), true)));
    assert!(m.take_write().is_none());
    for _ in 0..5 {
        m.key(Key::Backspace);
    }
    // All but the last character, and one character too many.
    type_text(&mut m, &token[..token.len() - 1]);
    m.key(Key::Enter);
    assert!(m.take_write().is_none());
    type_text(&mut m, &token[token.len() - 1..]);
    m.key(Key::Char('0'));
    m.key(Key::Enter);
    assert!(m.take_write().is_none());

    // Esc cancels; what was typed is gone.
    m.key(Key::Esc);
    assert_eq!(m.screen().writer, None);
    assert!(m.take_write().is_none());
    open_confirm(&mut m);
    assert_eq!(typed(&m), Some((String::new(), false)));
    m.key(Key::Enter);
    assert!(m.take_write().is_none());
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    assert!(!log.exists());

    // The right token: one request, once.
    type_text(&mut m, &token);
    m.key(Key::Enter);
    let request: Request = m.take_write().ok_or("nothing to send")?;
    assert!(m.take_write().is_none());
    m.key(Key::Enter);
    assert!(m.take_write().is_none());
    // Only one write at a time.
    m.key(Key::Char('a'));
    assert!(m.screen().status.contains("in flight"));
    assert!(!matches!(m.screen().writer, Some(View::Menu { .. })));

    let report = request.run(|| false, || {});
    m.write_done(&report);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    // The test driver's hook records the request and runs on: unconfirmed.
    assert!(
        matches!(report.outcome, Outcome::Unconfirmed(_)),
        "{report:?}"
    );
    let Some(View::Result { text }) = m.screen().writer else {
        return Err("no result line".into());
    };
    assert!(text.starts_with("unknown:"), "{text}");
    assert!(text.contains(&log.display().to_string()), "{text}");
    assert_eq!(std::fs::read_to_string(&log)?.lines().count(), 2);
    // The line is dismissed with Esc, which does not quit.
    m.key(Key::Esc);
    assert_eq!(m.screen().writer, None);
    assert!(!m.quit());
    Ok(())
}

#[test]
fn a_driver_that_restarted_under_the_preview_is_not_asked() -> TestResult {
    let (fx, first) = allowing("writer-restart")?;
    let log = log_path("restart");
    let token = pulse(&fx.dir)?.confirm_token();
    let mut m = writing(&fx.dir, &log)?;
    open_confirm(&mut m);
    drop(fx);
    std::thread::sleep(Duration::from_millis(5));
    // Another driver in the same directory.
    let (fx, second) = allowing("writer-restart")?;
    type_text(&mut m, &token);
    m.key(Key::Enter);
    let report = m
        .take_write()
        .ok_or("nothing to send")?
        .run(|| false, || {});
    assert!(
        matches!(report.outcome, Outcome::Refused(Refusal::Changed { .. })),
        "{report:?}"
    );
    m.write_done(&report);
    let Some(View::Result { text }) = m.screen().writer else {
        return Err("no result line".into());
    };
    assert!(text.starts_with("refused:"), "{text}");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        first.load(Ordering::SeqCst) + second.load(Ordering::SeqCst),
        0
    );
    assert!(!log.exists());
    drop(fx);
    Ok(())
}

#[test]
fn the_write_runs_off_the_draw_thread_and_is_logged_even_on_quit() -> TestResult {
    let fx = Fixture::start("writer-thread")?;
    let log = log_path("thread");
    let token = pulse(&fx.dir)?.confirm_token();
    let mut m = Monitor::new(BUILT).with_writes(Writes {
        dir: fx.dir.clone(),
        log: Some(log.clone()),
        // Far longer than the test: only a stop ends the wait.
        wait: Duration::from_secs(600),
    });
    m.update(read(&fx.dir, now_ms())?);
    m.apply(tab(Tab::Driver));
    open_confirm(&mut m);
    type_text(&mut m, &token);
    m.key(Key::Enter);
    let mut flight = InFlight::default();
    let started = Instant::now();
    flight.pump(&mut m);
    assert!(started.elapsed() < Duration::from_secs(5), "pump blocked");
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        flight.pump(&mut m);
        let Some(View::Result { text }) = m.screen().writer else {
            return Err("no waiting line".into());
        };
        assert!(text.starts_with("waiting:"), "{text}");
        if text.contains("requested") {
            break;
        }
        assert!(Instant::now() < until, "never sent: {text}");
        std::thread::sleep(Duration::from_millis(10));
    }
    let last = flight.finish().ok_or("no result on quit")?;
    assert!(last.contains("not confirmed"), "{last}");
    assert!(last.contains(&log.display().to_string()), "{last}");
    assert_eq!(std::fs::read_to_string(&log)?.lines().count(), 2);
    assert!(flight.finish().is_none());
    Ok(())
}

#[test]
fn only_the_driver_tab_offers_terminate() -> TestResult {
    let fx = Fixture::start("writer-tabs")?;
    let log = log_path("tabs");
    let mut m = writing(&fx.dir, &log)?;
    for info in TABS.iter().filter(|t| t.tab != Tab::Driver) {
        m.apply(tab(info.tab));
        if m.tab() != info.tab {
            continue; // an archive tab without its source is not shown
        }
        m.key(Key::Char('a'));
        assert_eq!(m.screen().writer, None, "{:?}", info.tab);
        assert!(
            m.screen().status.contains("no write actions"),
            "{:?}",
            info.tab
        );
    }
    // With no driver to read there is nothing to preview.
    let mut m = Monitor::new(BUILT).with_writes(Writes {
        dir: log_path("no-driver"),
        log: Some(log),
        wait: Duration::ZERO,
    });
    m.apply(tab(Tab::Driver));
    open_confirm(&mut m);
    assert!(!matches!(m.screen().writer, Some(View::Confirm { .. })));
    assert!(
        m.screen().status.contains("cannot read"),
        "{}",
        m.screen().status
    );
    Ok(())
}

fn render(
    m: &Monitor,
    width: u16,
    height: u16,
) -> Result<(String, Regions), Box<dyn std::error::Error>> {
    let mut terminal = Terminal::new(TestBackend::new(width, height))?;
    let mut regions = Regions::default();
    terminal.draw(|f| regions = draw(f, &m.screen()))?;
    let buffer = terminal.backend().buffer();
    let text = (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol().to_owned())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    Ok((text, regions))
}

#[test]
fn the_terminal_draws_the_mode_the_menu_the_preview_and_the_box() -> TestResult {
    let fx = Fixture::start("writer-draw")?;
    let log = log_path("draw");
    let token = pulse(&fx.dir)?.confirm_token();
    let mut m = writing(&fx.dir, &log)?;
    let (text, regions) = render(&m, 100, 30)?;
    assert!(
        text.contains("[WRITE]") && !text.contains("[READ ONLY]"),
        "{text}"
    );
    assert!(!regions.modal);

    m.key(Key::Char('a'));
    let (text, regions) = render(&m, 100, 30)?;
    assert!(text.contains("driver terminate"), "{text}");
    assert!(text.contains("not reversible"), "{text}");
    assert!(regions.modal, "the mouse must not reach under the menu");

    m.key(Key::Enter);
    type_text(&mut m, "12@");
    // A narrow, short terminal still shows the token to type and the box.
    for (width, height) in [(100, 30), (60, 16)] {
        let (text, regions) = render(&m, width, height)?;
        assert!(text.contains(&token), "{width}x{height}: {text}");
        assert!(text.contains("> 12@_"), "{width}x{height}: {text}");
        assert!(text.contains("Enter"), "{width}x{height}: {text}");
        assert!(regions.modal);
    }
    m.key(Key::Enter);
    let (text, _) = render(&m, 100, 30)?;
    assert!(text.contains("does not match"), "{text}");

    // The result line shows the whole of a long log path.
    m.key(Key::Esc);
    let deep = PathBuf::from(format!("/{}/actions.log", "deep-directory/".repeat(8)));
    m.write_done(&Report {
        outcome: Outcome::Unconfirmed("still running ".repeat(12)),
        log: Some(deep.clone()),
        log_failure: None,
    });
    let compact = |s: &str| s.split_whitespace().collect::<String>();
    for (width, height) in [(100, 30), (60, 20)] {
        let (text, regions) = render(&m, width, height)?;
        assert!(
            compact(&text).contains(&compact(&deep.display().to_string())),
            "{width}x{height}: {text}"
        );
        assert!(!regions.modal, "a result line takes no input");
    }
    Ok(())
}

#[test]
fn w14_the_request_digest_is_stable_and_every_field_counts() -> TestResult {
    let command = ["recording", "start"];
    let fields = [
        ("channel", "aeron:udp?endpoint=localhost:20121"),
        ("stream", "10"),
        ("source", "remote"),
        ("auto-stop", "false"),
    ];
    // FNV-1a 32 over each part with its length first, worked out outside
    // Rust: the same on every run and platform.
    let digest = request_digest(&command, &fields);
    assert_eq!(digest, 0xd48a_a11c, "{digest:#010x}");
    let changed = [
        (0, "channel", "aeron:udp?endpoint=localhost:20122"),
        (1, "stream", "11"),
        (2, "source", "local"),
        (3, "auto-stop", "true"),
        (3, "autostop", "false"),
    ];
    for (at, name, value) in changed {
        let mut other = fields;
        other[at] = (name, value);
        assert_ne!(request_digest(&command, &other), digest, "{name}={value}");
    }
    assert_ne!(request_digest(&["recording", "extend"], &fields), digest);
    assert_ne!(request_digest(&command, &fields[..3]), digest);
    // Text moved from one field to its neighbour is another request.
    assert_ne!(
        request_digest(&command, &[("a", "bc")]),
        request_digest(&command, &[("ab", "c")])
    );

    // A token from a dry run of another request confirms nothing.
    let new = |digest| Target::NewRequest {
        digest,
        archive_id: 77,
    };
    assert_eq!(new(0xab).token(), "NEW-000000ab@77");
    let start = ergo_aeron_tools::ActionInfo {
        command: &["recording", "start"],
        tokens: &[ergo_aeron_tools::actions::TokenKind::NewRequest],
        ..TERMINATE
    };
    let other = new(request_digest(&command, &fields[..3])).token();
    assert!(matches!(
        gate(
            &start,
            true,
            Some(&other),
            &new(digest),
            Path::new("unused")
        ),
        Err(Refusal::Mismatch { .. })
    ));
    gate(
        &start,
        true,
        Some(&new(digest).token()),
        &new(digest),
        Path::new("unused"),
    )?;
    Ok(())
}

#[test]
fn every_target_has_its_token_form() {
    for (target, token) in [
        (
            Target::Driver {
                pid: 1,
                start_ms: 9,
            },
            "1@9",
        ),
        (
            Target::Recording {
                id: 4,
                archive_id: 77,
            },
            "4@77",
        ),
        (
            Target::Recordings {
                src: 4,
                dst: 5,
                archive_id: 77,
            },
            "4:5@77",
        ),
        (
            Target::ArchiveObject {
                id: -3,
                archive_id: 77,
            },
            "-3@77",
        ),
    ] {
        assert_eq!(target.token(), token);
    }
}

/// Confirm `driver terminate` of the driver in `dir`, ready to be taken.
fn confirmed(dir: &Path, log: &Path) -> Result<Monitor, Box<dyn std::error::Error>> {
    let token = pulse(dir)?.confirm_token();
    let mut m = writing(dir, log)?;
    open_confirm(&mut m);
    type_text(&mut m, &token);
    m.key(Key::Enter);
    Ok(m)
}

/// Wait for the driver to have been asked once, then a little longer.
fn asked_once(asked: &AtomicUsize) {
    let until = Instant::now() + Duration::from_secs(5);
    while asked.load(Ordering::SeqCst) == 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

#[test]
fn a_cloned_confirmation_runs_only_once() -> TestResult {
    let (fx, asked) = allowing("writer-clone")?;
    let log = log_path("clone");
    let mut m = confirmed(&fx.dir, &log)?;
    // A cloned monitor holds the same confirmation, as a cloned request does.
    let mut copy = m.clone();
    let first = m.take_write().ok_or("nothing to send")?;
    let cloned = first.clone();
    let monitor_copy = copy.take_write().ok_or("no copy")?;
    let report = first.run(|| false, || {});
    assert!(
        matches!(report.outcome, Outcome::Unconfirmed(_)),
        "{report:?}"
    );
    for again in [cloned, monitor_copy] {
        let report = again.run(|| false, || {});
        let Outcome::Refused(why) = &report.outcome else {
            return Err(format!("ran again: {report:?}").into());
        };
        assert!(why.to_string().contains("already used"), "{why}");
        assert_eq!(report.log, None);
    }
    asked_once(&asked);
    assert_eq!(std::fs::read_to_string(&log)?.lines().count(), 2);
    Ok(())
}

#[test]
fn no_second_write_starts_while_one_is_running() -> TestResult {
    let (fx, asked) = allowing("writer-busy")?;
    let log = log_path("busy");
    let second_log = log_path("busy-second");
    let mut first = confirmed(&fx.dir, &log)?;
    let mut second = confirmed(&fx.dir, &second_log)?;
    let mut flight = InFlight::default();
    flight.pump(&mut first);
    flight.pump(&mut second);
    let Some(View::Result { text }) = second.screen().writer else {
        return Err("no result line".into());
    };
    assert!(text.starts_with("refused:"), "{text}");
    assert!(text.contains("already running"), "{text}");
    asked_once(&asked);
    // The first write is still the one in flight.
    let last = flight.finish().ok_or("the first write was lost")?;
    assert!(last.contains(&log.display().to_string()), "{last}");
    assert!(!second_log.exists());
    Ok(())
}

#[test]
fn a_quit_between_the_confirm_and_the_send_sends_nothing() -> TestResult {
    let (fx, asked) = allowing("writer-cancel")?;
    let log = log_path("cancel");
    let request = confirmed(&fx.dir, &log)?
        .take_write()
        .ok_or("nothing to send")?;
    let mut sent = false;
    // `stop` is what the screen closing, or a signal, sets.
    let report = request.run(|| true, || sent = true);
    assert!(!sent);
    let Outcome::Refused(why) = &report.outcome else {
        return Err(format!("sent anyway: {report:?}").into());
    };
    let words = "cancelled before sending; nothing was sent";
    assert_eq!(why.to_string(), words);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    // The intent line was written first, so its end is written too.
    let text = std::fs::read_to_string(&log)?;
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert!(lines[0].contains("\"phase\":\"intent\""), "{text}");
    assert!(lines[1].contains(words), "{text}");
    Ok(())
}

#[test]
fn esc_while_a_write_is_waiting_does_not_quit() -> TestResult {
    let fx = Fixture::start("writer-esc")?;
    let mut m = confirmed(&fx.dir, &log_path("esc"))?;
    // Taken and not run: the write stays waiting.
    assert!(m.take_write().is_some());
    for key in [Key::Esc, Key::Esc, Key::Char('q'), Key::Left] {
        m.key(key);
        assert!(!m.quit(), "{key:?} quit while the write was waiting");
    }
    assert!(matches!(m.screen().writer, Some(View::Result { .. })));
    // Once it has ended: Esc clears the line, then quits as before.
    m.write_done(&Report {
        outcome: Outcome::Done("stopped".into()),
        log: None,
        log_failure: None,
    });
    m.key(Key::Esc);
    assert!(!m.quit());
    m.key(Key::Esc);
    assert!(m.quit());
    Ok(())
}

#[test]
fn no_write_is_offered_on_the_tools_own_driver() -> TestResult {
    let fx = Fixture::start("writer-own")?;
    let other = Fixture::start("writer-not-own")?;
    let link = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("writer-own-link-{}", std::process::id()));
    std::os::unix::fs::symlink(&fx.dir, &link)?;
    let beside = |dir: &Path, own: &Path| -> Result<Monitor, Box<dyn std::error::Error>> {
        let writes = Writes {
            dir: dir.to_path_buf(),
            log: Some(log_path("own")),
            wait: Duration::ZERO,
        };
        let mut m = Monitor::new(BUILT).with_writes_beside(writes, own);
        m.update(read(&fx.dir, now_ms())?);
        m.apply(tab(Tab::Driver));
        m.key(Key::Char('a'));
        Ok(m)
    };
    let missing = link.join("no-such-directory");
    // The same directory under either name, or one that cannot be compared.
    for (dir, own) in [
        (&fx.dir, &fx.dir),
        (&link, &fx.dir),
        (&fx.dir, &link),
        (&fx.dir, &missing),
    ] {
        let s = beside(dir, own)?.screen();
        assert_eq!(s.writer, None, "{dir:?} {own:?}");
        assert!(!s.write, "{dir:?} {own:?}");
        assert!(s.status.contains("no writes to"), "{}", s.status);
    }
    // Another driver (--aeron-dir) is offered as before.
    let s = beside(&other.dir, &fx.dir)?.screen();
    assert!(s.write);
    assert!(matches!(s.writer, Some(View::Menu { .. })), "{}", s.status);
    Ok(())
}
