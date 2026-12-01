//! What counts as a stopped driver after `driver terminate` (review fix SF2):
//! only its files gone, its start time changed or its heartbeat cleared. A
//! stale heartbeat or a read that fails is never "stopped", so a paused or
//! unreadable driver can never be taken for a dead one.

use ergo_aeron_tools::actions::{Liveness, classify};
use ergo_aeron_tools::snapshot::Pulse;

const NOW: i64 = 1_800_000_000_000;

const fn before() -> Pulse {
    Pulse {
        pid: 4121,
        start_ms: NOW - 60_000,
        heartbeat_ms: NOW - 5,
        client_liveness_timeout_ns: 10_000_000_000,
    }
}

fn after(change: impl FnOnce(&mut Pulse)) -> Pulse {
    let mut p = before();
    change(&mut p);
    p
}

#[test]
fn a_fresh_heartbeat_is_running() {
    let p = after(|p| p.heartbeat_ms = NOW - 9_999);
    assert_eq!(classify(&before(), Some(&p), NOW, false), Liveness::Running);
    // The age must pass the liveness timeout, not reach it.
    let edge = after(|p| p.heartbeat_ms = NOW - 10_000);
    assert_eq!(
        classify(&before(), Some(&edge), NOW, false),
        Liveness::Running
    );
}

#[test]
fn a_stale_heartbeat_is_not_responding_never_stopped() {
    let p = after(|p| p.heartbeat_ms = NOW - 10_001);
    assert_eq!(
        classify(&before(), Some(&p), NOW, false),
        Liveness::NotResponding { age_ms: 10_001 }
    );
}

#[test]
fn a_cleared_heartbeat_is_stopped() {
    let p = after(|p| p.heartbeat_ms = -1);
    assert_eq!(classify(&before(), Some(&p), NOW, false), Liveness::Stopped);
}

#[test]
fn another_start_time_or_pid_is_stopped() {
    let started = after(|p| p.start_ms += 1);
    assert_eq!(
        classify(&before(), Some(&started), NOW, false),
        Liveness::Stopped
    );
    let pid = after(|p| p.pid += 1);
    assert_eq!(
        classify(&before(), Some(&pid), NOW, false),
        Liveness::Stopped
    );
}

#[test]
fn a_failed_read_is_stopped_only_when_the_files_are_gone() {
    assert_eq!(classify(&before(), None, NOW, true), Liveness::Stopped);
    assert_eq!(classify(&before(), None, NOW, false), Liveness::Unknown);
}

#[test]
fn a_stale_heartbeat_and_a_failed_read_together_are_still_unknown() {
    // The old rule counted both as stopped.
    let stale = Pulse {
        heartbeat_ms: NOW - 60_000,
        ..before()
    };
    assert_eq!(classify(&stale, None, NOW, false), Liveness::Unknown);
}
