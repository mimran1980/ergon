//! The terminal UI's colours and icons, asserted on ratatui's test backend:
//! the colour of cells and the icon text of a healthy, a lagging and a dead
//! stream, and of every other tab that shows a status. The plain `draw` keeps
//! the screens the book shows.

#![cfg(feature = "tui")]

mod common;

use common::{BUILT, TestResult, healthy, position, set, three_streams};
use ergo_aeron_tools::archive_dir::RECORDING_COLUMNS;
use ergo_aeron_tools::snapshot::{ErrorEntry, LossEntry};
use ergo_aeron_tools::style::{Icon, IconSet, Look, Role};
use ergo_aeron_tools::tui::{draw, draw_with};
use ergo_aeron_tools::{Action, Counter, Monitor, Snapshot, TABS, Tab, Table};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};

const WIDTH: u16 = 190;
const HEIGHT: u16 = 60;

const fn dressed(set: IconSet) -> Look {
    Look {
        color: true,
        icons: Some(set),
    }
}

fn drawn(m: &Monitor, look: Look) -> Result<Buffer, Box<dyn std::error::Error>> {
    let mut terminal = Terminal::new(TestBackend::new(WIDTH, HEIGHT))?;
    terminal.draw(|f| {
        draw_with(f, &m.screen(), &look);
    })?;
    Ok(terminal.backend().buffer().clone())
}

fn line(b: &Buffer, y: u16) -> String {
    (0..WIDTH).map(|x| b[(x, y)].symbol().to_owned()).collect()
}

/// The screen row whose text, after the `skip` leading cells, has `word` as
/// its `nth` word.
fn row_with(b: &Buffer, skip: usize, nth: usize, word: &str) -> Option<u16> {
    (4..HEIGHT).find(|&y| {
        line(b, y)
            .chars()
            .skip(skip)
            .collect::<String>()
            .split_whitespace()
            .nth(nth)
            == Some(word)
    })
}

fn streams() -> Monitor {
    let mut m = Monitor::new(BUILT);
    m.update(three_streams());
    m.apply(Action::SelectTab(1));
    m
}

fn fg(b: &Buffer, x: u16, y: u16) -> Color {
    b[(x, y)].fg
}

#[test]
fn the_dim_role_is_dimmed_and_has_no_colour_of_its_own() {
    let style = Role::Dim.tui();
    assert!(style.fg.is_none(), "no foreground colour");
    assert!(style.add_modifier.contains(Modifier::DIM), "dimmed");
}

#[test]
fn a_healthy_a_lagging_and_a_dead_stream_differ_by_icon_and_colour() -> TestResult {
    let m = streams();
    let b = drawn(&m, dressed(IconSet::Ascii))?;
    // Row text is the icon column (4 cells and a space), then the table.
    let healthy_y = row_with(&b, 5, 0, "1").ok_or("healthy row")?;
    let lagging_y = row_with(&b, 5, 0, "2").ok_or("lagging row")?;
    let dead_y = row_with(&b, 5, 0, "3").ok_or("dead row")?;
    let text = |y: u16| line(&b, y).chars().take(4).collect::<String>();
    assert_eq!(text(healthy_y), "PUB ");
    assert_eq!(text(lagging_y), "LAG ");
    assert_eq!(text(dead_y), "STOP");
    assert_eq!(fg(&b, 0, healthy_y), Color::Green);
    assert_eq!(fg(&b, 0, lagging_y), Color::Yellow);
    assert_eq!(fg(&b, 0, dead_y), Color::Red);
    // A lagging or dead row is coloured through (its channel is the last
    // column); a healthy one shows ids in cyan and the channel dim.
    let channel_x = |y: u16| -> Result<u16, Box<dyn std::error::Error>> {
        let at = line(&b, y).find("aeron:ipc").ok_or("channel")?;
        Ok(u16::try_from(line(&b, y)[..at].chars().count())?)
    };
    assert_eq!(fg(&b, channel_x(lagging_y)?, lagging_y), Color::Yellow);
    assert_eq!(fg(&b, channel_x(dead_y)?, dead_y), Color::Red);
    // The healthy row's channel is secondary text: dimmed, not coloured.
    let channel = channel_x(healthy_y)?;
    assert_eq!(fg(&b, channel, healthy_y), Color::Reset);
    assert!(b[(channel, healthy_y)].modifier.contains(Modifier::DIM));
    let id_x = (5..WIDTH)
        .find(|&x| b[(x, healthy_y)].symbol() == "1")
        .ok_or("stream id")?;
    assert_eq!(fg(&b, id_x, healthy_y), Color::Cyan);
    Ok(())
}

#[test]
fn the_icon_column_is_the_same_width_in_every_tier_and_the_table_follows_it() -> TestResult {
    let m = streams();
    let plain = drawn(&m, Look::plain())?;
    let headers = line(&plain, 4);
    for set in IconSet::ALL {
        let b = drawn(&m, dressed(set))?;
        let shift = set.width() + 1;
        let header = line(&b, 4);
        // The header starts after the blank icon column.
        assert!(header.starts_with(&" ".repeat(shift)), "{set:?} {header:?}");
        let moved: String = header.chars().skip(shift).collect();
        assert!(moved.starts_with(headers.split_whitespace().next().unwrap_or("?")));
        for (stream, icon) in [
            ("1", Icon::Publication),
            ("2", Icon::Lag),
            ("3", Icon::Stopped),
        ] {
            let y = row_with(&b, shift, 0, stream).ok_or("row")?;
            let want = set.glyph(icon);
            assert!(
                line(&b, y).starts_with(want),
                "{set:?} {stream}: {}",
                line(&b, y)
            );
        }
    }
    Ok(())
}

#[test]
fn the_header_is_bold_and_the_selected_row_is_reversed() -> TestResult {
    let m = streams();
    let b = drawn(&m, dressed(IconSet::Unicode))?;
    assert!(b[(3, 4)].modifier.contains(Modifier::BOLD), "header");
    let first = row_with(&b, 2, 0, "1").ok_or("first row")?;
    assert!(
        b[(3, first)].modifier.contains(Modifier::REVERSED),
        "selected"
    );
    let other = row_with(&b, 2, 0, "2").ok_or("second row")?;
    assert!(!b[(3, other)].modifier.contains(Modifier::REVERSED));
    Ok(())
}

#[test]
fn colour_off_keeps_the_icons_and_drops_every_colour() -> TestResult {
    let m = streams();
    let look = Look {
        color: false,
        icons: Some(IconSet::Ascii),
    };
    let b = drawn(&m, look)?;
    let y = row_with(&b, 5, 0, "3").ok_or("dead row")?;
    assert!(line(&b, y).starts_with("STOP"));
    for yy in 0..HEIGHT {
        for x in 0..WIDTH {
            assert_eq!(b[(x, yy)].fg, Color::Reset, "({x},{yy})");
        }
    }
    Ok(())
}

#[test]
fn the_health_line_has_an_icon_and_the_verdicts_colour() -> TestResult {
    let look = dressed(IconSet::Ascii);
    let mut m = Monitor::new(BUILT);
    m.update(healthy(10_000));
    let b = drawn(&m, look)?;
    assert!(line(&b, 1).starts_with("OK   OK"), "{}", line(&b, 1));
    assert_eq!((fg(&b, 0, 1), fg(&b, 5, 1)), (Color::Green, Color::Green));

    // A watched counter above zero is a warning.
    let mut m = Monitor::new(BUILT);
    let mut warn = healthy(10_000);
    set(&mut warn, 14, 3);
    m.update(warn);
    let b = drawn(&m, look)?;
    assert!(line(&b, 1).starts_with("WARN WARN"), "{}", line(&b, 1));
    assert_eq!(fg(&b, 0, 1), Color::Yellow);

    // One that rose between two reads is an alarm, in bold red.
    let mut alarm = healthy(11_000);
    set(&mut alarm, 14, 9);
    m.update(alarm);
    let b = drawn(&m, look)?;
    assert!(line(&b, 1).starts_with("ERR  ALARM"), "{}", line(&b, 1));
    assert_eq!(fg(&b, 5, 1), Color::Red);
    assert!(b[(5, 1)].modifier.contains(Modifier::BOLD));
    Ok(())
}

#[test]
fn the_counters_tab_marks_a_watched_counter_that_rose() -> TestResult {
    let mut m = Monitor::new(BUILT);
    let mut before = healthy(10_000);
    set(&mut before, 14, 3);
    m.update(before);
    let mut now = healthy(11_000);
    set(&mut now, 14, 9);
    m.update(now);
    let b = drawn(&m, dressed(IconSet::Ascii))?;
    let y = row_with(&b, 5, 0, "14").ok_or("counter 14")?;
    assert!(line(&b, y).starts_with("ERR "), "{}", line(&b, y));
    assert_eq!(fg(&b, 0, y), Color::Red);
    let at = line(&b, y).find("Invalid packets").ok_or("label")?;
    let label_x = u16::try_from(line(&b, y)[..at].chars().count())?;
    assert_eq!(fg(&b, label_x, y), Color::Red, "the whole row");
    let quiet = row_with(&b, 5, 0, "0").ok_or("counter 0")?;
    assert!(line(&b, quiet).starts_with("CTR "));
    // A quiet counter is secondary text: dimmed, not coloured.
    assert_eq!(fg(&b, 0, quiet), Color::Reset);
    assert!(b[(0, quiet)].modifier.contains(Modifier::DIM));
    Ok(())
}

#[test]
fn errors_loss_and_driver_rows_carry_their_icons() -> TestResult {
    let mut s: Snapshot = healthy(10_000);
    s.errors.push(ErrorEntry {
        count: 2,
        first_ms: 1,
        last_ms: 2,
        message: "boom".into(),
    });
    s.losses.push(LossEntry {
        count: 1,
        bytes: 64,
        ..LossEntry::default()
    });
    let mut m = Monitor::new(BUILT);
    m.update(s);
    for (tab, icon, color, dim) in [
        (Tab::Errors, "ERR ", Color::Red, false),
        (Tab::Loss, "WARN", Color::Yellow, false),
        (Tab::Driver, "DRV ", Color::Reset, true),
    ] {
        let at = TABS.iter().position(|t| t.tab == tab).ok_or("tab")?;
        m.apply(Action::SelectTab(at));
        let b = drawn(&m, dressed(IconSet::Ascii))?;
        assert!(line(&b, 5).starts_with(icon), "{tab:?}: {}", line(&b, 5));
        assert_eq!(fg(&b, 0, 5), color, "{tab:?}");
        // The driver's row is secondary text: dimmed, not coloured.
        assert_eq!(b[(0, 5)].modifier.contains(Modifier::DIM), dim, "{tab:?}");
    }
    Ok(())
}

fn recordings(rows: &[[&str; 3]]) -> Table {
    let columns: Vec<&'static str> = RECORDING_COLUMNS.iter().map(|c| c.0).collect();
    let numeric = RECORDING_COLUMNS.iter().map(|c| c.2).collect();
    let rows = rows
        .iter()
        .map(|[id, state, stop]| {
            columns
                .iter()
                .map(|c| match *c {
                    "recording" => (*id).to_owned(),
                    "state" => (*state).to_owned(),
                    "stop pos" => (*stop).to_owned(),
                    _ => "0".to_owned(),
                })
                .collect()
        })
        .collect();
    Table {
        columns,
        numeric,
        rows,
    }
}

#[test]
fn the_archive_tabs_mark_live_stopped_and_invalid_recordings() -> TestResult {
    for (tab, done_icon) in [(Tab::Recordings, "REC "), (Tab::ArchiveDir, "ARCH")] {
        let mut m = Monitor::new(BUILT).with_archive_tabs(&[tab]);
        m.update(healthy(10_000));
        m.take_archive(
            tab,
            recordings(&[
                ["7", "VALID", "-"],
                ["8", "VALID", "4096"],
                ["9", "INVALID", "-"],
            ]),
            "archive".into(),
        );
        let at = TABS.iter().position(|t| t.tab == tab).ok_or("tab")?;
        m.apply(Action::SelectTab(at));
        let b = drawn(&m, dressed(IconSet::Ascii))?;
        let at = |id: &str| row_with(&b, 5, 0, id).ok_or("row");
        let (live, done, bad) = (at("7")?, at("8")?, at("9")?);
        assert!(
            line(&b, live).starts_with("LIVE"),
            "{tab:?} {}",
            line(&b, live)
        );
        assert!(
            line(&b, done).starts_with(done_icon),
            "{tab:?} {}",
            line(&b, done)
        );
        assert!(
            line(&b, bad).starts_with("ERR "),
            "{tab:?} {}",
            line(&b, bad)
        );
        assert_eq!(
            (fg(&b, 0, live), fg(&b, 0, done), fg(&b, 0, bad)),
            (Color::Green, Color::Green, Color::Red)
        );
    }
    Ok(())
}

#[test]
fn a_recording_far_behind_its_stream_is_lagging_by_the_drivers_counters() -> TestResult {
    let mut s = healthy(10_000);
    s.counters
        .push(position(100, 12, 7, (55, 1001), "aeron:ipc", 4_000_000));
    s.counters.push(Counter {
        id: 101,
        type_id: 100,
        value: 1_000,
        label: "rec-pos: 7 55 1001 aeron:ipc - archiveId=1".into(),
        stream: None,
    });
    let mut m = Monitor::new(BUILT).with_archive_tabs(&[Tab::Recordings]);
    m.update(s);
    m.take_archive(
        Tab::Recordings,
        recordings(&[["7", "VALID", "-"], ["8", "VALID", "-"]]),
        ergo_aeron_tools::archive::Status::connected(1, "archive 1 on aeron:ipc"),
    );
    let at = TABS
        .iter()
        .position(|t| t.tab == Tab::Recordings)
        .ok_or("tab")?;
    m.apply(Action::SelectTab(at));
    let b = drawn(&m, dressed(IconSet::Ascii))?;
    let behind = row_with(&b, 5, 0, "7").ok_or("recording 7")?;
    let caught_up = row_with(&b, 5, 0, "8").ok_or("recording 8")?;
    assert!(line(&b, behind).starts_with("LAG "), "{}", line(&b, behind));
    assert!(line(&b, caught_up).starts_with("LIVE"));
    assert_eq!(
        (fg(&b, 0, behind), fg(&b, 0, caught_up)),
        (Color::Yellow, Color::Green)
    );
    Ok(())
}

#[test]
fn paused_and_the_live_receiver_marks_carry_icons_and_warn_colours() -> TestResult {
    let mut m = Monitor::new(BUILT);
    m.update(healthy(10_000));
    m.apply(Action::Pause);
    let b = drawn(&m, dressed(IconSet::Ascii))?;
    let top = line(&b, 0);
    let at = top.find("[PAUSED]").ok_or("paused mark")?;
    assert!(top.contains("HOLD [PAUSED]"), "{top}");
    let x = u16::try_from(top[..at].chars().count())?;
    assert_eq!(fg(&b, x, 0), Color::Yellow);
    Ok(())
}

#[test]
fn the_plain_draw_is_text_identical_to_a_look_with_nothing() -> TestResult {
    let mut m = Monitor::new(BUILT);
    m.update(three_streams());
    for (i, _) in TABS.iter().enumerate() {
        m.apply(Action::SelectTab(i));
        let mut a = Terminal::new(TestBackend::new(WIDTH, HEIGHT))?;
        a.draw(|f| {
            draw(f, &m.screen());
        })?;
        let mut b = Terminal::new(TestBackend::new(WIDTH, HEIGHT))?;
        b.draw(|f| {
            draw_with(f, &m.screen(), &Look::plain());
        })?;
        let text = |t: &Terminal<TestBackend>| -> Vec<String> {
            let buf = t.backend().buffer();
            (0..HEIGHT).map(|y| line(buf, y)).collect()
        };
        assert_eq!(text(&a), text(&b), "tab {i}");
    }
    Ok(())
}

/// The sample's `AppMessage` holding a `Trade`: price 123.45, symbol
/// `BTCUSDT`.
fn app_trade() -> Vec<u8> {
    let mut trade = Vec::new();
    for v in [44u16, 3, 92, 0] {
        trade.extend_from_slice(&v.to_le_bytes());
    }
    trade.push(1);
    trade.extend_from_slice(&1_764_547_200_000_000_000u64.to_le_bytes());
    trade.extend_from_slice(&1_764_547_200_000_000_500u64.to_le_bytes());
    trade.extend_from_slice(&7u64.to_le_bytes());
    trade.extend_from_slice(&12_345i64.to_le_bytes());
    trade.push((-2i8).cast_unsigned());
    trade.extend_from_slice(&2i64.to_le_bytes());
    trade.push(0);
    trade.push(1);
    trade.extend_from_slice(&7u32.to_le_bytes());
    trade.extend_from_slice(b"BTCUSDT");
    let mut bytes = Vec::new();
    for v in [8u16, 1, 92, 0] {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes.extend_from_slice(&1_764_547_200_000_000_000u64.to_le_bytes());
    bytes.extend_from_slice(&3u32.to_le_bytes());
    bytes.extend_from_slice(b"app");
    bytes.extend_from_slice(&u32::try_from(trade.len()).unwrap_or(0).to_le_bytes());
    bytes.extend_from_slice(&trade);
    bytes
}

/// A monitor on the Messages tab with the sample's schema and one message,
/// its preview open.
fn previewing() -> Result<Monitor, Box<dyn std::error::Error>> {
    let root = env!("CARGO_MANIFEST_DIR");
    let catalogue = ergo_sbe_inspect::Catalogue::builder()
        .path(format!(
            "{root}/../samples/exchange-example/schemas/normalized-app.xml"
        ))?
        .build()?;
    let mut m = Monitor::new(BUILT).with_schemas(std::sync::Arc::new(catalogue));
    m.update(healthy(10_000));
    m.tapped("stream 1001 session 7 aeron:ipc (publication)".into());
    let at = TABS
        .iter()
        .position(|t| t.tab == Tab::Messages)
        .ok_or("no Messages tab")?;
    m.apply(Action::SelectTab(at));
    m.take(
        ergo_aeron_tools::tap::Batch {
            messages: vec![ergo_aeron_tools::tap::Captured {
                position: 0,
                session_id: 7,
                stream_id: 1001,
                bytes: app_trade(),
            }],
            ..Default::default()
        },
        1_000,
    );
    m.apply(Action::Open);
    Ok(m)
}

/// Where `text` first starts on screen, as (x, y).
fn find_text(b: &Buffer, text: &str) -> Option<(u16, u16)> {
    (0..HEIGHT).find_map(|y| {
        let l = line(b, y);
        let at = l.find(text)?;
        Some((u16::try_from(l[..at].chars().count()).ok()?, y))
    })
}

#[test]
fn the_preview_colours_names_strings_and_meanings_apart() -> TestResult {
    let m = previewing()?;
    let b = drawn(&m, dressed(IconSet::Ascii))?;
    let (x, y) = find_text(&b, "exchangeTimestamp: 1764547200000000000 ->")
        .ok_or("the nested timestamp is not on screen")?;
    assert_eq!(fg(&b, x, y), Color::Cyan, "a field name is an id");
    let number = x + u16::try_from("exchangeTimestamp: ".len())?;
    assert_eq!(fg(&b, number, y), Color::Reset, "a number is plain");
    let arrow = number + u16::try_from("1764547200000000000 ".len())?;
    assert!(
        b[(arrow + 3, y)].modifier.contains(Modifier::BOLD),
        "a meaning is bold"
    );
    let (x, y) = find_text(&b, "\"BTCUSDT\"").ok_or("the symbol is not on screen")?;
    assert_eq!(fg(&b, x + 1, y), Color::Green, "a string");
    let (x, y) = find_text(&b, "side: Buy").ok_or("the side is not on screen")?;
    assert_eq!(fg(&b, x + 6, y), Color::Green, "an enum");
    // No colour (NO_COLOR, `--color never`): only the modifiers stay.
    let plain = drawn(
        &m,
        Look {
            color: false,
            icons: None,
        },
    )?;
    let (x, y) = find_text(&plain, "exchangeTimestamp: 1764547200000000000 ->")
        .ok_or("plain: not on screen")?;
    assert_eq!(fg(&plain, x, y), Color::Reset);
    let arrow = x + u16::try_from("exchangeTimestamp: 1764547200000000000 ".len())?;
    assert!(plain[(arrow + 3, y)].modifier.contains(Modifier::BOLD));
    Ok(())
}

#[test]
fn null_and_absent_are_dim_and_set_choices_are_values() {
    let roles = ergo_aeron_tools::style::decoded_roles("a: null, b: absent, c: X|Y");
    assert_eq!(roles[0], Role::Id);
    assert_eq!(roles[3], Role::Dim);
    assert_eq!(roles[12], Role::Dim);
    assert_eq!(roles[23], Role::Ok);
    assert_eq!(roles[25], Role::Ok);
}

#[test]
fn the_list_line_of_a_message_is_coloured_too() -> TestResult {
    let mut m = previewing()?;
    m.apply(Action::Back);
    let b = drawn(&m, dressed(IconSet::Ascii))?;
    let (x, y) = find_text(&b, "sentTs:").ok_or("no list line")?;
    assert_eq!(fg(&b, x, y), Color::Cyan);
    Ok(())
}

#[test]
fn z_shows_the_preview_full_screen_and_esc_comes_back() -> TestResult {
    let mut m = previewing()?;
    let before = drawn(&m, dressed(IconSet::Ascii))?;
    assert!(
        find_text(&before, "seen (UTC)").is_some(),
        "the list is shown"
    );
    m.key(ergo_aeron_tools::Key::Char('z'));
    assert!(m.screen().zoomed);
    let b = drawn(&m, dressed(IconSet::Ascii))?;
    assert!(
        find_text(&b, "z or Esc: back to the list").is_some(),
        "no full-screen title"
    );
    assert!(find_text(&b, "seen (UTC)").is_none(), "the list is hidden");
    // A long line wraps: the whole nested message can be read.
    let all: String = (0..HEIGHT).map(|y| line(&b, y)).collect();
    assert!(all.contains("BTCUSDT"), "the line's end is on screen");
    // Colour still works.
    let (x, y) = find_text(&b, "exchangeTimestamp:").ok_or("no field")?;
    assert_eq!(fg(&b, x, y), Color::Cyan);
    // Esc leaves full screen first, then closes the preview.
    m.key(ergo_aeron_tools::Key::Esc);
    assert!(!m.screen().zoomed);
    assert!(m.screen().preview.is_some());
    m.key(ergo_aeron_tools::Key::Esc);
    assert!(m.screen().preview.is_none());
    Ok(())
}

#[test]
fn shift_m_turns_mouse_capture_off_and_the_top_line_says_so() -> TestResult {
    let mut m = previewing()?;
    assert!(m.screen().mouse);
    m.key(ergo_aeron_tools::Key::Char('M'));
    assert!(!m.mouse());
    let b = drawn(&m, dressed(IconSet::Ascii))?;
    assert!(line(&b, 0).contains("[MOUSE OFF"), "{}", line(&b, 0));
    m.key(ergo_aeron_tools::Key::Char('M'));
    assert!(m.mouse());
    let started_off = Monitor::new(BUILT).with_mouse(false);
    assert!(!started_off.screen().mouse);
    Ok(())
}

#[test]
fn y_copies_the_open_preview_as_plain_text() -> TestResult {
    let mut m = previewing()?;
    let lines = m.screen().preview.ok_or("no preview")?.lines;
    m.key(ergo_aeron_tools::Key::Char('y'));
    let copied = m.take_copy().ok_or("nothing to copy")?;
    assert_eq!(copied, lines.join("\n"));
    assert!(!copied.contains('\x1b'), "no colour in the copy");
    assert!(m.take_copy().is_none(), "taken once");
    // Nothing open: nothing copied, and the status line says why.
    m.apply(Action::Back);
    m.key(ergo_aeron_tools::Key::Char('y'));
    assert!(m.take_copy().is_none());
    assert!(
        m.screen().status.contains("open a message's preview"),
        "{}",
        m.screen().status
    );
    // The terminal's clipboard sequence: base64 between OSC 52 and BEL.
    assert_eq!(ergo_aeron_tools::tui::osc52("hi!"), "\x1b]52;c;aGkh\x07");
    assert_eq!(ergo_aeron_tools::tui::osc52("a"), "\x1b]52;c;YQ==\x07");
    assert_eq!(ergo_aeron_tools::tui::osc52("ab"), "\x1b]52;c;YWI=\x07");
    Ok(())
}
