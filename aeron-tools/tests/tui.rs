//! T13: the terminal draws the core's screen, and mouse hit-testing lands on
//! what is drawn (rows on a scrolled list, every column header, every tab).
//! Key mapping from terminal events to the core's keys.

#![cfg(feature = "tui")]

mod common;

use common::{BUILT, TestResult, healthy, position};
use ergo_aeron_tools::tap::{Batch, Captured};
use ergo_aeron_tools::tui::{Regions, draw, key};
use ergo_aeron_tools::{Action, Key, Monitor, TABS, Tab};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

fn render(
    m: &mut Monitor,
    width: u16,
    height: u16,
) -> Result<(Vec<String>, Regions), Box<dyn std::error::Error>> {
    let mut terminal = Terminal::new(TestBackend::new(width, height))?;
    let mut regions = Regions::default();
    terminal.draw(|f| regions = draw(f, &m.screen()))?;
    m.set_page(usize::from(regions.body.1));
    let buffer = terminal.backend().buffer();
    let lines = (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol().to_owned())
                .collect::<String>()
        })
        .collect();
    Ok((lines, regions))
}

const fn click(column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

#[test]
fn the_screen_shows_status_health_tabs_and_rows() -> TestResult {
    let mut m = Monitor::new(BUILT);
    m.update(healthy(10_000));
    let (lines, _) = render(&mut m, 96, 12)?;
    // The mark is one word at 96 columns, so the driver's pid and heartbeat
    // (its liveness) stay on the line.
    assert_eq!(
        lines[0].trim_end(),
        "ergo-aeron-tools  [READ ONLY]  PASSIVE  dir=/dev/shm/aeron-test  driver pid 4121  heartbeat 3 ms"
    );
    // Wide enough, the mark says what it means.
    let (wide, _) = render(&mut m, 140, 12)?;
    assert!(
        wide[0].starts_with(
            "ergo-aeron-tools  [READ ONLY]  PASSIVE: files only, no Aeron client  dir=/dev/shm/aeron-test"
        ),
        "{}",
        wide[0]
    );
    assert_eq!(lines[1].trim_end(), "OK");
    assert_eq!(
        lines[2].trim_end(),
        " Counters   Streams   Errors   Loss   Driver   Messages"
    );
    assert!(lines[4].starts_with("id"), "{}", lines[4]);
    assert!(lines[5].starts_with("0 "), "{}", lines[5]);
    Ok(())
}

#[test]
fn a_click_on_a_scrolled_list_selects_the_row_under_the_pointer() -> TestResult {
    let mut m = Monitor::new(BUILT);
    m.update(healthy(10_000));
    let (_, regions) = render(&mut m, 80, 12)?;
    m.apply(Action::Bottom);
    let (lines, regions2) = render(&mut m, 80, 12)?;
    assert_eq!(regions, regions2);
    let (top, rows) = regions.body;
    let row = top + rows - 2;
    let id = lines[usize::from(row)]
        .split_whitespace()
        .next()
        .ok_or("empty row")?
        .to_owned();
    let action = regions.mouse(click(3, row)).ok_or("no action")?;
    m.apply(action);
    let s = m.screen();
    let selected = s.selected.ok_or("no selection")?;
    assert_eq!(s.table.rows[selected][0], id, "clicked screen row {row}");
    Ok(())
}

#[test]
fn the_messages_tab_draws_the_preview_with_its_matches_marked() -> TestResult {
    use ratatui::style::Modifier;
    let mut m = Monitor::new(BUILT);
    m.tapped("stream 9 session 1 aeron:ipc (publication)".into());
    let at = TABS
        .iter()
        .position(|t| t.tab == Tab::Messages)
        .ok_or("no Messages tab")?;
    m.apply(Action::SelectTab(at));
    assert_eq!(m.tab(), Tab::Messages);
    let messages = (0..3_u8)
        .map(|i| Captured {
            position: i64::from(i) * 64,
            session_id: 1,
            stream_id: 9,
            bytes: vec![0xab, 0xcd, i],
        })
        .collect();
    m.take(
        Batch {
            messages,
            ..Batch::default()
        },
        0,
    );
    let (lines, regions) = render(&mut m, 120, 14)?;
    assert!(
        lines[4].starts_with("stream 9 session 1"),
        "the tap's line: {}",
        lines[4]
    );
    // A click on the first message's row selects it.
    let action = regions.mouse(click(1, regions.body.0)).ok_or("no action")?;
    m.apply(action);
    assert_eq!(m.screen().selected, Some(0));
    m.apply(Action::Open);
    m.apply(Action::Search);
    for c in "cd".chars() {
        m.key(Key::Char(c));
    }
    let mut terminal = Terminal::new(TestBackend::new(120, 14))?;
    terminal.draw(|f| {
        draw(f, &m.screen());
    })?;
    let buffer = terminal.backend().buffer();
    let p = m.screen().preview.ok_or("open")?;
    let (line, from, _) = *p.matches.first().ok_or("a match")?;
    // Find the drawn match: the pane's text after its left border.
    let row = (0..14)
        .find(|&y| {
            (0..120)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .contains(&p.lines[line])
        })
        .ok_or("the matched line is drawn")?;
    let text: String = (0..120).map(|x| buffer[(x, row)].symbol()).collect();
    // Columns are chars (the pane's border is a multi-byte one).
    let at = text.find(&p.lines[line]).ok_or("drawn")?;
    let x = text[..at].chars().count() + from;
    let cell = &buffer[(u16::try_from(x)?, row)];
    assert_eq!(cell.symbol(), "c");
    assert!(
        cell.modifier.contains(Modifier::REVERSED),
        "the current match is reversed"
    );
    assert!(
        lines.iter().any(|l| l.contains("message")),
        "the per-type counts"
    );
    Ok(())
}

#[test]
fn every_header_and_tab_click_lands_on_what_is_drawn() -> TestResult {
    let mut s = healthy(10_000);
    s.counters.extend([
        position(50, 1, 5, (77, 1001), "aeron:ipc", 4000),
        position(51, 12, 5, (77, 1001), "aeron:ipc", 3000),
    ]);
    let mut m = Monitor::new(BUILT);
    m.update(s);
    for width in [60u16, 80, 200] {
        m.apply(Action::SelectTab(1));
        assert_eq!(m.tab(), Tab::Streams);
        let (lines, regions) = render(&mut m, width, 12)?;
        let header = &lines[usize::from(regions.header.0)];
        let columns = m.screen().table.columns;
        for (i, name) in columns.iter().enumerate() {
            // The first word of a column name, wherever it was drawn.
            let word = name.split(' ').next().ok_or("empty name")?;
            let Some(at) = find_column(header, word, i, &columns) else {
                continue; // not on screen at this width
            };
            let x = u16::try_from(at)?;
            let action = regions.mouse(click(x, regions.header.0));
            assert_eq!(
                action,
                Some(Action::SortBy(i)),
                "width {width}, column {name:?} drawn at {x}: {header:?}"
            );
        }
        for (i, info) in TABS.iter().enumerate() {
            // Without --control or --archive-dir the archive tabs are not drawn.
            let Some(at) = lines[2].find(info.title) else {
                assert!(info.tab.is_archive(), "{} not drawn", info.title);
                continue;
            };
            assert!(!info.tab.is_archive(), "{} drawn", info.title);
            let action = regions.mouse(click(u16::try_from(at)?, regions.tabs.0));
            assert_eq!(action, Some(Action::SelectTab(i)));
        }
    }
    Ok(())
}

#[test]
fn the_archive_tabs_are_drawn_with_their_source_and_clicks_land_on_them() -> TestResult {
    let mut m = Monitor::new(BUILT).with_archive_tabs(&[Tab::ArchiveDir]);
    m.update(healthy(10_000));
    let (lines, regions) = render(&mut m, 120, 12)?;
    assert!(!lines[2].contains("Recordings"), "{}", lines[2]);
    let at = lines[2]
        .find("Archive dir")
        .ok_or("Archive dir not drawn")?;
    let want = TABS
        .iter()
        .position(|t| t.tab == Tab::ArchiveDir)
        .ok_or("no tab")?;
    let action = regions
        .mouse(click(u16::try_from(at)?, regions.tabs.0))
        .ok_or("no action")?;
    assert_eq!(action, Action::SelectTab(want));
    m.apply(action);
    m.take_archive(
        Tab::ArchiveDir,
        ergo_aeron_tools::Table::default(),
        "archive dir x  pid 7  0 entries".into(),
    );
    let (lines, _) = render(&mut m, 120, 12)?;
    assert!(
        lines.iter().any(|l| l.contains("archive dir x  pid 7")),
        "the status line is drawn: {lines:?}"
    );
    Ok(())
}

/// Where column `i` named `word...` starts in the header line: the
/// `n`th occurrence, where `n` counts earlier columns starting the same.
fn find_column(header: &str, word: &str, i: usize, columns: &[&str]) -> Option<usize> {
    let before = columns[..i].iter().filter(|c| c.starts_with(word)).count();
    let chars: Vec<char> = header.chars().collect();
    let w: Vec<char> = word.chars().collect();
    (0..chars.len())
        .filter(|&p| chars[p..].starts_with(&w) && (p == 0 || chars[p - 1] == ' '))
        .nth(before)
}

#[test]
fn clicks_on_the_detail_pane_or_through_help_select_nothing() -> TestResult {
    let mut m = Monitor::new(BUILT);
    m.update(healthy(10_000));
    m.apply(Action::Open);
    let (_, regions) = render(&mut m, 100, 12)?;
    let row = regions.body.0 + 2;
    assert_eq!(
        regions.mouse(click(90, row)),
        None,
        "a click on the detail pane"
    );
    assert_eq!(regions.mouse(click(3, row)), Some(Action::Click(2)));
    m.apply(Action::Back);
    m.apply(Action::Help);
    let (_, regions) = render(&mut m, 100, 30)?;
    assert_eq!(
        regions.mouse(click(3, regions.body.0 + 2)),
        None,
        "a click on help"
    );
    Ok(())
}

#[test]
fn terminal_keys_become_the_cores_keys() {
    let k = |code, modifiers| key(&KeyEvent::new(code, modifiers));
    assert_eq!(
        k(KeyCode::Char('u'), KeyModifiers::CONTROL),
        Some(Key::Ctrl('u'))
    );
    assert_eq!(
        k(KeyCode::Char('G'), KeyModifiers::SHIFT),
        Some(Key::Char('G'))
    );
    assert_eq!(k(KeyCode::F(3), KeyModifiers::SHIFT), Some(Key::ShiftF(3)));
    assert_eq!(k(KeyCode::F(3), KeyModifiers::NONE), Some(Key::F(3)));
    assert_eq!(k(KeyCode::BackTab, KeyModifiers::SHIFT), Some(Key::BackTab));
    assert_eq!(k(KeyCode::Insert, KeyModifiers::NONE), None);
}

#[test]
fn help_lists_every_binding() -> TestResult {
    let mut m = Monitor::new(BUILT);
    m.update(healthy(10_000));
    m.apply(Action::Help);
    // On 30 rows the popup does not fit: it scrolls to the rest.
    let (lines, regions) = render(&mut m, 100, 30)?;
    let top = lines.join("\n");
    assert!(
        top.contains("scroll"),
        "the title says there is more: {top}"
    );
    m.set_help_max(regions.help_max);
    m.apply(Action::Bottom);
    let (lines, _) = render(&mut m, 100, 30)?;
    let bottom = lines.join("\n");
    assert!(bottom.contains("--no-mouse"), "{bottom}");
    // The page lists the keys of the shown tab; the others are on theirs.
    let tab = m.screen().tab.unwrap_or(Tab::Counters);
    for b in ergo_aeron_tools::help::keys(tab) {
        assert!(
            top.contains(b.help) || bottom.contains(b.help),
            "{:?} missing from help",
            b.help
        );
    }
    // Every binding of the key table is on the page of a tab that shows it,
    // and each page has every key of its own tab.
    let mut pages = String::new();
    let mut seen = Monitor::new(BUILT);
    seen.update(healthy(10_000));
    for shown in seen.shown_tabs() {
        let mut t = Monitor::new(BUILT);
        t.update(healthy(10_000));
        t.apply(Action::SelectTab(
            TABS.iter().position(|i| i.tab == shown).unwrap_or(0),
        ));
        t.apply(Action::Help);
        let (lines, regions) = render(&mut t, 100, 30)?;
        let mut page = lines.join("\n");
        t.set_help_max(regions.help_max);
        t.apply(Action::Bottom);
        page.push_str(&render(&mut t, 100, 30)?.0.join("\n"));
        for b in ergo_aeron_tools::help::keys(shown) {
            assert!(page.contains(b.help), "{:?} missing on {shown:?}", b.help);
        }
        pages.push_str(&page);
    }
    for b in ergo_aeron_tools::KEYS {
        assert!(pages.contains(b.help), "{:?} on no tab's help", b.help);
    }
    // One step back up from the end is visible at once, and the wheel and
    // movement keys scroll the help, not the list under it.
    let selected = m.screen().selected;
    m.apply(Action::Up);
    let (lines, _) = render(&mut m, 100, 30)?;
    assert_ne!(lines.join("\n"), bottom);
    assert_eq!(m.screen().selected, selected);
    // Opened again, it starts at the top.
    m.apply(Action::Help);
    m.apply(Action::Help);
    let (lines, _) = render(&mut m, 100, 30)?;
    assert_eq!(lines.join("\n"), top);
    Ok(())
}

#[test]
fn a_payload_of_a_mebibyte_is_filtered_and_drawn_in_bounded_time() -> TestResult {
    let schema = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../sbe/tests/fixtures/schemas/car.xml"
    );
    let catalogue = ergo_sbe_inspect::Catalogue::builder()
        .path(schema)?
        .build()?;
    let mut m = Monitor::new(BUILT).with_schemas(std::sync::Arc::new(catalogue));
    m.tapped("t".into());
    let messages = TABS.iter().position(|t| t.tab == Tab::Messages);
    m.apply(Action::SelectTab(messages.ok_or("no Messages tab")?));
    // No schema reads it: one decoded line of two million chars.
    let message = Captured {
        position: 0,
        session_id: 1,
        stream_id: 9,
        bytes: vec![0xab; 1 << 20],
    };
    m.take(
        Batch {
            messages: vec![message],
            ..Batch::default()
        },
        1,
    );
    // Twenty frames, filtered by what matches every char, then with the
    // preview open and searched for the same.
    let started = std::time::Instant::now();
    let twenty_frames = |m: &mut Monitor| -> TestResult {
        m.apply(Action::Search);
        m.key(Key::Char('.'));
        m.apply(Action::InputDone);
        for _ in 0..20 {
            render(m, 120, 30)?;
        }
        Ok(())
    };
    twenty_frames(&mut m)?;
    assert!(
        started.elapsed().as_secs() < 20,
        "the list: {:?}",
        started.elapsed()
    );
    m.apply(Action::Open);
    twenty_frames(&mut m)?;
    let (lines, _) = render(&mut m, 120, 30)?;
    assert!(lines.join("\n").contains("of 10000+"), "{lines:?}");
    assert!(started.elapsed().as_secs() < 60, "{:?}", started.elapsed());
    Ok(())
}

#[test]
fn a_zoomed_preview_draws_the_overlays_that_take_its_keys() -> TestResult {
    let mut m = Monitor::new(BUILT);
    m.update(healthy(10_000));
    m.tapped("t".into());
    let messages = TABS.iter().position(|t| t.tab == Tab::Messages);
    m.apply(Action::SelectTab(messages.ok_or("no Messages tab")?));
    m.take(
        Batch {
            messages: vec![Captured {
                position: 0,
                session_id: 7,
                stream_id: 1001,
                bytes: vec![1, 2, 3],
            }],
            ..Batch::default()
        },
        1,
    );
    m.apply(Action::Open);
    m.apply(Action::Zoom);
    m.apply(Action::History);
    let (lines, regions) = render(&mut m, 90, 20)?;
    assert!(m.screen().zoomed);
    assert!(
        lines.iter().any(|l| l.contains("history: type to filter")),
        "{lines:#?}"
    );
    assert!(regions.modal);
    Ok(())
}

#[test]
fn with_capture_off_a_buffered_mouse_event_does_nothing() -> TestResult {
    let mut m = Monitor::new(BUILT);
    m.update(healthy(10_000));
    let (_, on) = render(&mut m, 90, 20)?;
    let wheel = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        ..click(0, 0)
    };
    assert_eq!(on.mouse(wheel), Some(Action::Down));
    m.apply(Action::Mouse);
    let (_, off) = render(&mut m, 90, 20)?;
    assert_eq!(off.mouse(wheel), None);
    assert_eq!(off.mouse(click(1, off.tabs.0)), None);
    Ok(())
}
