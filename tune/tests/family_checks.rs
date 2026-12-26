//! T26, the declared instance family against the host's CPU layout and the
//! pinning map: fixture trees that pass (c7i with one thread a core), fail
//! loudly (wrong vendor, SMT siblings counted as cores, an offline map CPU)
//! and cannot be judged (an unknown family, unreadable topology).
#![allow(missing_docs)]

mod common;

use common::{c7i_tuned, c9g_tuned};
use ergon_tune::{
    Finding, HostCheckPolicy, HotSet, Role, Severity, Status, t26_family_layout,
    unknown_stops_require,
};

type R = Result<(), Box<dyn std::error::Error>>;

fn warned(v: &[Finding]) -> Vec<&Finding> {
    v.iter().filter(|f| f.is_warning()).collect()
}

#[test]
fn t26_is_ok_when_the_map_matches_c7i_with_threads_per_core_1() -> R {
    let f = c7i_tuned("t26-c7i")?;
    // One CPU per physical core (1, 2, 3 — not their twins 5, 6, 7).
    let hot = HotSet::new()
        .with(1, Role::Loop)
        .with(2, Role::Sender)
        .with(3, Role::Receiver);
    let found = t26_family_layout(&f.host(), "c7i", &hot);
    assert!(warned(&found).is_empty(), "{found:#?}");
    assert!(
        found.last().is_some_and(|f| f.status == Status::Ok),
        "{found:#?}"
    );
    Ok(())
}

#[test]
fn t26_warns_when_the_vendor_does_not_match_the_family() -> R {
    let f = c7i_tuned("t26-vendor")?;
    f.file(
        "/proc/cpuinfo",
        "processor\t: 0\nvendor_id\t: AuthenticAMD\ncpu family\t: 25\nflags\t\t: fpu tsc\n",
    )?;
    let hot = HotSet::new().with(1, Role::Loop);
    let found = t26_family_layout(&f.host(), "c7i", &hot);
    let bad = warned(&found);
    assert_eq!(bad.len(), 1, "{found:#?}");
    let v = bad[0];
    assert_eq!(v.id, "T26");
    for part in [
        "declared family c7i (Intel)",
        "this host's CPU is AMD",
        "Fix:",
        "never the pod's",
    ] {
        assert!(v.message.contains(part), "{part:?} not in {v}");
    }
    // A mismatch is a warning, so require refuses; unknown also stops
    // require (T26 proves a property of this map).
    assert!(unknown_stops_require("T26"));
    let refusal = HostCheckPolicy::Require.refusal(&found);
    assert!(refusal.is_some(), "{found:#?}");
    Ok(())
}

#[test]
fn t26_warns_when_a_one_thread_family_has_smt() -> R {
    let f = c7i_tuned("t26-smt")?;
    // Declare c7a (one thread per core) on a two-thread host: wrong family.
    let hot = HotSet::new().with(1, Role::Loop);
    let found = t26_family_layout(&f.host(), "c7a", &hot);
    // c7i_tuned's vendor is Intel, so the vendor check fires first.
    let bad = warned(&found);
    assert_eq!(bad.len(), 1, "{found:#?}");
    assert!(
        bad[0].message.contains("declared family c7a (AMD)"),
        "{:#?}",
        bad[0]
    );
    assert!(
        bad[0].message.contains("this host's CPU is Intel"),
        "{:#?}",
        bad[0]
    );
    Ok(())
}

#[test]
fn t26_warns_when_the_map_treats_smt_siblings_as_cores() -> R {
    let f = c7i_tuned("t26-siblings")?;
    // 1 and 5 are siblings on c7i_tuned: the map counts one core as two.
    let hot = HotSet::new().with(1, Role::Loop).with(5, Role::Sender);
    let found = t26_family_layout(&f.host(), "c7i", &hot);
    let bad = warned(&found);
    assert_eq!(bad.len(), 1, "{found:#?}");
    let v = bad[0];
    for part in [
        "treats SMT siblings as separate cores",
        "CPU 1 (loop)",
        "CPU 5 (sender)",
        "one CPU per physical core (0-3)",
        "ThreadsPerCore",
        "full-pcpus-only",
    ] {
        assert!(v.message.contains(part), "{part:?} not in {v}");
    }
    // A wrong map fails loudly under require.
    assert!(
        HostCheckPolicy::Require.refusal(&found).is_some(),
        "{found:#?}"
    );
    Ok(())
}

#[test]
fn t26_agrees_with_t8_on_roles_that_may_share_a_core() -> R {
    let f = c7i_tuned("t26-t8")?;
    // A housekeeping thread on the loop's sibling is T8's info, not a wrong
    // map; an SQPOLL thread on its loop's sibling is the one-core io_uring
    // layout T8 accepts.
    for hot in [
        HotSet::new()
            .with(1, Role::Loop)
            .with(5, Role::Housekeeping),
        HotSet::new().with(1, Role::Loop).with(5, Role::SqPoll),
    ] {
        let found = t26_family_layout(&f.host(), "c7i", &hot);
        assert!(warned(&found).is_empty(), "{found:#?}");
    }
    Ok(())
}

#[test]
fn t26_warns_on_threads_per_core_when_the_vendor_matches() -> R {
    let f = c7i_tuned("t26-tpc")?;
    // An AMD host with two threads a core declared c7a (one): the thread
    // branch, not the vendor branch.
    f.file(
        "/proc/cpuinfo",
        "processor\t: 0\nvendor_id\t: AuthenticAMD\ncpu family\t: 25\nflags\t\t: fpu tsc\n",
    )?;
    let found = t26_family_layout(&f.host(), "c7a", &HotSet::new().with(1, Role::Loop));
    let bad = warned(&found);
    assert_eq!(bad.len(), 1, "{found:#?}");
    assert!(
        bad[0].message.contains("2 threads per core"),
        "{:#?}",
        bad[0]
    );
    assert!(
        HostCheckPolicy::Require.refusal(&found).is_some(),
        "{found:#?}"
    );
    Ok(())
}

#[test]
fn t26_is_unknown_when_the_vendor_cannot_be_matched() -> R {
    let f = c7i_tuned("t26-vendor-unknown")?;
    f.file(
        "/proc/cpuinfo",
        "processor\t: 0\nvendor_id\t: HygonGenuine\nflags\t\t: fpu tsc\n",
    )?;
    let found = t26_family_layout(&f.host(), "c7i", &HotSet::new().with(1, Role::Loop));
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].is_unknown(), "{:#?}", found[0]);
    assert!(
        HostCheckPolicy::Require.refusal(&found).is_some(),
        "{found:#?}"
    );
    Ok(())
}

#[test]
fn t26_is_unknown_without_topology() -> R {
    let f = common::Fixture::empty("t26-no-topology")?;
    f.platform("Amazon EC2", "c7i.2xlarge", false)?
        .file("/sys/devices/system/cpu/online", "0-7\n")?;
    let found = t26_family_layout(&f.host(), "c7i", &HotSet::new().with(1, Role::Loop));
    assert!(found.iter().any(Finding::is_unknown), "{found:#?}");
    assert!(
        HostCheckPolicy::Require.refusal(&found).is_some(),
        "{found:#?}"
    );
    Ok(())
}

#[test]
fn t26_warns_when_a_map_cpu_is_not_online() -> R {
    let f = c7i_tuned("t26-offline")?;
    f.file("/sys/devices/system/cpu/online", "0-3\n")?;
    let hot = HotSet::new().with(7, Role::Loop);
    let found = t26_family_layout(&f.host(), "c7i", &hot);
    let bad = warned(&found);
    assert_eq!(bad.len(), 1, "{found:#?}");
    assert!(bad[0].message.contains("CPU 7"), "{:#?}", bad[0]);
    assert!(bad[0].message.contains("not online"), "{:#?}", bad[0]);
    assert!(
        bad[0].message.contains("online CPUs (0-3)"),
        "{:#?}",
        bad[0]
    );
    assert!(
        HostCheckPolicy::Require.refusal(&found).is_some(),
        "{found:#?}"
    );
    Ok(())
}

#[test]
fn t26_is_ok_on_graviton_with_a_one_thread_map() -> R {
    let f = c9g_tuned("t26-c9g")?;
    let hot = HotSet::new()
        .with(1, Role::Loop)
        .with(2, Role::Sender)
        .with(3, Role::Receiver);
    let found = t26_family_layout(&f.host(), "c9g", &hot);
    assert!(warned(&found).is_empty(), "{found:#?}");
    assert!(
        found.last().is_some_and(|f| f.status == Status::Ok),
        "{found:#?}"
    );
    Ok(())
}

#[test]
fn t26_is_unknown_for_a_family_outside_the_table() -> R {
    let f = c7i_tuned("t26-unknown-family")?;
    let hot = HotSet::new().with(1, Role::Loop);
    let found = t26_family_layout(&f.host(), "m5", &hot);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].is_unknown(), "{:#?}", found[0]);
    assert!(
        found[0].message.contains("c7i, c7a, c8g, c9g"),
        "{:#?}",
        found[0]
    );
    // An unproven map must fail closed under require.
    assert!(unknown_stops_require("T26"));
    let refusal = HostCheckPolicy::Require.refusal(&found);
    assert!(refusal.is_some(), "{found:#?}");
    Ok(())
}

#[test]
fn t26_accepts_a_family_with_a_size_suffix() -> R {
    let f = c7i_tuned("t26-size")?;
    let hot = HotSet::new().with(1, Role::Loop);
    let found = t26_family_layout(&f.host(), "c7i.2xlarge", &hot);
    assert!(warned(&found).is_empty(), "{found:#?}");
    assert!(
        found.last().is_some_and(|f| f.status == Status::Ok),
        "{found:#?}"
    );
    Ok(())
}

#[test]
fn t26_warns_when_the_host_is_another_family_of_the_same_vendor() -> R {
    let f = c9g_tuned("t26-c8g-on-c9g")?;
    let found = t26_family_layout(&f.host(), "c8g", &HotSet::new().with(1, Role::Loop));
    let bad = warned(&found);
    assert_eq!(bad.len(), 1, "{found:#?}");
    assert!(
        bad[0]
            .message
            .contains("declared family c8g but this host is c9g.2xlarge"),
        "{:#?}",
        bad[0]
    );
    Ok(())
}

#[test]
fn t26_accepts_any_family_that_is_the_hosts_own() -> R {
    let f = c9g_tuned("t26-m8g")?;
    f.file("/sys/class/dmi/id/product_name", "m8g.2xlarge\n")?;
    let found = t26_family_layout(&f.host(), "m8g", &HotSet::new().with(1, Role::Loop));
    assert!(warned(&found).is_empty(), "{found:#?}");
    assert!(
        found.last().is_some_and(|f| f.status == Status::Ok),
        "{found:#?}"
    );
    Ok(())
}

#[test]
fn t26_is_unknown_for_the_hosts_own_family_when_the_vendor_cannot_be_read() -> R {
    let f = c9g_tuned("t26-m8g-no-vendor")?;
    f.file("/sys/class/dmi/id/product_name", "m8g.2xlarge\n")?;
    f.file("/proc/cpuinfo", "processor\t: 0\n")?;
    let found = t26_family_layout(&f.host(), "m8g", &HotSet::new().with(1, Role::Loop));
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].is_unknown(), "{:#?}", found[0]);
    assert!(
        HostCheckPolicy::Require.refusal(&found).is_some(),
        "{found:#?}"
    );
    Ok(())
}

#[test]
fn t26_severity_is_warn_so_require_refuses() -> R {
    let f = c7i_tuned("t26-sev")?;
    f.file(
        "/proc/cpuinfo",
        "processor\t: 0\nvendor_id\t: AuthenticAMD\ncpu family\t: 25\nflags\t\t: fpu tsc\n",
    )?;
    let found = t26_family_layout(&f.host(), "c7i", &HotSet::new().with(1, Role::Loop));
    assert!(
        found
            .iter()
            .any(|f| f.is_finding() && f.severity == Severity::Warn),
        "{found:#?}"
    );
    Ok(())
}
