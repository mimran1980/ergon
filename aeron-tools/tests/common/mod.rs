//! Hand-built snapshots: the core's tests need no driver.

#![allow(dead_code, missing_docs)]

pub mod driver;

use ergo_aeron_tools::health::{BUILT_CNC_VERSION, BUILT_SYSTEM_COUNTERS};
use ergo_aeron_tools::snapshot::StreamKey;
use ergo_aeron_tools::{Built, Counter, Driver, Snapshot};

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Where the binary keeps its history in the tests: under the test scratch,
/// never the user's own state directory.
pub fn state_home() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("state")
}

/// The `ergo-aeron` binary with stdin closed and `XDG_STATE_HOME` set to
/// [`state_home`], so no test writes the user's history.
pub fn ergo_aeron() -> std::process::Command {
    // `ERGO_AERON_BIN` runs the tests against another build (an older one,
    // to see a new test fail there first).
    let bin = std::env::var_os("ERGO_AERON_BIN")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_ergo-aeron").into());
    let mut command = std::process::Command::new(bin);
    // An exported colour variable would dress the tables the tests compare.
    command
        .env_remove("NO_COLOR")
        .env_remove("CLICOLOR_FORCE")
        .env_remove("CLICOLOR")
        // Safe mode reads the host name and these: never this machine's.
        .env_remove("ERGO_AERON_SAFE")
        .env_remove("ERGO_AERON_PROD")
        .env_remove("NODE_NAME")
        .env("ERGO_AERON_PROD_PATTERNS", "")
        .env("XDG_STATE_HOME", state_home())
        .stdin(std::process::Stdio::null());
    command
}

/// Aeron 1.54.3, composed as `major << 16 | minor << 8 | patch`.
pub const VERSION: i64 = (1 << 16) | (54 << 8) | 3;

/// What the hand-built snapshots claim to be built against.
pub const BUILT: Built = Built {
    cnc_version: BUILT_CNC_VERSION,
    aeron_version: VERSION,
    system_counters: BUILT_SYSTEM_COUNTERS,
};

/// Labels of the system counters the tests look at; the rest are `system N`.
fn system_label(id: i32) -> String {
    match id {
        14 => "Invalid packets".into(),
        18 => "Sender flow control limits, i.e. back-pressure events".into(),
        26 => "Conductor max cycle time doing its work in ns".into(),
        34 => "Aeron software: version=1.54.3 commit=0".into(),
        other => format!("system {other}"),
    }
}

/// A live, healthy driver read at `taken_ms`: every system counter zero
/// except the version.
pub fn healthy(taken_ms: i64) -> Snapshot {
    let counters = (0..i32::try_from(BUILT_SYSTEM_COUNTERS).unwrap_or(0))
        .map(|id| Counter {
            id,
            type_id: 0,
            value: if id == 34 { VERSION } else { 0 },
            label: system_label(id),
            stream: None,
        })
        .collect();
    Snapshot {
        taken_ms,
        driver: Driver {
            dir: "/dev/shm/aeron-test".into(),
            pid: 4121,
            cnc_version: BUILT_CNC_VERSION,
            start_ms: taken_ms - 60_000,
            heartbeat_ms: taken_ms - 3,
            client_liveness_timeout_ns: 10_000_000_000,
            aeron_version: Some(VERSION),
            to_driver_buffer: 1_048_576,
            to_clients_buffer: 1_048_576,
            counter_metadata_buffer: 4_194_304,
            counter_values_buffer: 1_048_576,
            error_log_buffer: 1_048_576,
        },
        counters,
        errors: Vec::new(),
        losses: Vec::new(),
        notes: Vec::new(),
        details: std::collections::BTreeMap::new(),
    }
}

/// Set system counter `id` (or any counter with that id) to `value`.
pub fn set(s: &mut Snapshot, id: i32, value: i64) {
    if let Some(c) = s.counters.iter_mut().find(|c| c.id == id) {
        c.value = value;
    }
}

/// A driver with three IPC streams: 1 healthy, 2 lagging (its publisher has
/// a tenth of its window left) and 3 dead (a publication nobody subscribes to).
pub fn three_streams() -> Snapshot {
    let mut s = healthy(10_000);
    let ipc = "aeron:ipc";
    s.counters.extend([
        position(100, 12, 1, (11, 1), ipc, 500),
        position(101, 1, 1, (11, 1), ipc, 1000),
        position(102, 4, 2, (11, 1), ipc, 500),
        position(110, 12, 3, (12, 2), ipc, 900),
        position(111, 1, 3, (12, 2), ipc, 1000),
        position(112, 4, 4, (12, 2), ipc, 0),
        position(120, 12, 5, (13, 3), ipc, 5),
        position(121, 1, 5, (13, 3), ipc, 1000),
    ]);
    s
}

/// A stream position counter.
pub fn position(
    id: i32,
    type_id: i32,
    registration_id: i64,
    (session_id, stream_id): (i32, i32),
    channel: &str,
    value: i64,
) -> Counter {
    Counter {
        id,
        type_id,
        value,
        label: format!("type {type_id}: {registration_id} {session_id} {stream_id} {channel}"),
        stream: Some(StreamKey {
            registration_id,
            session_id,
            stream_id,
            channel: channel.into(),
        }),
    }
}
