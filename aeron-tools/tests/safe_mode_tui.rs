//! Safe mode in the terminal UI: the mark at the left of the top line (red
//! in production), `c` and `F12` refused in a box that says how to override,
//! the help that says why, and the warning before every tap in production.

#![cfg(feature = "tui")]

mod common;

use std::ffi::OsString;

use common::{BUILT, TestResult, healthy};
use ergo_aeron_tools::safe::{self, Safe};
use ergo_aeron_tools::tui::draw;
use ergo_aeron_tools::{Key, Monitor};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::Color;

/// Safe mode as the environment `env` and the host `host` would make it.
fn safe_for(env: &'static [(&'static str, &'static str)], host: &str) -> Option<Safe> {
    safe::detect(
        false,
        |name| {
            env.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| OsString::from(v))
        },
        host,
    )
}

fn monitor(safe: Option<Safe>) -> Monitor {
    let mut m = Monitor::new(BUILT).with_safe(safe);
    m.update(healthy(10_000));
    m
}

const PROD: &[(&str, &str)] = &[("ERGO_AERON_PROD", "eu-1")];
const FORCED: &[(&str, &str)] = &[("ERGO_AERON_SAFE", "1")];
const NAMED: &[(&str, &str)] = &[];

fn render(
    m: &Monitor,
    width: u16,
    height: u16,
) -> Result<(String, Terminal<TestBackend>), Box<dyn std::error::Error>> {
    let mut terminal = Terminal::new(TestBackend::new(width, height))?;
    terminal.draw(|f| {
        draw(f, &m.screen());
    })?;
    let buffer = terminal.backend().buffer();
    let text = (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol().to_owned())
                .collect::<String>()
                + "\n"
        })
        .collect();
    Ok((text, terminal))
}

#[test]
fn the_top_line_starts_with_the_mark_and_production_is_red() -> TestResult {
    let (text, terminal) = render(&monitor(safe_for(PROD, "box-1")), 80, 14)?;
    let first = text.lines().next().unwrap_or_default();
    assert!(
        first.starts_with("ergo-aeron-tools  [PROD SAFE: eu-1] (? why)  [READ ONLY]"),
        "{first}"
    );
    let buffer = terminal.backend().buffer();
    let mark_start = 18;
    // The first cell of the mark and its last: red behind, not just coloured.
    assert_eq!(buffer[(mark_start, 0)].bg, Color::Red);
    assert_eq!(buffer[(mark_start + 16, 0)].bg, Color::Red);
    assert_ne!(buffer[(0, 0)].bg, Color::Red);

    let (text, terminal) = render(&monitor(safe_for(FORCED, "box-1")), 80, 14)?;
    let first = text.lines().next().unwrap_or_default();
    assert!(
        first.starts_with("ergo-aeron-tools  [SAFE] (? why)  [READ ONLY]"),
        "{first}"
    );
    assert_ne!(terminal.backend().buffer()[(mark_start, 0)].bg, Color::Red);

    // A name that matched shows what matched.
    let named = safe::detect(
        false,
        |name| (name == "NODE_NAME").then(|| OsString::from("node-prod-3")),
        "pod-1",
    );
    let (text, _) = render(&monitor(named), 80, 14)?;
    assert!(
        text.contains("[PROD SAFE: NODE_NAME matched 'prod']"),
        "{text}"
    );
    // Off by default: nothing changes for a run that is not in safe mode.
    let (text, _) = render(&monitor(None), 80, 14)?;
    assert!(text.starts_with("ergo-aeron-tools  [READ ONLY]"), "{text}");
    let _ = NAMED;
    Ok(())
}

#[test]
fn c_and_f12_are_refused_in_a_box_that_says_how_to_override() -> TestResult {
    for key in [Key::Char('c'), Key::F(12)] {
        let mut m = monitor(safe_for(PROD, "box-1"));
        m.key(key);
        assert_eq!(m.take_connect_request(), None, "{key:?} connected");
        assert_eq!(m.screen().prompt, None);
        let (text, _) = render(&m, 80, 20)?;
        assert!(text.contains("safe mode is on"), "{text}");
        assert!(text.contains("c / F12"), "{text}");
        assert!(text.contains("restart without it"), "{text}");
        // The box has the keys: a key that would open help does nothing.
        m.key(Key::Char('?'));
        assert!(!m.screen().help);
        m.key(Key::Enter);
        assert_eq!(m.screen().popup, None);
        assert_eq!(m.take_connect_request(), None);
    }
    // The same in safe mode with no production mark, with its own override.
    let mut m = monitor(safe_for(FORCED, "box-1"));
    m.key(Key::Char('c'));
    let (text, _) = render(&m, 80, 20)?;
    assert!(
        text.contains("ERGO_AERON_SAFE is set in the environment"),
        "{text}"
    );
    Ok(())
}

#[test]
fn the_help_says_what_is_off_why_and_how_to_override() -> TestResult {
    let mut m = monitor(safe::detect(false, |_| None, "eu-prod-7"));
    m.key(Key::Char('?'));
    let (text, _) = render(&m, 90, 40)?;
    // The box wraps its lines: compare the words, not where they broke.
    let flat = text
        .replace(['│', '┌', '┐', '└', '┘', '─'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    for wanted in [
        "[PROD SAFE: host name matched 'prod']",
        "Off: driver terminate, --write, --embedded, --control",
        "host name matched 'prod'",
        "restart with ERGO_AERON_PROD_PATTERNS=",
        "ERGO_AERON_PROD_PATTERNS= kubectl aeron",
    ] {
        assert!(flat.contains(wanted), "no {wanted:?} in:\n{text}");
    }
    Ok(())
}

#[test]
fn production_asks_before_every_tap_and_remembers_nothing() -> TestResult {
    let mut m = monitor(safe_for(PROD, "box-1"));
    for round in 0..3 {
        assert!(
            m.warn_before_tap("stream 1001 of the driver in /dev/shm/aeron"),
            "{round}"
        );
        let (text, _) = render(&m, 80, 20)?;
        for wanted in [
            "Production",
            "stream 1001",
            "no Aeron client",
            "Enter",
            "Esc",
        ] {
            assert!(text.contains(wanted), "no {wanted:?} in:\n{text}");
        }
        assert_eq!(m.take_tap_answer(), None, "answered unasked");
        m.key(if round == 1 { Key::Enter } else { Key::Esc });
        assert_eq!(m.take_tap_answer(), Some(round == 1), "{round}");
        assert_eq!(m.take_tap_answer(), None);
        assert_eq!(m.screen().popup, None);
    }
    // Only production asks: safe mode alone, and no safe mode, read at once.
    for safe in [safe_for(FORCED, "box-1"), None] {
        let mut m = monitor(safe);
        assert!(!m.warn_before_tap("stream 1"));
        assert_eq!(m.screen().popup, None);
    }
    Ok(())
}
