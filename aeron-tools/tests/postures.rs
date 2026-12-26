//! The top line always says what the tool is to the live system: PASSIVE
//! (files only, no Aeron client), CLIENT (an Aeron client is attached) or
//! EMBEDDED (a driver of its own); the mark flips when a client is attached
//! or detached, and `?` explains the modes and how to move between them.

#![cfg(feature = "tui")]

mod common;

use common::{BUILT, TestResult, healthy};
#[cfg(feature = "archive")]
use ergo_aeron_tools::archive::{Control, Status};
use ergo_aeron_tools::help;
use ergo_aeron_tools::monitor::{ClientState, Mode, Posture};
#[cfg(feature = "archive")]
use ergo_aeron_tools::tables::Table;
use ergo_aeron_tools::tui::draw;
use ergo_aeron_tools::{Action, Counter, KEYS, Key, KeyMap, Monitor, Snapshot, TABS, Tab};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

const PASSIVE: &str = "PASSIVE: files only, no Aeron client";

fn counter(id: i32, type_id: i32, value: i64, label: &str) -> Counter {
    Counter {
        id,
        type_id,
        value,
        label: label.into(),
        stream: None,
    }
}

/// A healthy driver with an archive in its counters, so `c` can ask.
fn with_archive() -> Snapshot {
    let mut s = healthy(10_000);
    s.counters.extend([
        counter(200, 101, 0, "Archive Errors - archiveId=42"),
        counter(
            201,
            113,
            7,
            "control-session: name=app version=1.54.4 - archiveId=42",
        ),
        counter(
            202,
            100,
            4096,
            "rec-pos: 4 55 1001 aeron:ipc - archiveId=42",
        ),
    ]);
    s
}

/// The whole screen as text, 246 columns wide so every mark is in words.
fn render(m: &Monitor) -> Result<String, Box<dyn std::error::Error>> {
    render_at(m, 246)
}

fn first_line(m: &Monitor) -> Result<String, Box<dyn std::error::Error>> {
    Ok(render(m)?.lines().next().unwrap_or_default().to_owned())
}

#[test]
fn a_run_with_no_client_says_passive_on_its_top_line() -> TestResult {
    let mut m = Monitor::new(BUILT);
    m.update(healthy(10_000));
    let top = first_line(&m)?;
    assert!(top.contains(PASSIVE), "{top}");
    assert!(
        !top.contains("CLIENT:") && !top.contains("EMBEDDED:"),
        "{top}"
    );
    assert_eq!(m.screen().posture, Posture::Passive);
    // Written in words, so it reads without colour.
    assert!(!top.contains("LIVE CLIENT"), "{top}");
    Ok(())
}

#[test]
fn the_embedded_mark_replaces_the_passive_one() -> TestResult {
    for mode in [Mode::Embedded, Mode::Both] {
        let mut m = Monitor::new(BUILT).with_mode(mode);
        m.update(healthy(10_000));
        let top = first_line(&m)?;
        assert!(
            top.contains("EMBEDDED: own driver, can slow a publisher"),
            "{top}"
        );
        assert!(!top.contains("PASSIVE:"), "{top}");
    }
    Ok(())
}

/// The mark goes by what the reader says of its session, not by the words of
/// its status line.
#[cfg(feature = "archive")]
#[test]
fn a_session_is_connected_or_not_however_its_status_line_is_worded() -> TestResult {
    let mut m = Monitor::new(BUILT);
    m.update(with_archive());
    m.key(Key::Char('c'));
    m.key(Key::Enter);
    let reworded = Status::connected(42, "0 recordings in archive 42");
    m.take_archive(Tab::Recordings, Table::default(), reworded);
    let top = first_line(&m)?;
    assert!(top.contains("CLIENT: connected to aeron:ipc"), "{top}");
    m.take_archive(
        Tab::Recordings,
        Table::default(),
        "archive 42 is not answering".into(),
    );
    let top = first_line(&m)?;
    assert!(top.contains("CLIENT: cannot connect to aeron:ipc"), "{top}");
    Ok(())
}

#[cfg(feature = "archive")]
#[test]
fn the_mark_flips_to_client_when_c_is_confirmed_and_back_when_it_is_detached() -> TestResult {
    let mut m = Monitor::new(BUILT);
    m.update(with_archive());
    assert!(first_line(&m)?.contains(PASSIVE));
    // Asking is not attaching.
    m.key(Key::Char('c'));
    assert!(first_line(&m)?.contains(PASSIVE), "{}", first_line(&m)?);
    m.key(Key::Enter);
    assert!(m.take_connect_request().is_some());
    // The session is being made: not yet "connected".
    let top = first_line(&m)?;
    assert!(
        top.contains("CLIENT: connecting to aeron:ipc as an Aeron client"),
        "{top}"
    );
    assert!(!top.contains("PASSIVE:"), "{top}");
    m.take_archive(Tab::Recordings, Table::default(), answered());
    let top = first_line(&m)?;
    assert!(
        top.contains("CLIENT: connected to aeron:ipc as an Aeron client"),
        "{top}"
    );
    // The same key asks to detach; Esc keeps the client.
    m.key(Key::Char('c'));
    let asking = render(&m)?;
    assert!(asking.contains("Detach the Aeron client"), "{asking}");
    m.key(Key::Esc);
    assert!(first_line(&m)?.contains("CLIENT:"));
    assert!(!m.take_disconnect_request());
    // Enter detaches, and the front end is told to close it.
    m.key(Key::F(12));
    m.key(Key::Enter);
    assert!(m.take_disconnect_request());
    assert!(!m.take_disconnect_request());
    // The mark stays CLIENT until the front end says the readers have ended:
    // one still connecting makes its client before it sees the stop.
    let top = first_line(&m)?;
    assert!(
        top.contains("CLIENT: detaching from aeron:ipc, closing its sessions"),
        "{top}"
    );
    assert!(!top.contains(PASSIVE), "{top}");
    // The key asks nothing while it closes, so no second client starts.
    m.key(Key::Char('c'));
    assert_eq!(m.screen().prompt, None);
    assert_eq!(m.take_connect_request(), None);
    m.client_closed();
    let top = first_line(&m)?;
    assert!(top.contains(PASSIVE), "{top}");
    // And the key asks for a channel again.
    m.key(Key::Char('c'));
    assert_eq!(m.screen().prompt.as_deref(), Some("aeron:ipc"));
    Ok(())
}

/// Show `tab`.
#[cfg(feature = "archive")]
fn select(m: &mut Monitor, tab: Tab) {
    if let Some(at) = TABS.iter().position(|t| t.tab == tab) {
        m.apply(Action::SelectTab(at));
    }
}

/// A `--control` run: an archive on another host, named by its own channel.
#[cfg(feature = "archive")]
fn given() -> Control {
    Control {
        channel: "aeron:udp?endpoint=10.0.0.5:8010".into(),
        stream_id: 10,
        response: None,
    }
}

/// What a connected reader's status line starts with.
#[cfg(feature = "archive")]
const ANSWERED: &str = "archive 42 on aeron:ipc stream 10: 0 recordings";

/// What a connected reader sends.
#[cfg(feature = "archive")]
fn answered() -> Status {
    Status::connected(42, ANSWERED)
}

/// The whole screen as text, `width` columns wide.
fn render_at(m: &Monitor, width: u16) -> Result<String, Box<dyn std::error::Error>> {
    let mut terminal = Terminal::new(TestBackend::new(width, 30))?;
    terminal.draw(|f| {
        draw(f, &m.screen());
    })?;
    let buffer = terminal.backend().buffer();
    Ok((0..30)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol().to_owned())
                .collect::<String>()
                + "\n"
        })
        .collect())
}

#[cfg(feature = "archive")]
#[test]
fn a_control_run_names_its_own_channel_and_says_connecting_until_the_archive_answers() -> TestResult
{
    let mut m = Monitor::new(BUILT)
        .with_archive_tabs(&[Tab::Recordings])
        .with_control(given());
    m.update(healthy(10_000));
    let top = first_line(&m)?;
    assert!(
        top.contains("CLIENT: connecting to aeron:udp?endpoint=10.0.0.5:8010 as an Aeron client"),
        "{top}"
    );
    assert!(!top.contains("aeron:ipc"), "{top}");
    // The session fails: said so, not "connected".
    m.take_archive(Tab::Recordings, Table::default(), "no answer".into());
    let top = first_line(&m)?;
    assert!(
        top.contains("CLIENT: cannot connect to aeron:udp?endpoint=10.0.0.5:8010"),
        "{top}"
    );
    m.take_archive(Tab::Recordings, Table::default(), answered());
    let top = first_line(&m)?;
    assert!(
        top.contains("CLIENT: connected to aeron:udp?endpoint=10.0.0.5:8010 as an Aeron client"),
        "{top}"
    );
    // The detach box names the same channel.
    m.key(Key::Char('c'));
    let asking = render(&m)?;
    assert!(asking.contains("Detach the Aeron client"), "{asking}");
    assert!(
        asking.contains("aeron:udp?endpoint=10.0.0.5:8010"),
        "{asking}"
    );
    assert!(!asking.contains("aeron:ipc"), "{asking}");
    Ok(())
}

#[cfg(feature = "archive")]
#[test]
fn a_failing_control_session_can_be_detached_and_c_attaches_again_afterwards() -> TestResult {
    let mut m = Monitor::new(BUILT)
        .with_archive_tabs(&[Tab::Recordings])
        .with_control(given());
    m.update(healthy(10_000));
    // The reader keeps failing, making a client on the live driver each try:
    // there is no archive in the counters to ask another channel of, so the
    // key offers the way out.
    m.take_archive(Tab::Recordings, Table::default(), "no answer".into());
    select(&mut m, Tab::Recordings);
    let hints = m.screen().hints;
    assert!(
        hints
            .iter()
            .any(|h| h.key == Key::Char('c') && h.does == "detach"),
        "{hints:?}"
    );
    m.key(Key::Char('c'));
    assert!(render(&m)?.contains("Detach the Aeron client"));
    m.key(Key::Enter);
    assert!(m.take_disconnect_request());
    m.client_closed();
    assert!(first_line(&m)?.contains(PASSIVE));
    // The book says the key asks for a channel again: with the run's own.
    m.key(Key::Char('c'));
    assert_eq!(
        m.screen().prompt.as_deref(),
        Some("aeron:udp?endpoint=10.0.0.5:8010")
    );
    m.key(Key::Enter);
    assert_eq!(m.take_connect_request(), Some(given()));
    assert!(first_line(&m)?.contains("CLIENT: connecting to aeron:udp?endpoint=10.0.0.5:8010"));
    Ok(())
}

#[cfg(feature = "archive")]
#[test]
fn an_embedded_run_with_a_client_marks_both_and_detaches_it() -> TestResult {
    let mut m = Monitor::new(BUILT)
        .with_mode(Mode::Embedded)
        .with_archive_tabs(&[Tab::Recordings])
        .with_control(Control {
            channel: "aeron:udp?endpoint=localhost:8010".into(),
            stream_id: 10,
            response: None,
        });
    m.update(healthy(10_000));
    m.take_archive(Tab::Recordings, Table::default(), answered());
    // Wide enough for both marks in words.
    let wide = render_at(&m, 240)?;
    let top = wide.lines().next().unwrap_or_default();
    assert!(
        top.contains("EMBEDDED: own driver, can slow a publisher"),
        "{top}"
    );
    assert!(
        top.contains("CLIENT: connected to aeron:udp?endpoint=localhost:8010"),
        "{top}"
    );
    assert!(matches!(
        m.screen().posture,
        Posture::EmbeddedClient {
            state: ClientState::Connected,
            ..
        }
    ));
    // Narrow, the short marks keep both.
    let narrow = render_at(&m, 100)?;
    let top = narrow.lines().next().unwrap_or_default();
    assert!(top.contains("EMBEDDED + CLIENT"), "{top}");
    // The key offers detach, and it works.
    select(&mut m, Tab::Recordings);
    let hints = m.screen().hints;
    assert!(
        hints
            .iter()
            .any(|h| h.key == Key::Char('c') && h.does == "detach"),
        "{hints:?}"
    );
    m.key(Key::Char('c'));
    assert!(render(&m)?.contains("Detach the Aeron client"));
    m.key(Key::Enter);
    assert!(m.take_disconnect_request());
    assert!(matches!(
        m.screen().posture,
        Posture::EmbeddedClient {
            state: ClientState::Closing,
            ..
        }
    ));
    m.client_closed();
    assert_eq!(m.screen().posture, Posture::Embedded);
    Ok(())
}

#[test]
fn the_footer_always_offers_the_keys() {
    for tab in 0..TABS.len() {
        let mut m = Monitor::new(BUILT);
        m.update(healthy(10_000));
        m.apply(Action::SelectTab(tab));
        let hints = m.screen().hints;
        assert!(
            hints
                .iter()
                .any(|h| h.key == Key::Char('?') && h.does == "keys"),
            "tab {tab}: {hints:?}"
        );
    }
}

#[test]
fn the_help_is_the_key_table_for_this_tab_and_never_drifts_from_it() {
    // Every key of the table has a help line on some tab.
    for b in KEYS {
        assert!(
            TABS.iter()
                .any(|t| help::keys(t.tab).iter().any(|l| l.action == b.action)),
            "{:?} has no help line",
            b.action
        );
    }
    // Every help line names keys that do what it says.
    for t in TABS {
        for line in help::keys(t.tab) {
            let binding = KEYS.iter().find(|b| b.action == line.action);
            assert!(binding.is_some(), "{:?} has no key", line.action);
            let mut map = KeyMap::default();
            let mut did = Vec::new();
            for seq in line.vim {
                for k in *seq {
                    did.extend(map.feed(*k));
                }
            }
            for k in line.plain {
                did.extend(map.feed(*k));
            }
            assert!(
                did.iter().all(|a| *a == line.action) && !did.is_empty(),
                "{:?} on {:?}: keys do {did:?}",
                line.action,
                t.tab
            );
        }
    }
    // Keys of another tab are not on this tab's page.
    let streams: Vec<_> = help::keys(Tab::Streams).iter().map(|l| l.action).collect();
    assert!(!streams.contains(&Action::Follow));
    assert!(!streams.contains(&Action::Zoom));
    let counters: Vec<_> = help::keys(Tab::Counters).iter().map(|l| l.action).collect();
    assert!(counters.contains(&Action::Follow));
    assert!(counters.contains(&Action::Mark));
}

#[test]
fn the_help_page_says_the_mode_and_how_to_move_between_modes() -> TestResult {
    let mut m = Monitor::new(BUILT);
    m.update(with_archive());
    m.apply(Action::Help);
    let page = render(&m)?;
    assert!(page.contains(PASSIVE), "{page}");
    let modes = help::modes(&Posture::Passive, false).join("\n");
    assert!(modes.contains("c (F12)"), "{modes}");
    assert!(modes.contains("ergo-aeron-tools --embedded"), "{modes}");
    let client = help::modes(
        &Posture::Client {
            to: "aeron:ipc".into(),
            state: ClientState::Connected,
        },
        false,
    )
    .join("\n");
    assert!(client.contains("detach"), "{client}");
    let embedded = help::modes(&Posture::Embedded, false).join("\n");
    assert!(embedded.contains("without --embedded"), "{embedded}");
    assert!(embedded.contains("To PASSIVE"), "{embedded}");
    // Safe mode: which are off.
    let safe = help::modes(&Posture::Passive, true).join("\n");
    assert!(safe.contains("Off in safe mode"), "{safe}");
    Ok(())
}

/// `--help` names the mode of every command: a new command without one fails.
#[test]
fn every_command_names_its_mode_in_its_help() {
    use clap::CommandFactory;
    let command = ergo_aeron_tools::cli::Args::command();
    for sub in command.get_subcommands().filter(|s| s.get_name() != "help") {
        let about = sub
            .get_long_about()
            .or_else(|| sub.get_about())
            .map(ToString::to_string)
            .unwrap_or_default();
        assert!(
            ["Mode: PASSIVE", "Mode: CLIENT", "Mode: EMBEDDED"]
                .iter()
                .any(|m| about.contains(m)),
            "`{}` does not say its mode: {about}",
            sub.get_name()
        );
    }
}
