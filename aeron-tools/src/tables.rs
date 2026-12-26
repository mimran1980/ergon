//! The tab table, and each tab as a text table and as JSON: one source for
//! the terminal, the command line and the book.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write as _;

use serde::Serialize;
use serde_json::{Value, json};
use unicode_width::UnicodeWidthChar as _;

use crate::budget::{self, Allowance};
use crate::clients::{ArchiveClass, Channel, ClassifiedStreams, Names, archive_order};
use crate::health::{Built, Health, driver_liveness, judge_delta};
use crate::snapshot::{Counter, Delta, LossEntry, Snapshot};
use crate::streams::{ArchiveStreams, IPC_PREFIX, Stream, streams};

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
    /// The Aeron 1.54.4 tool it stands in for.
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
    fn delta(&self) -> Option<Delta> {
        self.previous.map(Delta::from)
    }
}

fn rate(now: &Snapshot, previous: Option<&Delta>, id: i32, value: i64) -> Option<f64> {
    let p = previous?;
    let dt = now.taken_ms.saturating_sub(p.taken_ms);
    let before = *p.values.get(&id)?;
    #[allow(clippy::cast_precision_loss)] // a rate for display
    (dt > 0).then(|| value.saturating_sub(before) as f64 * 1000.0 / dt as f64)
}

fn since_mark(mark: &HashMap<i32, i64>, id: i32, value: i64) -> i64 {
    value.saturating_sub(mark.get(&id).copied().unwrap_or(0))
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

const STREAM_COLUMNS: [&str; 16] = [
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
    "alias",
    "writer",
    "readers",
    "channel",
];

/// The first of the Streams columns that hold text, not numbers, from here on.
const TEXT_FROM: usize = 12;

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

/// `tab` as a bounded text table, every cell [`clean`].
#[must_use]
pub fn table(tab: Tab, src: Source<'_>) -> Table {
    bounded_table(
        tab,
        src.now,
        src.delta().as_ref(),
        src.mark,
        &Wanted::default(),
    )
    .0
}

/// Whether a view wants a row.
pub(crate) type RowTest<'a> = dyn Fn(&[String]) -> bool + 'a;

/// What a view asks of a table before it is cut: which rows it wants and how
/// they are ordered, so the budget keeps the rows a filter and a sort would
/// show, not the first rows by id.
#[derive(Default)]
pub(crate) struct Wanted<'a> {
    /// Whether a row is wanted (`None`: all).
    pub(crate) keep: Option<&'a RowTest<'a>>,
    /// The column and direction rows are sorted by.
    pub(crate) sort: Option<(usize, bool)>,
    /// Streams tab: the shown sample's classification and how to arrange it.
    pub(crate) archive: Option<(&'a ClassifiedStreams, ArchiveStreams)>,
    /// Told how many identified Archive rows survived the filter and budget.
    pub(crate) archive_visible: Option<&'a std::cell::Cell<usize>>,
}

/// A row ranked for a cut sorted table: the worst row is the greatest.
struct Ranked {
    /// Ranked after every other row, whatever the sort.
    last: bool,
    archive: ArchiveClass,
    num: Option<f64>,
    text_col: Option<usize>,
    desc: bool,
    seq: usize,
    bytes: usize,
    row: Vec<String>,
}

impl Ranked {
    fn order(&self, other: &Self) -> std::cmp::Ordering {
        let by_value = self.text_col.map_or_else(
            || match (self.num, other.num) {
                (Some(a), Some(b)) => a.total_cmp(&b),
                (a, b) => a.is_some().cmp(&b.is_some()),
            },
            |col| {
                let a = self.row.get(col).map_or("", String::as_str);
                let b = other.row.get(col).map_or("", String::as_str);
                a.cmp(b)
            },
        );
        let by_value = if self.desc {
            by_value.reverse()
        } else {
            by_value
        };
        self.last
            .cmp(&other.last)
            .then(by_value)
            .then(self.seq.cmp(&other.seq))
    }
}

impl PartialEq for Ranked {
    fn eq(&self, other: &Self) -> bool {
        self.order(other).is_eq()
    }
}

impl Eq for Ranked {}

impl PartialOrd for Ranked {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Ranked {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.order(other)
    }
}

pub(crate) fn bounded_table(
    tab: Tab,
    now: &Snapshot,
    previous: Option<&Delta>,
    mark: Option<&HashMap<i32, i64>>,
    view: &Wanted<'_>,
) -> (Table, bool) {
    let data = Output::with_archive(now, Some(tab), previous, mark, view.archive).for_screen();
    let mut t = headers(tab);
    // The TUI can build several views and their filter/sort indexes.
    let mut room = Allowance::new(budget::TABLE / 4);
    let mut cut = false;
    let mut partial = false;
    let mut archive_visible = 0;
    let rows = data.tagged_rows(tab).enumerate().filter(|(_, (_, row))| {
        let row_partial = data.partial.replace(false);
        let wanted = view.keep.is_none_or(|keep| keep(row));
        partial |= wanted && row_partial;
        wanted
    });
    if let Some((col, desc)) = view.sort {
        let numeric = t.numeric.get(col).copied().unwrap_or(false);
        let mut kept = std::collections::BinaryHeap::new();
        // Remember the best omitted rank. No later row ranked below it can
        // enter the prefix, even if there is room for that smaller row.
        let mut omitted = None;
        'rows: for (seq, (archive, row)) in rows {
            let cell = row.get(col);
            let bytes = budget::row_bytes(&row);
            let ranked = Ranked {
                last: data.archive_mode == ArchiveStreams::Bottom && archive.identified(),
                archive,
                num: numeric
                    .then(|| cell.and_then(|c| c.parse::<f64>().ok()))
                    .flatten(),
                text_col: (!numeric).then_some(col),
                desc,
                seq,
                bytes,
                row,
            };
            if omitted.as_ref().is_some_and(|first| ranked >= *first) {
                continue;
            }
            // Make room by dropping the worst rows, if the new one beats them.
            while !room.fits(bytes) {
                match kept.peek() {
                    Some(worst) if ranked < *worst => {
                        room.give(worst.bytes);
                        omitted = kept.pop();
                    }
                    _ => {
                        omitted = Some(ranked);
                        continue 'rows;
                    }
                }
            }
            room.take(bytes);
            kept.push(ranked);
        }
        cut = omitted.is_some();
        t.rows = kept
            .into_sorted_vec()
            .into_iter()
            .map(|r| {
                archive_visible += usize::from(r.archive.identified());
                r.row
            })
            .collect();
    } else {
        for (_, (archive, row)) in rows {
            if !room.take(budget::row_bytes(&row)) {
                cut = true;
                break;
            }
            archive_visible += usize::from(archive.identified());
            t.rows.push(row);
        }
    }
    if let Some(cell) = view.archive_visible {
        cell.set(archive_visible);
    }
    (t, cut || partial)
}

pub(crate) fn headers(tab: Tab) -> Table {
    let (columns, numeric) = match tab {
        Tab::Counters => (
            vec!["id", "type", "value", "per s", "since mark", "label"],
            vec![true, true, true, true, true, false],
        ),
        Tab::Streams => (
            STREAM_COLUMNS.to_vec(),
            (0..STREAM_COLUMNS.len())
                .map(|i| i != SUBSCRIBERS_COLUMN && i < TEXT_FROM)
                .collect(),
        ),
        Tab::Errors => (
            vec!["count", "first (UTC)", "last (UTC)", "error", "context"],
            vec![true, false, false, false, false],
        ),
        Tab::Loss => (
            vec![
                "gaps",
                "bytes lost",
                "first (UTC)",
                "last (UTC)",
                "session",
                "stream",
                "channel",
                "source",
                "alias",
                "clients",
            ],
            vec![
                true, true, false, false, true, true, false, false, false, false,
            ],
        ),
        Tab::Driver => (vec!["field", "value"], vec![false, false]),
        Tab::Messages | Tab::Payload => return crate::messages::table(std::iter::empty()),
        Tab::Recordings | Tab::ArchiveDir => (
            crate::archive_dir::RECORDING_COLUMNS
                .iter()
                .map(|c| c.0)
                .collect(),
            crate::archive_dir::RECORDING_COLUMNS
                .iter()
                .map(|c| c.2)
                .collect(),
        ),
    };
    Table {
        columns,
        numeric,
        rows: Vec::new(),
    }
}

#[cfg(test)]
mod budget_tests {
    use super::*;

    #[test]
    fn sorted_cut_keeps_a_prefix_of_ranked_rows() -> Result<(), Box<dyn std::error::Error>> {
        let mut snapshot = Snapshot::default();
        for id in 0..10_000 {
            snapshot.counters.push(crate::Counter {
                id,
                label: "x".into(),
                type_id: 0,
                value: 0,
                stream: None,
            });
        }
        let data = Output::new(&snapshot, Some(Tab::Counters), None, None).for_screen();
        let mut room = Allowance::new(budget::TABLE / 4);
        let first_unaffordable = data
            .rows(Tab::Counters)
            .position(|row| !room.take(budget::row_bytes(&row)))
            .ok_or("fixture fits the table")?;
        drop(data);
        let wide = first_unaffordable - 1;
        snapshot.counters[wide].label = "界".repeat(160);
        let (table, cut) = bounded_table(
            Tab::Counters,
            &snapshot,
            None,
            None,
            &Wanted {
                sort: Some((0, false)),
                ..Wanted::default()
            },
        );
        assert!(cut);
        assert_eq!(table.rows.len(), wide);
        assert_eq!(
            table.rows.last().ok_or("empty table")?[0],
            (wide - 1).to_string()
        );
        Ok(())
    }

    #[test]
    fn filtered_out_enrichment_does_not_make_table_partial() {
        let snapshot = Snapshot {
            errors: vec![
                crate::snapshot::ErrorEntry {
                    count: 1,
                    first_ms: 0,
                    last_ms: 0,
                    // One name more than a row's context holds.
                    message: (0..=budget::ENRICHMENT)
                        .map(|i| format!("aeron:ipc?alias=a{i}"))
                        .collect::<Vec<_>>()
                        .join(" "),
                },
                crate::snapshot::ErrorEntry {
                    count: 1,
                    first_ms: 0,
                    last_ms: 0,
                    message: "included".into(),
                },
            ],
            ..Snapshot::default()
        };
        let (table, cut) = bounded_table(
            Tab::Errors,
            &snapshot,
            None,
            None,
            &Wanted {
                keep: Some(&|cells| cells[3] == "included"),
                ..Wanted::default()
            },
        );
        assert_eq!(table.rows.len(), 1);
        assert!(!cut);
        let all = Wanted::default();
        assert!(bounded_table(Tab::Errors, &snapshot, None, None, &all).1);
    }
}

pub(crate) struct Output<'a> {
    now: &'a Snapshot,
    previous: Option<&'a Delta>,
    mark: Option<&'a HashMap<i32, i64>>,
    names: Names<'a>,
    streams: Cow<'a, [Stream]>,
    archive_marks: Cow<'a, [ArchiveClass]>,
    archive_mode: ArchiveStreams,
    loss_index: HashMap<(i32, i32, String), usize>,
    pub(crate) partial: std::cell::Cell<bool>,
    /// How many characters a cell keeps, and whether a longer one was cut. The
    /// command line clips at [`budget::DISPLAY_WIDTH`] and says so; the screen
    /// keeps what a counter label or a channel can hold (an Aeron label is at
    /// most 380 bytes). No row is missing, so neither is partial data.
    width: usize,
    pub(crate) clipped: std::cell::Cell<bool>,
}

/// The characters of a cell the screen keeps.
const SCREEN_WIDTH: usize = 512;

impl<'a> Output<'a> {
    pub(crate) fn new(
        now: &'a Snapshot,
        tab: Option<Tab>,
        previous: Option<&'a Delta>,
        mark: Option<&'a HashMap<i32, i64>>,
    ) -> Self {
        Self::with_archive(now, tab, previous, mark, None)
    }

    fn with_archive(
        now: &'a Snapshot,
        tab: Option<Tab>,
        previous: Option<&'a Delta>,
        mark: Option<&'a HashMap<i32, i64>>,
        archive: Option<(&'a ClassifiedStreams, ArchiveStreams)>,
    ) -> Self {
        let (all, archive_marks, archive_mode) = match archive {
            Some((sample, mode)) => (
                Cow::Borrowed(sample.streams.as_slice()),
                Cow::Borrowed(sample.marks.rows.as_slice()),
                mode,
            ),
            None if matches!(tab, None | Some(Tab::Streams | Tab::Loss)) => (
                Cow::Owned(streams(now)),
                Cow::Borrowed(&[][..]),
                ArchiveStreams::Show,
            ),
            None => (
                Cow::Borrowed(&[][..]),
                Cow::Borrowed(&[][..]),
                ArchiveStreams::Show,
            ),
        };
        let mut loss_index = HashMap::new();
        if matches!(tab, None | Some(Tab::Loss)) {
            for (i, st) in all.iter().enumerate() {
                loss_index
                    .entry((
                        st.stream_id,
                        st.session_id,
                        crate::streams::channel_identity(&st.channel),
                    ))
                    .or_insert(i);
            }
        }
        Self {
            now,
            previous,
            mark,
            names: Names::new(now),
            streams: all,
            archive_marks,
            archive_mode,
            loss_index,
            partial: std::cell::Cell::new(false),
            width: budget::DISPLAY_WIDTH,
            clipped: std::cell::Cell::new(false),
        }
    }

    #[cfg(feature = "cli")]
    pub(crate) fn arrange_archive(
        &mut self,
        mode: ArchiveStreams,
        pairs: &[crate::streams::ArchiveControl],
    ) -> usize {
        let marks = self.names.classify_archive(&self.streams, pairs);
        self.archive_mode = mode;
        self.archive_marks = Cow::Owned(marks.rows);
        marks.hideable
    }

    /// Cells as the screen shows them.
    const fn for_screen(mut self) -> Self {
        self.width = SCREEN_WIDTH;
        self
    }

    fn display(&self, text: &str) -> String {
        let mut chars = text.chars();
        let mut out: String = chars.by_ref().take(self.width).map(printable).collect();
        if chars.next().is_some() {
            self.clipped.set(true);
            out.pop();
            out.push('…');
        }
        out
    }

    /// The part of `text` searched for names. A Java stack trace is longer: its
    /// row is whole all the same, so this is no partial data.
    fn context_prefix(text: &str) -> &str {
        &text[..text.floor_char_boundary(budget::DISPLAY_WIDTH * budget::ENRICHMENT)]
    }

    fn error_context(&self, text: &str) -> String {
        let (context, cut) = self.names.mentioned(text);
        if cut {
            self.partial.set(true);
        }
        context
    }

    fn stream_row(&self, st: &Stream) -> Vec<String> {
        let who = &self.names;
        if st.subscribers.len() > budget::ENRICHMENT {
            self.partial.set(true);
        }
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
                .take(budget::ENRICHMENT)
                .map(|s| format!("{}@{}", s.registration_id, s.position))
                .collect::<Vec<_>>()
                .join(" "),
            opt(st.slowest),
            opt(st.slowest_backlog),
            opt(st.headroom_pct.map(|h| format!("{h:.1}"))),
            opt(who.channel_of(st).alias()),
            opt(st.publisher.map(|_| who.client(who.publisher(st)))),
            if st.subscribers.is_empty() {
                "-".into()
            } else {
                who.subscribers(st)
            },
            // Keep the channel used by TUI selection. The CLI clips it
            // when writing, independently of the selection key.
            st.channel.clone(),
        ]
    }

    fn loss_context(&self, l: &LossEntry) -> (Option<String>, Vec<i64>, Option<i64>) {
        let channel = Self::context_prefix(&l.channel);
        let stream = (channel.len() == l.channel.len())
            .then(|| {
                (
                    l.stream_id,
                    l.session_id,
                    crate::streams::channel_identity(channel),
                )
            })
            .and_then(|key| self.loss_index.get(&key))
            .and_then(|&i| self.streams.get(i));
        let alias = Channel {
            text: channel.to_owned(),
            cut: channel.len() < l.channel.len(),
        }
        .alias()
        .or_else(|| stream.and_then(|st| self.names.channel_of(st).alias()));
        let subscribers = stream.map_or_else(Vec::new, |st| {
            if st.subscribers.len() > budget::ENRICHMENT {
                self.partial.set(true);
            }
            st.subscribers
                .iter()
                .take(budget::ENRICHMENT)
                .filter_map(|s| self.names.subscriber(st, s.registration_id))
                .collect()
        });
        (
            alias,
            subscribers,
            stream.and_then(|st| self.names.publisher(st)),
        )
    }

    fn loss_row(&self, l: &LossEntry) -> Vec<String> {
        let (alias, subscribers, publisher) = self.loss_context(l);
        let mut clients = Vec::new();
        if let Some(p) = publisher {
            clients.push(format!("pub {}", self.names.client(Some(p))));
        }
        if !subscribers.is_empty() {
            let list: Vec<_> = subscribers
                .iter()
                .map(|&c| self.names.client(Some(c)))
                .collect();
            clients.push(format!("subs {}", list.join(", ")));
        }
        vec![
            l.count.to_string(),
            l.bytes.to_string(),
            utc(l.first_ms),
            utc(l.last_ms),
            l.session_id.to_string(),
            l.stream_id.to_string(),
            self.display(&l.channel),
            self.display(&l.source),
            opt(alias),
            if clients.is_empty() {
                "-".into()
            } else {
                clients.join(" | ")
            },
        ]
    }

    fn ordered_streams(&self) -> impl Iterator<Item = (&Stream, ArchiveClass)> {
        archive_order(&self.streams, &self.archive_marks, self.archive_mode)
    }

    fn tagged_rows(&self, tab: Tab) -> impl Iterator<Item = (ArchiveClass, Vec<String>)> + '_ {
        let rows: Box<dyn Iterator<Item = (ArchiveClass, Vec<String>)>> = if tab == Tab::Streams {
            Box::new(
                self.ordered_streams()
                    .map(|(st, class)| (class, self.stream_row(st))),
            )
        } else {
            let plain: Box<dyn Iterator<Item = Vec<String>>> =
                match tab {
                    Tab::Counters => Box::new(self.now.counters.iter().map(|c| {
                        let context = self.names.context(c);
                        let label = if context.is_empty() {
                            c.label.clone()
                        } else {
                            format!("{context} | {}", c.label)
                        };
                        vec![
                            c.id.to_string(),
                            c.type_id.to_string(),
                            c.value.to_string(),
                            opt(rate(self.now, self.previous, c.id, c.value)
                                .map(|r| format!("{r:.0}"))),
                            opt(self.mark.map(|m| since_mark(m, c.id, c.value))),
                            label,
                        ]
                    })),
                    Tab::Errors => Box::new(self.now.errors.iter().map(|e| {
                        let prefix = Self::context_prefix(&e.message);
                        vec![
                            e.count.to_string(),
                            utc(e.first_ms),
                            utc(e.last_ms),
                            self.display(&one_line(prefix)),
                            self.error_context(prefix),
                        ]
                    })),
                    Tab::Loss => Box::new(self.now.losses.iter().map(|l| self.loss_row(l))),
                    Tab::Driver => Box::new(driver_rows(self.now).into_iter()),
                    _ => Box::new(std::iter::empty()),
                };
            Box::new(plain.map(|row| (ArchiveClass::Other, row)))
        };
        rows.map(move |(class, mut row)| {
            for (i, cell) in row.iter_mut().enumerate() {
                *cell = if tab == Tab::Streams && i + 1 == STREAM_COLUMNS.len() {
                    clean(cell)
                } else {
                    self.display(cell)
                };
            }
            (class, row)
        })
    }

    #[cfg(any(test, feature = "cli"))]
    fn rows(&self, tab: Tab) -> impl Iterator<Item = Vec<String>> + '_ {
        self.tagged_rows(tab).map(|(_, row)| row)
    }

    #[cfg(feature = "cli")]
    pub(crate) fn cli_rows(&self, tab: Tab) -> impl Iterator<Item = Vec<String>> + '_ {
        self.rows(tab).map(move |mut row| {
            if tab == Tab::Streams
                && let Some(channel) = row.last_mut()
            {
                *channel = self.display(channel);
            }
            row
        })
    }
}

fn driver_rows(s: &Snapshot) -> Vec<Vec<String>> {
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
        ("alive", driver_liveness(s).is_ok().to_string()),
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
    rows.into_iter()
        .map(|(k, v)| vec![k.to_owned(), v])
        .collect()
}

/// Everything as one JSON value for library callers. The CLI serializes the
/// same view directly to its writer, a row at a time.
#[must_use]
pub fn snapshot_json(now: &Snapshot, previous: Option<&Snapshot>, built: Built) -> Value {
    let previous = previous.map(Delta::from);
    let output = Output::new(now, None, previous.as_ref(), None);
    json!(output.bundle(built))
}

/// `object` with `fields` added; anything else is left as it is.
fn with(mut object: Value, fields: Value) -> Value {
    if let (Some(into), Value::Object(from)) = (object.as_object_mut(), fields) {
        into.extend(from);
    }
    object
}

fn client_json(names: &Names<'_>, client: Option<i64>) -> Value {
    json!({
        "client_id": client,
        "client_name": client.and_then(|c| names.name(c)),
    })
}

impl Output<'_> {
    fn counter_json(&self, c: &Counter, snapshot: bool) -> Value {
        let context = self.names.context(c);
        let mut plain = json!(c);
        if !snapshot {
            plain["per_s"] = json!(rate(self.now, self.previous, c.id, c.value));
            plain["since_mark"] = json!(self.mark.map(|m| since_mark(m, c.id, c.value)));
        }
        with(
            with(plain, client_json(&self.names, self.names.client_of(c))),
            json!({
                "alias": self.names.channel_for(c).and_then(|ch| ch.alias()),
                "context": (!context.is_empty()).then_some(context),
            }),
        )
    }

    fn stream_json(&self, st: &Stream) -> Value {
        let channel = self.names.channel_of(st);
        let mut v = with(
            json!(st),
            json!({
                "channel": channel.text,
                "alias": channel.alias(),
                "channel_cut": channel.cut,
            }),
        );
        if let Some(publisher) = v.get_mut("publisher").filter(|p| p.is_object()) {
            *publisher = with(
                publisher.take(),
                client_json(&self.names, self.names.publisher(st)),
            );
        }
        if let Some(subscribers) = v.get_mut("subscribers").and_then(Value::as_array_mut) {
            for (value, sub) in subscribers
                .iter_mut()
                .zip(&st.subscribers)
                .take(budget::ENRICHMENT)
            {
                let client = self.names.subscriber(st, sub.registration_id);
                *value = with(value.take(), client_json(&self.names, client));
            }
            if subscribers.len() > budget::ENRICHMENT {
                self.partial.set(true);
                v["subscriber_clients_partial"] = json!(true);
            }
        }
        v
    }

    pub(crate) fn json_rows(&self, tab: Tab, snapshot: bool) -> impl Iterator<Item = Value> + '_ {
        let rows: Box<dyn Iterator<Item = Value>> = match tab {
            Tab::Counters => Box::new(
                self.now
                    .counters
                    .iter()
                    .map(move |c| self.counter_json(c, snapshot)),
            ),
            Tab::Streams => Box::new(self.ordered_streams().map(|(st, _)| self.stream_json(st))),
            Tab::Errors => Box::new(self.now.errors.iter().map(|e| {
                let context = self.error_context(Self::context_prefix(&e.message));
                with(
                    json!(e),
                    json!({ "context": (!context.is_empty()).then_some(context) }),
                )
            })),
            Tab::Loss => Box::new(self.now.losses.iter().map(|l| {
                let (alias, subscribers, publisher) = self.loss_context(l);
                let subscribers: Vec<_> = subscribers
                    .iter()
                    .map(|&c| client_json(&self.names, Some(c)))
                    .collect();
                with(
                    json!(l),
                    json!({
                        "alias": alias,
                        "publisher_client": publisher.map(|p| client_json(&self.names, Some(p))),
                        "subscriber_clients": subscribers,
                    }),
                )
            })),
            Tab::Driver => Box::new(std::iter::once_with(|| {
                json!({
                    "driver": self.now.driver,
                    "alive": driver_liveness(self.now).is_ok(),
                    "heartbeat_age_ms": self.now.heartbeat_age_ms(),
                })
            })),
            _ => Box::new(std::iter::empty()),
        };
        rows
    }

    pub(crate) fn bundle(&self, built: Built) -> impl Serialize + '_ {
        Bundle {
            taken_ms: self.now.taken_ms,
            driver: &self.now.driver,
            health: judge_delta(self.previous, self.now, None::<&HashMap<i32, i64>>, built),
            streams: JsonRows(self, Tab::Streams),
            counters: JsonRows(self, Tab::Counters),
            errors: JsonRows(self, Tab::Errors),
            losses: JsonRows(self, Tab::Loss),
            notes: JsonNotes(self),
        }
    }
}

#[derive(Serialize)]
struct Bundle<'a> {
    taken_ms: i64,
    driver: &'a crate::snapshot::Driver,
    health: Health,
    streams: JsonRows<'a>,
    counters: JsonRows<'a>,
    errors: JsonRows<'a>,
    losses: JsonRows<'a>,
    notes: JsonNotes<'a>,
}

struct JsonRows<'a>(&'a Output<'a>, Tab);

impl Serialize for JsonRows<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.json_rows(self.1, true))
    }
}

struct JsonNotes<'a>(&'a Output<'a>);

impl Serialize for JsonNotes<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let output = self.0;
        let note = output
            .partial
            .get()
            .then(|| budget::cut("output enrichment"));
        serializer.collect_seq(output.now.notes.iter().chain(note.iter()))
    }
}

/// `tab` as JSON values, one per row (the driver tab is one object).
#[must_use]
pub fn json(tab: Tab, src: Source<'_>) -> Vec<Value> {
    Output::new(src.now, Some(tab), src.delta().as_ref(), src.mark)
        .json_rows(tab, false)
        .collect()
}
