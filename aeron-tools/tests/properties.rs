//! Hostile values in a read (any counter value, time, id or text) and any
//! key sequence never panic the core, and the view state stays in bounds;
//! the list filter's matches spell the query (T22's properties). Malformed
//! file bytes are covered by `tests/hostile.rs`.

mod common;

use common::{BUILT, healthy};
use ergo_aeron_tools::fuzzy::matches;
use ergo_aeron_tools::snapshot::StreamKey;
use ergo_aeron_tools::{
    Action, Counter, ErrorEntry, LossEntry, Monitor, Snapshot, Source, TABS, json, streams, table,
};
use proptest::prelude::*;

fn counter() -> impl Strategy<Value = Counter> {
    (
        0..80i32,
        prop_oneof![Just(0), 1..13i32, Just(101), Just(104), any::<i32>()],
        any::<i64>(),
        ".{0,12}",
        proptest::option::of((any::<i64>(), any::<i32>(), any::<i32>(), ".{0,8}")),
    )
        .prop_map(|(id, type_id, value, label, key)| Counter {
            id,
            type_id,
            value,
            label,
            stream: key.map(
                |(registration_id, session_id, stream_id, channel)| StreamKey {
                    registration_id,
                    session_id: session_id % 3,
                    stream_id: stream_id % 3,
                    channel,
                },
            ),
        })
}

fn snapshot() -> impl Strategy<Value = Snapshot> {
    (
        any::<i64>(),
        any::<i64>(),
        any::<i64>(),
        any::<i32>(),
        proptest::option::of(any::<i64>()),
        proptest::collection::vec(counter(), 0..30),
        proptest::collection::vec((any::<i32>(), any::<i64>(), any::<i64>(), ".{0,20}"), 0..3),
        proptest::collection::vec(
            (any::<i64>(), any::<i64>(), any::<i64>(), any::<i64>()),
            0..3,
        ),
    )
        .prop_map(
            |(taken, heartbeat, liveness, cnc, version, counters, errors, losses)| {
                let mut s = healthy(taken);
                s.driver.heartbeat_ms = heartbeat;
                s.driver.start_ms = heartbeat;
                s.driver.client_liveness_timeout_ns = liveness;
                s.driver.cnc_version = cnc;
                s.driver.aeron_version = version;
                s.counters = counters;
                s.errors = errors
                    .into_iter()
                    .map(|(count, first_ms, last_ms, message)| ErrorEntry {
                        count,
                        first_ms,
                        last_ms,
                        message,
                    })
                    .collect();
                s.losses = losses
                    .into_iter()
                    .map(|(count, bytes, first_ms, last_ms)| LossEntry {
                        count,
                        bytes,
                        first_ms,
                        last_ms,
                        ..LossEntry::default()
                    })
                    .collect();
                s
            },
        )
}

fn action() -> impl Strategy<Value = Action> {
    prop_oneof![
        Just(Action::Up),
        Just(Action::Down),
        Just(Action::PageUp),
        Just(Action::PageDown),
        Just(Action::Top),
        Just(Action::Bottom),
        Just(Action::NextTab),
        Just(Action::PrevTab),
        Just(Action::Open),
        Just(Action::Search),
        Just(Action::NextMatch),
        Just(Action::PrevMatch),
        Just(Action::Pause),
        Just(Action::Mark),
        Just(Action::Sort),
        Just(Action::Help),
        Just(Action::InputBack),
        Just(Action::InputDone),
        (0..8usize).prop_map(Action::SelectTab),
        (0..16usize).prop_map(Action::SortBy),
        (0..64usize).prop_map(Action::Click),
        "[a-z0-9 ]".prop_map(|s| Action::Input(s.chars().next().unwrap_or('a'))),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn hostile_snapshots_render_on_every_tab(now in snapshot(), before in snapshot()) {
        let mark = before.counters.iter().map(|c| (c.id, c.value)).collect();
        let src = Source { now: &now, previous: Some(&before), mark: Some(&mark) };
        for t in TABS {
            let tab = table(t.tab, src);
            for row in &tab.rows {
                prop_assert_eq!(row.len(), tab.columns.len());
            }
            let _ = tab.render();
            let _ = json(t.tab, src);
        }
        let _ = streams(&now);
        let _ = ergo_aeron_tools::judge(Some(&before), &now, Some(&mark), BUILT);
    }

    #[test]
    fn any_action_sequence_keeps_the_view_in_bounds(
        reads in proptest::collection::vec(snapshot(), 1..4),
        actions in proptest::collection::vec(action(), 0..60),
        page in 1..20usize,
    ) {
        let mut m = Monitor::new(BUILT);
        m.set_page(page);
        let mut reads = reads.into_iter();
        for (i, a) in actions.into_iter().enumerate() {
            if i % 15 == 0 && let Some(s) = reads.next() {
                m.update(s);
            }
            m.apply(a);
            let s = m.screen();
            let rows = s.table.rows.len();
            prop_assert_eq!(s.hits.len(), rows);
            if let Some(sel) = s.selected {
                prop_assert!(sel < rows);
                prop_assert!(s.offset <= sel && sel < s.offset + page);
            } else {
                prop_assert_eq!(rows, 0);
            }
            for (row, hits) in s.table.rows.iter().zip(&s.hits) {
                for (cell, h) in row.iter().zip(hits) {
                    let len = cell.chars().count();
                    prop_assert!(h.iter().all(|&p| p < len));
                }
            }
        }
    }

    #[test]
    fn filter_matches_spell_the_query(query in ".{0,6}", line in ".{0,40}") {
        if let Some(hits) = matches(&query, &line) {
            prop_assert!(hits.windows(2).all(|w| w[0] < w[1]));
            let chars: Vec<char> = line.chars().collect();
            let fold = !query.chars().any(char::is_uppercase);
            prop_assert_eq!(hits.len(), query.chars().count());
            for (&p, q) in hits.iter().zip(query.chars()) {
                let c = chars.get(p).copied();
                prop_assert!(c.is_some());
                let c = c.unwrap_or_default();
                let same = c == q || (fold && c.to_lowercase().eq(q.to_lowercase()));
                prop_assert!(same, "{c:?} at {p} for {q:?}");
            }
        }
    }

    #[test]
    fn a_subsequence_always_matches(line in ".{0,40}", picks in proptest::collection::vec(any::<bool>(), 40)) {
        let query: String = line.chars().zip(&picks).filter(|(_, k)| **k).map(|(c, _)| c).collect();
        prop_assert!(matches(&query, &line).is_some(), "{query:?} in {line:?}");
    }
}
