//! The health line (C1) and the version guard (C7).

use std::collections::HashMap;

use serde::Serialize;

use crate::archive::readable_lags;
use crate::counter_docs::{Watch, doc, system_doc};
use crate::snapshot::{AERON_VERSION_LABEL, Counter, Delta, Pulse, Snapshot};
use crate::streams::{IPC_PREFIX, streams};
use crate::tables::clean;

/// How the health line reads the counter of type `type_id` (0: a system
/// counter) and id `id`, as its catalogue entry ([`crate::counter_docs`])
/// says.
#[must_use]
pub fn watch(type_id: i32, id: i32) -> Option<Watch> {
    if type_id == 0 {
        system_doc(id)
    } else {
        doc(type_id)
    }?
    .watch
}

/// The `CnC` layout version this tool was built against
/// (`AERON_CNC_VERSION` in Aeron 1.54.4's `aeron_cnc_file_descriptor.h`:
/// `aeron_semantic_version_compose(0, 2, 0)`).
pub const BUILT_CNC_VERSION: i32 = 2 << 8;

/// Number of system counters the built Aeron defines (ids 0 to 45 in
/// `aeron_system_counters.h`).
pub const BUILT_SYSTEM_COUNTERS: usize = 46;

/// The shortest time between two reads over which a recording that has not
/// moved is reported: closer reads can catch a busy recorder between writes.
const STANDING_MS: i64 = 500;

/// How the driver looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Verdict {
    /// Every watched counter flat, driver alive, versions as built.
    #[default]
    #[serde(rename = "OK")]
    Ok,
    /// A watched counter is non-zero since start or the mark, an IPC publisher
    /// is back-pressured, a recording stands still behind its stream, a
    /// version differs or the read is partial.
    #[serde(rename = "WARN")]
    Warn,
    /// The driver's heartbeat is older than its liveness timeout, or a
    /// watched counter rose between the last two reads.
    #[serde(rename = "ALARM")]
    Alarm,
}

impl std::fmt::Display for Verdict {
    /// `OK`, `WARN` or `ALARM`, as every front end shows it.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Ok => "OK",
            Self::Warn => "WARN",
            Self::Alarm => "ALARM",
        })
    }
}

/// The health line: one verdict and why.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Health {
    /// The verdict.
    pub verdict: Verdict,
    /// One line per reason, worst first.
    pub reasons: Vec<String>,
}

impl std::fmt::Display for Health {
    /// The table form: the verdict, then each reason on a line of its own,
    /// indented, with no newline at the end.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.verdict)?;
        self.reasons.iter().try_for_each(|r| write!(f, "\n  {r}"))
    }
}

/// The versions this tool was built against, for the guard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Built {
    /// `CnC` layout version.
    pub cnc_version: i32,
    /// Aeron version, composed as `major << 16 | minor << 8 | patch`.
    pub aeron_version: i64,
    /// How many system counters that Aeron defines.
    pub system_counters: usize,
}

impl Built {
    /// The versions of the Aeron this binary links.
    #[must_use]
    pub fn linked() -> Self {
        Self {
            cnc_version: BUILT_CNC_VERSION,
            aeron_version: (i64::from(ergo_aeron::Aeron::version_major()) << 16)
                | (i64::from(ergo_aeron::Aeron::version_minor()) << 8)
                | i64::from(ergo_aeron::Aeron::version_patch()),
            system_counters: BUILT_SYSTEM_COUNTERS,
        }
    }
}

/// `major.minor.patch` of a composed semantic version.
#[must_use]
pub fn semver(v: i64) -> String {
    format!("{}.{}.{}", (v >> 16) & 0xff, (v >> 8) & 0xff, v & 0xff)
}

/// C7: what differs from the Aeron this tool was built against, one line each.
#[must_use]
pub fn version_guard(s: &Snapshot, built: Built) -> Vec<String> {
    let mut out = Vec::new();
    if s.driver.cnc_version != built.cnc_version {
        out.push(format!(
            "CnC version {} differs from the {} this tool was built for",
            semver(i64::from(s.driver.cnc_version)),
            semver(i64::from(built.cnc_version))
        ));
    }
    match s.driver.aeron_version {
        Some(v) if v != built.aeron_version => out.push(format!(
            "driver runs Aeron {}, this tool was built for {}: counter labels may not match",
            semver(v),
            semver(built.aeron_version)
        )),
        None => out.push(format!(
            "no \"{AERON_VERSION_LABEL}\" counter: the driver's Aeron version is unknown"
        )),
        Some(_) => {}
    }
    let system = s.counters.iter().filter(|c| c.type_id == 0).count();
    if system != built.system_counters {
        out.push(format!(
            "driver has {system} system counters, this tool knows {}",
            built.system_counters
        ));
    }
    out
}

fn watched(c: &Counter) -> bool {
    watch(c.type_id, c.id) == Some(Watch::Flat)
}

fn gauge(c: &Counter) -> bool {
    watch(c.type_id, c.id) == Some(Watch::Gauge)
}

/// C1: judge `now`, given the read before it and the mark baseline (counter
/// id to value; counters missing from it count from zero).
#[must_use]
pub fn judge(
    previous: Option<&Snapshot>,
    now: &Snapshot,
    mark: Option<&HashMap<i32, i64, impl std::hash::BuildHasher>>,
    built: Built,
) -> Health {
    judge_delta(previous.map(Delta::from).as_ref(), now, mark, built)
}

/// Why a readable snapshot no longer represents a live driver.
#[derive(Debug, thiserror::Error)]
pub(crate) enum DriverGone {
    /// The driver cleared its heartbeat on shutdown.
    #[error("driver closed (its heartbeat is cleared): driver gone")]
    Closed,
    /// The last heartbeat has expired.
    #[error("driver heartbeat {age} ms old (liveness timeout {timeout} ms): driver gone")]
    Stale { age: i64, timeout: i64 },
}

/// Check the heartbeat at the time of this read, including on a copied snapshot.
pub(crate) const fn driver_liveness(now: &Snapshot) -> Result<(), DriverGone> {
    let d = &now.driver;
    Pulse {
        pid: d.pid,
        start_ms: d.start_ms,
        heartbeat_ms: d.heartbeat_ms,
        client_liveness_timeout_ns: d.client_liveness_timeout_ns,
    }
    .liveness(now.taken_ms)
}

impl Pulse {
    /// Whether this is a live driver's header at `now_ms`.
    pub(crate) const fn liveness(&self, now_ms: i64) -> Result<(), DriverGone> {
        let (age, timeout) = (self.heartbeat_age_ms(now_ms), self.liveness_ms());
        if self.heartbeat_ms < 0 {
            Err(DriverGone::Closed)
        } else if age > timeout {
            Err(DriverGone::Stale { age, timeout })
        } else {
            Ok(())
        }
    }
}

pub(crate) fn judge_delta(
    previous: Option<&Delta>,
    now: &Snapshot,
    mark: Option<&HashMap<i32, i64, impl std::hash::BuildHasher>>,
    built: Built,
) -> Health {
    let mut alarms = Vec::new();
    let mut warns = Vec::new();
    if let Err(reason) = driver_liveness(now) {
        alarms.push(reason.to_string());
    }
    // First of the warnings: it is happening now, and names the stream. IPC
    // back pressure does not increment the sender flow-control counter.
    for stream in streams(now) {
        if stream.channel.starts_with(IPC_PREFIX)
            && stream.headroom_pct == Some(0.0)
            && let Some(behind @ 1..) = stream.slowest_backlog
        {
            warns.push(format!(
                "IPC stream {} session {}: publisher at its limit, slowest subscriber {behind} bytes behind",
                stream.stream_id, stream.session_id
            ));
        }
    }
    if let Some(previous) = previous {
        let ms = now.taken_ms.saturating_sub(previous.taken_ms);
        for l in readable_lags(now) {
            if ms >= STANDING_MS
                // Behind at both: a burst just before the second read is not a stall.
                && previous.behind.get(&l.counter_id) == Some(&l.recorded)
                && let Some(behind @ 1..) = l.lag
            {
                warns.push(format!(
                    "recording {} of stream {} session {}: stood at {} for {ms} ms, {behind} bytes behind",
                    l.recording_id, l.stream_id, l.session_id, l.recorded
                ));
            }
        }
    }
    let mut flagged = false;
    for c in now.counters.iter().filter(|c| watched(c)) {
        let rose = previous
            .and_then(|p| p.values.get(&c.id))
            .map_or(0, |&b| c.value.saturating_sub(b));
        let since = c
            .value
            .saturating_sub(mark.and_then(|m| m.get(&c.id)).copied().unwrap_or(0));
        if rose > 0 {
            alarms.push(format!("{}: rose by {rose} to {}", c.label, c.value));
            flagged = true;
        } else if since > 0 {
            warns.push(format!("{}: {since}", c.label));
            flagged = true;
        }
    }
    warns.extend(version_guard(now, built));
    warns.extend(now.notes.iter().cloned());
    if flagged {
        // Last: context for the lines above, not a finding. A zero gauge is an
        // agent that never ran (shared threading modes).
        for g in now.counters.iter().filter(|c| gauge(c) && c.value != 0) {
            warns.push(format!("{}: {} ns", g.label, g.value));
        }
    }
    let verdict = if !alarms.is_empty() {
        Verdict::Alarm
    } else if !warns.is_empty() {
        Verdict::Warn
    } else {
        Verdict::Ok
    };
    alarms.extend(warns);
    Health {
        verdict,
        // Reasons quote counter labels, which come from the driver.
        reasons: alarms.iter().map(|r| clean(r)).collect(),
    }
}
