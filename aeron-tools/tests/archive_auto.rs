//! An archive seen in the attached driver's counters: the Recordings tab shows
//! what the counters hold, with no client, and a key (never anything else)
//! asks for the control session.

#![cfg(feature = "tui")]

mod common;

use common::{BUILT, TestResult, healthy};
use ergo_aeron_tools::archive::Control;
use ergo_aeron_tools::monitor::Mode;
use ergo_aeron_tools::tui::draw;
use ergo_aeron_tools::{Action, Counter, Key, Monitor, Snapshot, TABS, Tab};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

fn counter(id: i32, type_id: i32, value: i64, label: &str) -> Counter {
    Counter {
        id,
        type_id,
        value,
        label: label.into(),
        stream: None,
    }
}

/// A healthy driver with an archive recording stream 1001 session 55.
fn with_archive(taken_ms: i64) -> Snapshot {
    let mut s = healthy(taken_ms);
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

fn monitor(s: Snapshot) -> Monitor {
    let mut m = Monitor::new(BUILT);
    m.update(s);
    m
}

fn select(m: &mut Monitor, tab: Tab) {
    if let Some(at) = TABS.iter().position(|t| t.tab == tab) {
        m.apply(Action::SelectTab(at));
    }
}

fn type_text(m: &mut Monitor, text: &str) {
    for c in text.chars() {
        m.key(Key::Char(c));
    }
}

fn render(m: &Monitor) -> Result<String, Box<dyn std::error::Error>> {
    render_at(m, 160)
}

fn render_at(m: &Monitor, width: u16) -> Result<String, Box<dyn std::error::Error>> {
    let mut terminal = Terminal::new(TestBackend::new(width, 14))?;
    terminal.draw(|f| {
        draw(f, &m.screen());
    })?;
    let buffer = terminal.backend().buffer();
    Ok((0..14)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol().to_owned())
                .collect::<String>()
                + "\n"
        })
        .collect())
}

fn ipc() -> Control {
    Control {
        channel: "aeron:ipc".into(),
        stream_id: 10,
        response: None,
    }
}

#[test]
fn without_archive_counters_nothing_changes_and_the_key_does_nothing() {
    let mut s = healthy(10_000);
    // A persistent subscription's counters (114 to 117) are a client's, not an archive's.
    s.counters
        .push(counter(300, 114, 12, "persistent subscription state"));
    let mut m = monitor(s);
    assert!(!m.screen().tabs.contains(&Tab::Recordings));
    let before = m.screen();
    m.key(Key::Char('c'));
    m.key(Key::F(12));
    assert_eq!(m.take_connect_request(), None);
    assert_eq!(m.screen(), before);
}

#[test]
fn archive_counters_show_a_counters_only_recordings_tab_and_never_connect() {
    let mut m = Monitor::new(BUILT);
    for i in 0..5 {
        m.update(with_archive(10_000 + i * 1000));
        assert_eq!(m.take_connect_request(), None, "connected by itself");
    }
    assert!(m.screen().tabs.contains(&Tab::Recordings));
    assert!(
        m.screen().status.contains("archive 42 detected"),
        "{}",
        m.screen().status
    );
    select(&mut m, Tab::Recordings);
    let s = m.screen();
    assert_eq!(s.tab, Some(Tab::Recordings));
    assert_eq!(
        s.table.columns,
        [
            "recording",
            "archive",
            "stream",
            "session",
            "rec pos",
            "source pos",
            "lag"
        ]
    );
    assert_eq!(s.table.rows, [["4", "42", "1001", "55", "4096", "-", "-"]]);
    assert!(s.messages.contains("counters only"), "{}", s.messages);
    assert!(s.messages.contains("aeron:ipc stream 10"), "{}", s.messages);
    assert_eq!(m.take_connect_request(), None);
}

#[test]
fn the_key_asks_once_for_the_local_control_channel() {
    for key in [Key::Char('c'), Key::F(12)] {
        let mut m = monitor(with_archive(10_000));
        m.key(key);
        assert_eq!(m.take_connect_request(), None, "{key:?}");
        assert_eq!(m.screen().prompt.as_deref(), Some("aeron:ipc"));
        m.key(Key::Enter);
        assert_eq!(m.take_connect_request(), Some(ipc()), "{key:?}");
        assert_eq!(m.take_connect_request(), None);
        select(&mut m, Tab::Recordings);
        let s = m.screen();
        assert!(s.messages.contains("connecting"), "{}", s.messages);
        // The counters stay on screen until the session has read something.
        assert_eq!(s.table.rows.len(), 1);
        assert_eq!(s.prompt, None);
    }
}

/// Connecting attaches a client to the live driver and archive, so the key
/// only asks, naming that, and the top line marks it once it is done.
#[test]
fn the_key_confirms_first_and_the_top_line_marks_the_client() -> TestResult {
    let mut m = monitor(with_archive(10_000));
    for key in [Key::Char('c'), Key::F(12)] {
        m.key(key);
        assert_eq!(m.take_connect_request(), None, "attached unasked: {key:?}");
        let asking = render(&m)?;
        assert!(
            asking.contains("attaches a client to the live driver and archive"),
            "{asking}"
        );
        assert!(!asking.contains("CLIENT: connected"), "{asking}");
        m.key(Key::Esc);
        assert_eq!(m.take_connect_request(), None);
        assert!(!render(&m)?.contains("CLIENT: connected"));
    }
    m.key(Key::Char('c'));
    m.key(Key::Enter);
    assert_eq!(m.take_connect_request(), Some(ipc()));
    // The session is being made: the mark says so, not "connected".
    let attached = render(&m)?;
    assert_eq!(
        attached.contains("CLIENT: connecting to aeron:ipc"),
        cfg!(feature = "archive"),
        "{attached}"
    );
    // A run given --control is attached from the start, on the channel it
    // was given (not the local default).
    let udp = Control {
        channel: "aeron:udp?endpoint=10.0.0.5:8010".into(),
        stream_id: 10,
        response: None,
    };
    let given = Monitor::new(BUILT)
        .with_archive_tabs(&[Tab::Recordings])
        .with_control(udp);
    let top = render(&given)?;
    assert_eq!(
        top.contains("CLIENT: connecting to aeron:udp?endpoint=10.0.0.5:8010"),
        cfg!(feature = "archive"),
        "{top}"
    );
    assert!(!top.contains("aeron:ipc"), "{top}");
    // An archive directory is read from disk, with no client.
    let offline = Monitor::new(BUILT).with_archive_tabs(&[Tab::ArchiveDir]);
    assert!(!render(&offline)?.contains("CLIENT: connected"));
    Ok(())
}

/// On an 80-column terminal the effect, the channel being typed and the keys
/// are all still there.
#[test]
fn the_confirmation_fits_a_narrow_terminal() -> TestResult {
    let mut m = monitor(with_archive(10_000));
    m.key(Key::Char('c'));
    for _ in 0.."ipc".len() {
        m.key(Key::Backspace);
    }
    type_text(&mut m, "udp?endpoint=localhost:8010");
    let narrow = render_at(&m, 80)?;
    for wanted in [
        "attaches a client to the live driver and archive",
        "aeron:udp?endpoint=localhost:8010_",
        "Esc",
    ] {
        assert!(narrow.contains(wanted), "no {wanted:?} in:\n{narrow}");
    }
    Ok(())
}

#[test]
fn the_control_stream_and_response_of_the_run_are_used() {
    let mut m = monitor(with_archive(10_000)).with_connect_defaults(4242, Some("aeron:ipc".into()));
    m.key(Key::Char('c'));
    m.key(Key::Enter);
    assert_eq!(
        m.take_connect_request(),
        Some(Control {
            channel: "aeron:ipc".into(),
            stream_id: 4242,
            response: Some("aeron:ipc".into()),
        })
    );
}

#[test]
fn the_key_again_detaches_and_the_next_asks_for_another_channel() {
    let mut m = monitor(with_archive(10_000));
    m.key(Key::Char('c'));
    m.key(Key::Enter);
    assert!(m.take_connect_request().is_some());
    if !cfg!(feature = "archive") {
        // No control reader exists, so no client is attached: nothing to
        // detach, and the key asks for a channel again.
        m.key(Key::Char('c'));
        assert_eq!(m.screen().prompt.as_deref(), Some("aeron:ipc"));
        return;
    }
    // With the client up the key asks to detach (Enter), never for a channel.
    m.key(Key::Char('c'));
    assert_eq!(m.screen().prompt, None);
    m.key(Key::Enter);
    assert!(m.take_disconnect_request());
    // While its readers end the key asks for nothing; then it asks again.
    m.key(Key::Char('c'));
    assert_eq!(m.screen().prompt, None);
    m.client_closed();
    m.key(Key::Char('c'));
    assert_eq!(m.take_connect_request(), None, "asked before typing");
    assert_eq!(m.screen().prompt.as_deref(), Some("aeron:ipc"));
    // Keys are text while the prompt is open: `q` does not quit.
    for _ in 0.."ipc".len() {
        m.key(Key::Backspace);
    }
    type_text(&mut m, "udp?endpoint=q:8010");
    assert!(!m.quit());
    m.key(Key::Enter);
    assert_eq!(
        m.take_connect_request().map(|c| c.channel),
        Some("aeron:udp?endpoint=q:8010".into())
    );
    assert_eq!(m.screen().prompt, None);
    // Esc leaves the prompt with nothing asked.
    m.key(Key::Char('c'));
    m.key(Key::Esc);
    assert_eq!(m.screen().prompt, None);
    assert_eq!(m.take_connect_request(), None);
    assert!(!m.quit());
}

#[test]
fn through_the_tools_own_driver_the_channel_is_asked_for_and_checked() {
    let mut m = monitor(with_archive(10_000)).with_mode(Mode::Both);
    m.key(Key::Char('c'));
    assert_eq!(m.take_connect_request(), None, "IPC cannot be reached");
    assert_eq!(m.screen().prompt.as_deref(), Some("aeron:"));
    type_text(&mut m, "ipc");
    m.key(Key::Enter);
    assert_eq!(m.take_connect_request(), None);
    assert!(
        m.screen().status.contains("aeron:ipc control channel"),
        "{}",
        m.screen().status
    );
    // A refused channel never shows what might be a credential.
    m.key(Key::Char('c'));
    type_text(&mut m, "udp?endpoint=h:1|password=hunter2\u{1b}");
    m.key(Key::Enter);
    assert_eq!(m.take_connect_request(), None);
    let status = m.screen().status;
    assert!(status.contains("password=***"), "{status}");
    assert!(!status.contains("hunter2"), "{status}");
}

#[test]
fn a_run_given_control_keeps_its_own_session() {
    let mut m = Monitor::new(BUILT).with_archive_tabs(&[Tab::Recordings]);
    m.update(with_archive(10_000));
    let status = m.screen().status;
    assert!(!status.contains("detected"), "{status}");
    // The key never starts a second session: with a client up it only asks
    // whether to detach, and Esc keeps it.
    m.key(Key::Char('c'));
    assert_eq!(m.take_connect_request(), None);
    m.key(Key::Esc);
    assert!(!m.take_disconnect_request());
    select(&mut m, Tab::Recordings);
    assert!(m.screen().table.rows.is_empty(), "the session's rows only");
}

#[test]
fn a_failed_session_leaves_the_counters_on_screen_with_its_reason() {
    let mut m = monitor(with_archive(10_000));
    m.key(Key::Char('c'));
    m.key(Key::Enter);
    let _ = m.take_connect_request();
    let empty = ergo_aeron_tools::archive::recordings_table([]);
    m.take_archive(
        Tab::Recordings,
        empty.clone(),
        "archive at aeron:ipc: timed out".into(),
    );
    select(&mut m, Tab::Recordings);
    let s = m.screen();
    assert_eq!(s.table.rows.len(), 1, "the counters");
    assert!(s.messages.contains("timed out"), "{}", s.messages);
    assert!(s.messages.contains("c: another channel"), "{}", s.messages);
    // A session that reads, even nothing, shows the session's listing.
    let answered = ergo_aeron_tools::archive::Status::connected(42, "archive 42 on aeron:ipc");
    m.take_archive(Tab::Recordings, empty, answered);
    assert_eq!(m.screen().table.rows.len(), 0);
}

/// A build with no control reader says so after the key, and keeps the rows.
#[cfg(not(feature = "archive"))]
#[test]
fn without_the_archive_feature_the_key_says_there_is_no_control_reader() {
    use ergo_aeron_tools::archive::ArchiveFeed;
    let mut m = monitor(with_archive(10_000));
    m.key(Key::Char('c'));
    m.key(Key::Enter);
    let control = m.take_connect_request();
    let feed = ArchiveFeed::start(
        std::path::Path::new("/nonexistent"),
        control,
        None,
        std::time::Duration::from_millis(50),
    );
    for (tab, table, status) in feed.drain() {
        m.take_archive(tab, table, status);
    }
    let s = m.screen();
    assert!(
        s.messages
            .contains("built without the archive control reader"),
        "{}",
        s.messages
    );
    assert_eq!(s.table.rows.len(), 1);
}

#[test]
fn the_tab_stays_when_the_archive_goes() {
    let mut m = monitor(with_archive(10_000));
    select(&mut m, Tab::Recordings);
    m.update(healthy(11_000));
    let s = m.screen();
    assert_eq!(s.tab, Some(Tab::Recordings));
    assert_eq!(s.table.rows.len(), 0);
    assert!(s.messages.contains("no archive counters"), "{}", s.messages);
    assert!(!s.status.contains("detected"), "{}", s.status);
    m.key(Key::Char('c'));
    assert_eq!(m.take_connect_request(), None, "no archive to connect to");
}

#[test]
fn the_terminal_draws_the_detection_the_counters_and_the_prompt() -> TestResult {
    let mut m = monitor(with_archive(10_000));
    let first = render(&m)?;
    assert!(first.contains("archive 42 detected"), "{first}");
    assert!(first.contains("Recordings"), "{first}");
    select(&mut m, Tab::Recordings);
    let tab = render(&m)?;
    assert!(tab.contains("counters only"), "{tab}");
    assert!(tab.contains("4096"), "{tab}");
    m.key(Key::Char('c'));
    let prompt = render(&m)?;
    assert!(prompt.contains("control channel: aeron:ipc_"), "{prompt}");
    Ok(())
}
