//! The Messages tab's line naming the tapped stream's clients.

#![cfg(feature = "tui")]

mod common;

use common::{BUILT, TestResult, healthy, position};
use ergo_aeron_tools::snapshot::CounterDetail;
use ergo_aeron_tools::tui::draw;
use ergo_aeron_tools::{Action, Counter, Monitor, Snapshot, TABS, Tab};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

fn owner(s: &mut Snapshot, id: i32, owner_id: i64) {
    s.details.insert(
        id,
        CounterDetail {
            key: Vec::new(),
            registration_id: 0,
            owner_id,
        },
    );
}

fn heartbeat(s: &mut Snapshot, id: i32, client: i64, named: &str) {
    s.counters.push(Counter {
        id,
        type_id: 11,
        value: s.taken_ms,
        label: format!("client-heartbeat: id={client}{named}"),
        stream: None,
    });
    s.details.insert(
        id,
        CounterDetail {
            key: client.to_le_bytes().to_vec(),
            registration_id: client,
            owner_id: -1,
        },
    );
}

fn driver(publisher: &str) -> Snapshot {
    let mut s = healthy(10_000);
    let id = (5, 1002);
    s.counters.extend([
        position(100, 12, 14, id, "aeron:ipc", 64),
        position(101, 1, 14, id, "aeron:ipc", 65_536),
        position(102, 4, 5, id, "aeron:ipc", 64),
        position(103, 4, 8, id, "aeron:ipc", 0),
    ]);
    for (counter, client) in [(100, 7), (101, 7), (102, 9), (103, 3)] {
        owner(&mut s, counter, client);
    }
    heartbeat(&mut s, 200, 7, &format!(" name={publisher} version=1.54.3"));
    heartbeat(&mut s, 201, 9, " name=recorder version=1.54.3");
    heartbeat(&mut s, 202, 3, "");
    s
}

fn lines(m: &Monitor) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut terminal = Terminal::new(TestBackend::new(100, 14))?;
    terminal.draw(|f| {
        draw(f, &m.screen());
    })?;
    let buffer = terminal.backend().buffer();
    Ok((0..14)
        .map(|y| (0..100).map(|x| buffer[(x, y)].symbol()).collect())
        .collect())
}

#[test]
fn the_header_names_the_tapped_streams_publisher_and_subscribers() -> TestResult {
    let mut m = Monitor::new(BUILT);
    m.update(driver("md-writer"));
    let at = TABS.iter().position(|t| t.tab == Tab::Messages);
    m.apply(Action::SelectTab(at.ok_or("no Messages tab")?));
    assert!(!lines(&m)?.join("\n").contains("subs "), "nothing tapped");
    m.tapped("stream 1002 session 5 aeron:ipc (publication)".into());
    m.tapped_stream(1002, 5);
    let drawn = lines(&m)?;
    // The tap's own line stays first, the clients under it.
    assert!(
        drawn[4].starts_with("stream 1002 session 5"),
        "{}",
        drawn[4]
    );
    // Each client's id, with its name when it gave one.
    assert_eq!(
        drawn[5].trim_end(),
        "1002  pub 7 md-writer | subs 9 recorder, 3"
    );
    // Paused, the paused names stay.
    m.apply(Action::Pause);
    m.update(driver("other"));
    assert!(lines(&m)?[5].contains("pub 7 md-writer"));
    m.apply(Action::Pause);
    m.update(driver("a\u{1b}[2J"));
    assert!(lines(&m)?[5].contains("pub 7 a?[2J"), "{}", lines(&m)?[5]);
    // A stream that has gone says so; another tap forgets it.
    m.update(healthy(11_000));
    assert!(lines(&m)?[5].contains("1002  not on the driver"));
    m.tapped("recording".into());
    assert!(!lines(&m)?.join("\n").contains("1002  "));
    Ok(())
}
