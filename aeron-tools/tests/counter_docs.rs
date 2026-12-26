//! The counter catalogue (`counter_docs`): it covers every counter id of the
//! Aeron it was written for, each entry says what its text rests on, and an id
//! it does not know is shown as unknown, never as a guess.

mod common;

use std::collections::BTreeMap;

use common::TestResult;
use ergo_aeron_tools::counter_docs::{
    AERON_VERSION, Class, NOT_STATED, doc, explain, system_doc, system_docs, type_docs,
};
use ergo_aeron_tools::{Built, Counter, Verdict, judge};

/// `tests/counter-ids-aeron-1.54.4.txt`: the id constants of Aeron's
/// `AeronCounters.java`, one `namespace id NAME` per line.
const IDS: &str = include_str!("counter-ids-aeron-1.54.4.txt");

/// The fixture's `(id, constant)` pairs of one namespace (`system` or `type`).
fn fixture(namespace: &str) -> BTreeMap<i32, String> {
    IDS.lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            let (ns, id, name) = (w.next()?, w.next()?, w.next()?);
            if ns != namespace {
                return None;
            }
            Some((id.parse().ok()?, name.to_owned()))
        })
        .collect()
}

fn counter(id: i32, type_id: i32, value: i64, label: &str) -> Counter {
    Counter {
        id,
        type_id,
        value,
        label: label.into(),
        stream: None,
    }
}

#[test]
fn the_fixture_is_whole_and_has_no_shared_id_per_namespace() {
    let lines = |ns: &str| {
        IDS.lines()
            .filter(|l| l.split_whitespace().next() == Some(ns))
            .count()
    };
    for ns in ["system", "type"] {
        assert_eq!(
            fixture(ns).len(),
            lines(ns),
            "{ns}: two constants share an id, or a line does not parse"
        );
    }
    // Aeron 1.54.4: system counters 0..=45, and 189 counter type ids.
    assert_eq!(fixture("system").len(), 46);
    assert_eq!(fixture("type").len(), 189);
    assert!(
        !IDS.lines().any(|l| l.starts_with("other")),
        "a constant is neither a system counter id nor a type id"
    );
}

#[test]
fn every_type_id_of_the_aeron_source_has_an_entry_with_the_same_constant() -> TestResult {
    let want = fixture("type");
    for (id, name) in &want {
        let d = doc(*id).ok_or_else(|| format!("no entry for type id {id} ({name})"))?;
        assert_eq!(&d.constant, name, "type id {id}");
        assert_eq!(d.id, *id);
    }
    let got: Vec<i32> = type_docs().iter().map(|d| d.id).collect();
    assert_eq!(
        got.len(),
        want.len(),
        "an entry has no constant in Aeron's source"
    );
    let mut sorted = got.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), got.len(), "two entries share a type id");
    Ok(())
}

#[test]
fn every_system_counter_of_the_aeron_source_has_an_entry_by_id() -> TestResult {
    let want = fixture("system");
    for (id, name) in &want {
        let d =
            system_doc(*id).ok_or_else(|| format!("no entry for system counter {id} ({name})"))?;
        assert_eq!(&d.constant, name, "system counter {id}");
    }
    let got: Vec<i32> = system_docs().iter().map(|d| d.id).collect();
    let mut sorted = got.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(got.len(), want.len());
    assert_eq!(
        sorted.len(),
        got.len(),
        "two entries share a system counter id"
    );
    Ok(())
}

#[test]
fn the_catalogue_is_for_the_aeron_this_tool_is_built_against() {
    let expected = "1.54.4";
    // An Aeron bump changes the built version: the catalogue and the id
    // fixture must be re-read against the new `AeronCounters.java`.
    assert_eq!(AERON_VERSION, expected);
    let built = ergo_aeron_tools::health::semver(Built::linked().aeron_version);
    assert_eq!(built, expected);
}

/// Type ids that appear in `AeronCounters.java` and nowhere else in Aeron
/// 1.54.4's Java and C sources: `EF_VI`, `VMA`, `ATS`, `DPDK`, standby and
/// transition module, selector and sequencer counters.
const fn listed_only(id: i32) -> bool {
    matches!(
        id,
        50..=63 | 65..=79 | 82..=95 | 220..=224 | 226..=231 | 300..=303 | 500..=570
    )
}

#[test]
fn an_id_with_nothing_behind_it_in_the_source_is_listed_not_explained() {
    for d in type_docs() {
        if listed_only(d.id) {
            assert_eq!(d.class, Class::Listed, "type id {}", d.id);
            // Nothing is claimed about its values.
            assert_eq!(d.normal(), NOT_STATED, "type id {}", d.id);
            assert_eq!(d.worrying(), NOT_STATED, "type id {}", d.id);
        } else {
            assert_eq!(d.class, Class::Documented, "type id {}", d.id);
        }
        assert!(!d.tracks.is_empty(), "type id {}", d.id);
        assert!(!d.constant.is_empty(), "type id {}", d.id);
    }
}

#[test]
fn a_documented_entry_has_every_part_of_its_explanation() {
    for d in type_docs().iter().chain(system_docs()) {
        if d.class != Class::Documented {
            continue;
        }
        // A normal value can be as short as "0." or "ACTIVE.".
        for (part, text, least) in [
            ("meaning", d.meaning(), 20),
            ("normal", d.normal(), 2),
            ("worrying", d.worrying(), 20),
            ("support", d.support(), 20),
        ] {
            assert!(
                text.len() >= least,
                "{} ({}): {part} is empty or a stub",
                d.name,
                d.id
            );
        }
    }
}

#[test]
fn an_unknown_counter_is_said_to_be_unknown_and_never_panics() {
    let e = explain(&counter(900, 9999, 7, "something newer"));
    assert_eq!(e.class, Class::Unknown);
    assert!(e.doc.is_none());
    assert_eq!(
        e.description,
        "not documented for this Aeron version: type id 9999, label \"something newer\""
    );
    // A newer driver's extra system counter, and a negative or huge id.
    let e = explain(&counter(77, 0, 1, "Brand new counter"));
    assert_eq!(e.class, Class::Unknown);
    assert!(
        e.description.contains("system counter id 77"),
        "{}",
        e.description
    );
    for type_id in [i32::MIN, -1, 8, 206, 1000, i32::MAX] {
        let e = explain(&counter(1, type_id, i64::MIN, ""));
        assert_eq!(e.class, Class::Unknown, "type id {type_id}");
    }
}

#[test]
fn a_system_counter_is_found_by_its_id_whatever_its_label() {
    // The tests' hand-built reads label them `system N`; a real driver's
    // label is Aeron's own text.
    for label in ["system 14", "Invalid packets"] {
        let e = explain(&counter(14, 0, 3, label));
        assert_eq!(e.name, "invalid packets");
        assert_eq!(e.class, Class::Documented);
    }
}

#[test]
fn a_state_counter_shows_the_state_its_value_stands_for() {
    // Cluster.Role: 0 follower, 1 candidate, 2 leader.
    let e = explain(&counter(5, 201, 2, "Cluster node role - clusterId=0"));
    assert_eq!(e.value_text.as_deref(), Some("LEADER"));
    let e = explain(&counter(5, 201, 9, "Cluster node role - clusterId=0"));
    assert_eq!(
        e.value_text.as_deref(),
        Some("not a state this Aeron defines: 9")
    );
    // The version counter composes major, minor and patch.
    let v = (1 << 16) | (54 << 8) | 4;
    let e = explain(&counter(
        34,
        0,
        v,
        "Aeron software: version=1.54.4 commit=0",
    ));
    assert_eq!(e.value_text.as_deref(), Some("1.54.4"));
    // A channel status.
    let e = explain(&counter(8, 6, 1, "snd-channel: aeron:udp?endpoint=a:1"));
    assert_eq!(e.value_text.as_deref(), Some("ACTIVE"));
    let e = explain(&counter(8, 6, -1, "snd-channel: aeron:udp?endpoint=a:1"));
    assert_eq!(e.value_text.as_deref(), Some("ERRORED"));
}

#[test]
fn a_position_counter_says_where_to_look_next() {
    let e = explain(&counter(3, 4, 4096, "sub-pos: 7 1 1001 aeron:ipc"));
    assert_eq!(e.name, "sub-pos");
    assert!(e.description.contains("Subscriber"), "{}", e.description);
    assert!(
        e.support.to_lowercase().contains("pub-pos"),
        "{}",
        e.support
    );
}

/// A driver agent whose command queue overflows is never `OK`, whichever
/// agent it is.
#[test]
fn every_proxy_fail_counter_is_watched() {
    let proxies: Vec<_> = system_docs()
        .iter()
        .filter(|d| d.constant.ends_with("PROXY_FAILS"))
        .collect();
    assert_eq!(proxies.len(), 4, "{proxies:?}");
    let ok: Vec<_> = proxies
        .iter()
        .filter(|d| {
            let mut now = common::healthy(10_000);
            common::set(&mut now, d.id, 1);
            let mark = None::<&std::collections::HashMap<i32, i64>>;
            judge(None, &now, mark, common::BUILT).verdict == Verdict::Ok
        })
        .map(|d| d.constant)
        .collect();
    assert_eq!(ok, Vec::<&str>::new(), "not watched");
}
