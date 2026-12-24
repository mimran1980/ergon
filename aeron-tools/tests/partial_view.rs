//! When the screen says `[PARTIAL DATA]`, and that a cut table can still be
//! searched: a long label is not a cut, a table past its budget is, and a
//! filter finds a row that a table cut before filtering would have lost.

mod common;

use common::{BUILT, healthy};
use ergo_aeron_tools::{Counter, Key, Monitor, Snapshot};

/// A healthy driver with `n` extra counters of ids 100 up, each labelled with
/// `label(id)`.
fn counters(n: i32, label: impl Fn(i32) -> String) -> Snapshot {
    let mut s = healthy(10_000);
    s.counters.extend((100..100 + n).map(|id| Counter {
        id,
        type_id: 9,
        value: i64::from(id),
        label: label(id),
        stream: None,
    }));
    s
}

fn shown(s: Snapshot) -> Monitor {
    let mut m = Monitor::new(BUILT);
    m.update(s);
    assert!(m.select_named("counters"));
    m
}

fn column(m: &Monitor, name: &str) -> Vec<String> {
    let table = m.screen().table;
    let at = table.columns.iter().position(|c| *c == name);
    table
        .rows
        .iter()
        .filter_map(|r| at.and_then(|i| r.get(i)).cloned())
        .collect()
}

#[test]
fn a_long_label_is_shown_whole_and_is_not_partial_data() {
    let long = "x".repeat(300);
    let m = shown(counters(3, |_| long.clone()));
    let screen = m.screen();
    assert!(screen.partial.is_empty(), "{:?}", screen.partial);
    assert!(column(&m, "label").iter().any(|l| l == &long));
}

#[test]
fn a_table_past_its_budget_is_partial_data() {
    let m = shown(counters(20_000, |id| {
        format!("stream counter {id} {}", "y".repeat(100))
    }));
    let screen = m.screen();
    assert!(
        screen.partial.iter().any(|p| p.contains("table output")),
        "{:?}",
        screen.partial
    );
}

#[test]
fn a_sort_ranks_all_the_counters_not_the_first_by_id() {
    use ergo_aeron_tools::Action;

    let mut m = shown(counters(20_000, |id| {
        format!("stream counter {id} {}", "y".repeat(100))
    }));
    // Column 2 is the value, which equals the id, except the version counter
    // (34), which is larger than any: the largest come first.
    m.apply(Action::SortBy(2));
    m.apply(Action::SortBy(2));
    assert_eq!(m.screen().sort, Some((2, true)));
    let ids = column(&m, "id");
    assert_eq!(ids[..3], ["34", "20099", "20098"]);
    assert!(
        m.screen()
            .partial
            .iter()
            .any(|p| p.contains("table output")),
        "the rows that do not fit are still reported as cut"
    );
}

#[test]
fn a_filter_finds_a_counter_the_unfiltered_table_cuts() {
    let mut m = shown(counters(20_000, |id| {
        format!("stream counter {id} {}", "y".repeat(100))
    }));
    assert!(
        !column(&m, "id").contains(&"19999".to_owned()),
        "cut before filtering"
    );
    m.key(Key::Char('/'));
    for c in "counter 20099 ".chars() {
        m.key(Key::Char(c));
    }
    assert_eq!(column(&m, "id"), ["20099"]);
    assert!(
        m.screen().partial.is_empty(),
        "one matching row is not a cut: {:?}",
        m.screen().partial
    );
}
