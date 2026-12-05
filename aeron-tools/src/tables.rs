//! The tab table, and each tab as a text table and as JSON: one source for
//! the terminal, the command line and the book.

use std::collections::HashMap;
use std::fmt::Write as _;

use serde::Serialize;
use serde_json::{Value, json};
use unicode_width::UnicodeWidthChar as _;

use crate::health::{Built, judge};
use crate::snapshot::Snapshot;
use crate::streams::{IPC_PREFIX, streams};

/// A tab of the driver view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum Tab {
    /// Every counter, with rates (`AeronStat`).
    Counters,
    /// One row per stream with every position (`StreamStat`, `BacklogStat`).
    Streams,
    /// The distinct-error log (`ErrorStat`).
    Errors,
    /// The loss report (`LossStat`).
    Loss,
    /// `CnC` metadata, versions and heartbeat (`DriverTool`).
    Driver,
    /// One stream's messages, read passively from its log file and decoded.
    Messages,
    /// An archive's recordings, read on its control session (`--control`),
    /// with each active recording's lag (C4).
    Recordings,
    /// One recording's messages, replayed through the control session and
    /// decoded.
    Payload,
    /// An archive directory read as files (`--archive-dir`): the catalogue,
    /// the mark file, and disk use (C5).
    ArchiveDir,
}

impl Tab {
    /// Whether this tab is an archive tab, shown only when its source
    /// (`--control` or `--archive-dir`) was given.
    #[must_use]
    pub const fn is_archive(self) -> bool {
        matches!(self, Self::Recordings | Self::Payload | Self::ArchiveDir)
    }

    /// Whether this tab lists decoded messages, with their preview and the
    /// counts per type.
    #[must_use]
    pub const fn is_messages(self) -> bool {
        matches!(self, Self::Messages | Self::Payload)
    }
}

/// One row of the tab table: the terminal's tabs and the subcommands both
/// come from it.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct TabInfo {
    /// The tab.
    pub tab: Tab,
    /// Its title on screen.
    pub title: &'static str,
    /// Its subcommand.
    pub subcommand: &'static str,
    /// The Aeron 1.54.3 tool it stands in for.
    pub aeron_tool: &'static str,
    /// What it shows.
    pub about: &'static str,
}

/// The tab table, in screen order.
pub const TABS: [TabInfo; 9] = [
    TabInfo {
        tab: Tab::Counters,
        title: "Counters",
        subcommand: "counters",
        aeron_tool: "AeronStat",
        about: "every counter: value, change per second, change since the mark",
    },
    TabInfo {
        tab: Tab::Streams,
        title: "Streams",
        subcommand: "streams",
        aeron_tool: "StreamStat, BacklogStat",
        about: "one row per stream: every position, backlog, the slowest subscriber and the publisher's headroom",
    },
    TabInfo {
        tab: Tab::Errors,
        title: "Errors",
        subcommand: "errors",
        aeron_tool: "ErrorStat",
        about: "distinct errors with their count, first and last time",
    },
    TabInfo {
        tab: Tab::Loss,
        title: "Loss",
        subcommand: "loss",
        aeron_tool: "LossStat",
        about: "per stream: gaps and bytes lost",
    },
    TabInfo {
        tab: Tab::Driver,
        title: "Driver",
        subcommand: "driver",
        aeron_tool: "DriverTool (pid, CnC metadata)",
        about: "pid, versions, buffer lengths, heartbeat age",
    },
    TabInfo {
        tab: Tab::Messages,
        title: "Messages",
        subcommand: "messages",
        aeron_tool: "none (LogInspector reads the same log file, offline)",
        about: "one stream's messages, read from its log file with no subscription, decoded with the schemas given; counts per message type",
    },
    TabInfo {
        tab: Tab::Recordings,
        title: "Recordings",
        subcommand: "recordings",
        aeron_tool: "none (the archive client's listRecordings and position queries)",
        about: "an archive's recordings from its control session, read requests only: positions, start and stop, stream, channel, session; each active recording's lag",
    },
    TabInfo {
        tab: Tab::Payload,
        title: "Payload",
        subcommand: "replay",
        aeron_tool: "none (the archive client's startReplay)",
        about: "one recording's messages, replayed through the control session and decoded with the schemas given; live while it records",
    },
    TabInfo {
        tab: Tab::ArchiveDir,
        title: "Archive dir",
        subcommand: "archive-dir",
        aeron_tool: "ArchiveTool (describe, describe-all, count-entries, capacity, pid, errors, dump, verify without marking)",
        about: "an archive directory read as files, never written: catalogue, mark file, segment files, disk use and time until full",
    },
];

/// A tab as rows of text.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Table {
    /// Column names.
    pub columns: Vec<&'static str>,
    /// Which columns sort as numbers.
    pub numeric: Vec<bool>,
    /// The rows.
    pub rows: Vec<Vec<String>>,
}

impl Table {
    /// The table as aligned text, a header line first, numbers right-aligned.
    #[must_use]
    pub fn render(&self) -> String {
        let mut width: Vec<usize> = self.columns.iter().map(|c| c.chars().count()).collect();
        for row in &self.rows {
            for (w, cell) in width.iter_mut().zip(row) {
                *w = (*w).max(cell.chars().count());
            }
        }
        let mut out = String::new();
        let mut line = |cells: &mut dyn Iterator<Item = &str>| {
            let mut text = String::new();
            for (i, cell) in cells.enumerate() {
                let w = width.get(i).copied().unwrap_or(0);
                let last = i + 1 == width.len();
                if i > 0 {
                    text.push_str("  ");
                }
                if self.numeric.get(i).copied().unwrap_or(false) {
                    let _ = write!(text, "{cell:>w$}");
                } else if last {
                    text.push_str(cell);
                } else {
                    let _ = write!(text, "{cell:<w$}");
                }
            }
            out.push_str(text.trim_end());
            out.push('\n');
        };
        line(&mut self.columns.iter().copied());
        for row in &self.rows {
            line(&mut row.iter().map(String::as_str));
        }
        out
    }
}

/// What a table is built from: the read shown, the read before it (for
/// rates) and the mark baseline (counter id to value).
#[derive(Clone, Copy, Debug)]
pub struct Source<'a> {
    /// The read shown.
    pub now: &'a Snapshot,
    /// The read before it.
    pub previous: Option<&'a Snapshot>,
    /// The mark baseline.
    pub mark: Option<&'a HashMap<i32, i64>>,
}

impl Source<'_> {
    /// The previous read's values by counter id, built once per table so a
    /// rate is a lookup rather than a scan.
    fn before(&self) -> HashMap<i32, i64> {
        self.previous
            .map(|p| p.counters.iter().map(|c| (c.id, c.value)).collect())
            .unwrap_or_default()
    }

    /// Change per second of counter `id` since the previous read, given
    /// that read's values from [`Self::before`].
    fn rate(&self, before: &HashMap<i32, i64>, id: i32, value: i64) -> Option<f64> {
        let p = self.previous?;
        let dt = self.now.taken_ms.saturating_sub(p.taken_ms);
        let before = *before.get(&id)?;
        #[allow(clippy::cast_precision_loss)] // a rate for display
        (dt > 0).then(|| value.saturating_sub(before) as f64 * 1000.0 / dt as f64)
    }

    fn since_mark(&self, id: i32, value: i64) -> Option<i64> {
        self.mark
            .map(|m| value.saturating_sub(m.get(&id).copied().unwrap_or(0)))
    }
}

/// The UTC calendar parts of `ms` since the epoch: the year, month, day,
/// hour, minute, second and millisecond.
///
/// A reader that shows a timestamp with its own precision (microseconds,
/// nanoseconds) takes the seconds and the fraction from here.
#[must_use]
pub fn utc_parts(ms: i64) -> (i64, u32, u32, u32, u32, u32, u32) {
    let days = ms.div_euclid(86_400_000);
    let rest = ms.rem_euclid(86_400_000);
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (
        year,
        u32::try_from(month).unwrap_or(0),
        u32::try_from(day).unwrap_or(0),
        u32::try_from(rest / 3_600_000).unwrap_or(0),
        u32::try_from(rest / 60_000 % 60).unwrap_or(0),
        u32::try_from(rest / 1000 % 60).unwrap_or(0),
        u32::try_from(rest % 1000).unwrap_or(0),
    )
}

/// UTC time of `ms` since the epoch: `YYYY-MM-DD HH:MM:SS.mmm`.
#[must_use]
pub fn utc(ms: i64) -> String {
    let (year, month, day, hour, minute, second, milli) = utc_parts(ms);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{milli:03}")
}

fn opt<T: ToString>(v: Option<T>) -> String {
    v.map_or_else(|| "-".into(), |v| v.to_string())
}

fn one_line(s: &str) -> String {
    s.lines().map(str::trim_end).collect::<Vec<_>>().join(" | ")
}

/// The Streams column listing every subscriber's position (C3).
const SUBSCRIBERS_COLUMN: usize = 8;

const STREAM_COLUMNS: [&str; 13] = [
    "stream",
    "session",
    "pub pos",
    "pub limit",
    "snd pos",
    "snd limit",
    "rcv hwm",
    "rcv pos",
    "subscribers (id@pos)",
    "slowest",
    "behind",
    "headroom %",
    "channel",
];

/// `s` safe to print on a terminal: a tab becomes a space and any other
/// control character a `?`, so labels, channels and error text read from
/// the driver can never move the cursor or retitle the window.
#[must_use]
pub fn clean(s: &str) -> String {
    s.chars().map(printable).collect()
}

/// One char as [`clean`] prints it.
pub(crate) const fn printable(c: char) -> char {
    match c {
        '\t' => ' ',
        c if c.is_control() => '?',
        c => c,
    }
}

/// The terminal columns `c` takes once [`printable`]. A char that takes none
/// is never drawn: the terminal UI draws char by char.
pub(crate) fn columns(c: char) -> usize {
    match c {
        // Zero in the Unicode tables; ratatui and terminals give them one.
        '\u{ff9e}' | '\u{ff9f}' => 1,
        c => c.width().unwrap_or(1),
    }
}

/// What identifies a row of `tab` across reads, so a selection can follow it.
///
/// The counter id; stream, session and channel of a stream, not its channel
/// text, which changes when its publication appears; an error's text; a loss
/// row's session, stream, channel and source; a driver field's name.
#[must_use]
pub fn row_key(tab: Tab, row: &[String]) -> String {
    let columns: &[usize] = match tab {
        Tab::Counters
        | Tab::Driver
        | Tab::Messages
        | Tab::Recordings
        | Tab::Payload
        | Tab::ArchiveDir => &[0],
        Tab::Streams => &[0, 1],
        Tab::Errors => &[3],
        Tab::Loss => &[4, 5, 6, 7],
    };
    let mut key = columns
        .iter()
        .filter_map(|&i| row.get(i).map(String::as_str))
        .collect::<Vec<_>>()
        .join("\u{1f}");
    if tab == Tab::Streams {
        let ipc = row.last().is_some_and(|c| c.starts_with(IPC_PREFIX));
        key.push_str(if ipc { "\u{1f}ipc" } else { "\u{1f}net" });
        // Two streams can share a session id and a stream id: the channel
        // tells them apart.
        if let Some(channel) = row.last() {
            key.push('\u{1f}');
            key.push_str(&crate::streams::channel_identity(channel));
        }
    }
    key
}

/// `tab` as a text table, every cell [`clean`].
#[must_use]
pub fn table(tab: Tab, src: Source<'_>) -> Table {
    let mut t = raw_table(tab, src);
    for cell in t.rows.iter_mut().flatten() {
        *cell = clean(cell);
    }
    t
}

fn raw_table(tab: Tab, src: Source<'_>) -> Table {
    let s = src.now;
    match tab {
        Tab::Counters => {
            let before = src.before();
            // A counter whose owner named itself says so, so the filter finds it.
            let names = crate::links::client_names(s);
            let label = |c: &crate::snapshot::Counter| match crate::links::owner_id(s, c)
                .and_then(|o| names.get(&o))
            {
                Some(name) if crate::links::client_name(&c.label).is_none() => {
                    format!("{}  [owner {name}]", c.label)
                }
                _ => c.label.clone(),
            };
            Table {
                columns: vec!["id", "type", "value", "per s", "since mark", "label"],
                numeric: vec![true, true, true, true, true, false],
                rows: s
                    .counters
                    .iter()
                    .map(|c| {
                        vec![
                            c.id.to_string(),
                            c.type_id.to_string(),
                            c.value.to_string(),
                            opt(src.rate(&before, c.id, c.value).map(|r| format!("{r:.0}"))),
                            opt(src.since_mark(c.id, c.value)),
                            label(c),
                        ]
                    })
                    .collect(),
            }
        }
        Tab::Streams => Table {
            columns: STREAM_COLUMNS.to_vec(),
            numeric: (0..STREAM_COLUMNS.len())
                .map(|i| i != SUBSCRIBERS_COLUMN && i + 1 != STREAM_COLUMNS.len())
                .collect(),
            rows: streams(s)
                .iter()
                .map(|st| {
                    vec![
                        st.stream_id.to_string(),
                        st.session_id.to_string(),
                        opt(st.publisher.and_then(|p| p.position)),
                        opt(st.publisher.and_then(|p| p.limit)),
                        opt(st.sender.and_then(|p| p.position)),
                        opt(st.sender.and_then(|p| p.limit)),
                        opt(st.receiver.and_then(|r| r.hwm)),
                        opt(st.receiver.and_then(|r| r.position)),
                        st.subscribers
                            .iter()
                            .map(|s| format!("{}@{}", s.registration_id, s.position))
                            .collect::<Vec<_>>()
                            .join(" "),
                        opt(st.slowest),
                        opt(st.slowest_backlog),
                        opt(st.headroom_pct.map(|h| format!("{h:.1}"))),
                        st.channel.clone(),
                    ]
                })
                .collect(),
        },
        Tab::Errors => Table {
            columns: vec!["count", "first (UTC)", "last (UTC)", "error"],
            numeric: vec![true, false, false, false],
            rows: s
                .errors
                .iter()
                .map(|e| {
                    vec![
                        e.count.to_string(),
                        utc(e.first_ms),
                        utc(e.last_ms),
                        one_line(&e.message),
                    ]
                })
                .collect(),
        },
        Tab::Loss => loss_table(s),
        Tab::Driver => driver_table(s),
        // Its rows come from the tap, not from a read of the driver
        // (`Monitor` fills them; the command line prints them itself).
        Tab::Messages | Tab::Payload => crate::messages::table(std::iter::empty()),
        // Their rows come from the archive, not the driver (`Monitor` holds
        // what the front end read; the command line prints them itself).
        Tab::Recordings | Tab::ArchiveDir => Table {
            columns: crate::archive_dir::RECORDING_COLUMNS
                .iter()
                .map(|c| c.0)
                .collect(),
            numeric: crate::archive_dir::RECORDING_COLUMNS
                .iter()
                .map(|c| c.2)
                .collect(),
            rows: Vec::new(),
        },
    }
}

fn loss_table(s: &Snapshot) -> Table {
    Table {
        columns: vec![
            "gaps",
            "bytes lost",
            "first (UTC)",
            "last (UTC)",
            "session",
            "stream",
            "channel",
            "source",
        ],
        numeric: vec![true, true, false, false, true, true, false, false],
        rows: s
            .losses
            .iter()
            .map(|l| {
                vec![
                    l.count.to_string(),
                    l.bytes.to_string(),
                    utc(l.first_ms),
                    utc(l.last_ms),
                    l.session_id.to_string(),
                    l.stream_id.to_string(),
                    l.channel.clone(),
                    l.source.clone(),
                ]
            })
            .collect(),
    }
}

fn driver_table(s: &Snapshot) -> Table {
    let d = &s.driver;
    let rows = [
        ("aeron dir", d.dir.clone()),
        ("pid", d.pid.to_string()),
        (
            "Aeron version",
            opt(d.aeron_version.map(crate::health::semver)),
        ),
        (
            "CnC version",
            crate::health::semver(i64::from(d.cnc_version)),
        ),
        ("started (UTC)", utc(d.start_ms)),
        ("heartbeat age ms", s.heartbeat_age_ms().to_string()),
        (
            "client liveness timeout ms",
            (d.client_liveness_timeout_ns / 1_000_000).to_string(),
        ),
        ("to-driver buffer", d.to_driver_buffer.to_string()),
        ("to-clients buffer", d.to_clients_buffer.to_string()),
        (
            "counter metadata buffer",
            d.counter_metadata_buffer.to_string(),
        ),
        ("counter values buffer", d.counter_values_buffer.to_string()),
        ("error log buffer", d.error_log_buffer.to_string()),
    ];
    Table {
        columns: vec!["field", "value"],
        numeric: vec![false, false],
        rows: rows
            .into_iter()
            .map(|(k, v)| vec![k.to_owned(), v])
            .collect(),
    }
}

/// Everything as one JSON document, for a support bundle: the read, its
/// health judged against `previous` and `built`, and the streams.
#[must_use]
pub fn snapshot_json(now: &Snapshot, previous: Option<&Snapshot>, built: Built) -> Value {
    let health = judge(previous, now, None::<&HashMap<i32, i64>>, built);
    json!({
        "taken_ms": now.taken_ms,
        "driver": now.driver,
        "health": health,
        "streams": streams(now),
        "counters": now.counters,
        "errors": now.errors,
        "losses": now.losses,
        "notes": now.notes,
    })
}

/// `tab` as JSON values, one per row (the driver tab is one object).
#[must_use]
pub fn json(tab: Tab, src: Source<'_>) -> Vec<Value> {
    let s = src.now;
    let all = |v: Value| match v {
        Value::Array(a) => a,
        other => vec![other],
    };
    let before = src.before();
    match tab {
        Tab::Counters => s
            .counters
            .iter()
            .map(|c| {
                json!({
                    "id": c.id,
                    "type_id": c.type_id,
                    "value": c.value,
                    "per_s": src.rate(&before, c.id, c.value),
                    "since_mark": src.since_mark(c.id, c.value),
                    "label": c.label,
                    "stream": c.stream,
                })
            })
            .collect(),
        Tab::Streams => all(json!(streams(s))),
        Tab::Errors => all(json!(s.errors)),
        Tab::Loss => all(json!(s.losses)),
        Tab::Driver => vec![json!({
            "driver": s.driver,
            "heartbeat_age_ms": s.heartbeat_age_ms(),
        })],
        Tab::Messages | Tab::Recordings | Tab::Payload | Tab::ArchiveDir => Vec::new(),
    }
}
