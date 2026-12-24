//! View state for every tab, changed only by [`Monitor::apply`] (spec 5.1).
//!
//! Selection, sort, filter and its matches, the detail pane, pause, help, the
//! mark and the rate history. Front ends feed it reads and keys, and draw
//! [`Monitor::screen`].

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use ergo_sbe_inspect::Catalogue;
use serde::Serialize;

use crate::actions::Report;
use crate::archive::{Control, DEFAULT_CONTROL_STREAM};
use crate::clients::ClassifiedStreams;
use crate::filter::{ListFilter, MARK_LIMIT, char_spans};
use crate::health::{Built, Health, judge_delta};
use crate::history::{Entry, Kind};
use crate::interpret::Interpreter;
use crate::keys::{Hint, Key, KeyMap, key_of};
use crate::links::Target;
use crate::messages::{Decoded, Messages};
use crate::safe::Safe;
use crate::snapshot::{Delta, Snapshot, now_ms, read};
use crate::streams::{ArchiveControl, ArchiveStreams, IPC_PREFIX};
use crate::tables::{TABS, Tab, Table, Wanted, bounded_table, columns, headers, row_key};
use crate::tap::{Batch, TapRequest};
use crate::writer::{Request, View, Writer, Writes};

/// Reads of history kept per counter for the sparkline (C2).
pub const HISTORY: usize = 60;

/// The most matches [`search`] finds.
pub const MATCH_LIMIT: usize = 10_000;

/// The fewest rows whose filter matches a frame marks.
const MARKED_ROWS: usize = 100;

/// Everything a front end can ask the core to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Action {
    /// Select the row above.
    Up,
    /// Select the row below.
    Down,
    /// Half a page up.
    PageUp,
    /// Half a page down.
    PageDown,
    /// First row.
    Top,
    /// Last row.
    Bottom,
    /// Next tab.
    NextTab,
    /// Previous tab.
    PrevTab,
    /// Open the selected row's detail.
    Open,
    /// Close help, the filter box, the detail or the filter, in that order;
    /// with none open, quit.
    Back,
    /// As [`Action::Back`], but with nothing open it does nothing: an arrow
    /// pressed once too often must not end the program.
    Close,
    /// Start typing a filter.
    Search,
    /// Next row that matches (the list shows only matching rows).
    NextMatch,
    /// Previous row that matches.
    PrevMatch,
    /// Pause or resume the tables (the health line stays live).
    Pause,
    /// Take the current counter values as the baseline for "since mark".
    Mark,
    /// Sort by the next column: ascending, then descending, then the next.
    Sort,
    /// Show or hide help.
    Help,
    /// Show tab `n` (a click on the tab bar).
    SelectTab(usize),
    /// Sort by column `n`: ascending, again descending, again unsorted (a
    /// click on the header).
    SortBy(usize),
    /// Select the `n`th row on screen (a click; the scroll offset is added here).
    Click(usize),
    /// A character typed into the filter box.
    Input(char),
    /// Delete the filter box's last character.
    InputBack,
    /// Close the filter box, keeping the filter.
    InputDone,
    /// Streams tab: show the selected stream's messages (the Messages tab).
    Watch,
    /// Messages tab: show what the values mean, or not.
    Interpret,
    /// Message preview or Streams detail: toggle the hex and ASCII dump.
    RawPayload,
    /// Open the history picker: streams, channels and schemas used before
    /// (spec 8.8).
    History,
    /// Counters tab: mark the next link of the selected counter's detail
    /// (its owner, stream, recording, sibling counters).
    Related,
    /// Counters tab: jump to the marked link, on the tab and row it names.
    Follow,
    /// Counters and Streams tabs: scroll the open detail up a line.
    DetailUp,
    /// Counters and Streams tabs: scroll the open detail down a line.
    DetailDown,
    /// Ask for the control session of the archive seen in the counters
    /// (again: ask which channel).
    Connect,
    /// List the write actions the shown tab can take (only with `--write`).
    Writes,
    /// Turn mouse capture off, so the terminal selects text, or on again.
    Mouse,
    /// The open preview on the whole body, the list hidden, or back.
    Zoom,
    /// Copy the open preview, as plain text, to the clipboard (OSC 52).
    Copy,
    /// Streams tab: Aeron Archive streams shown, sorted last or hidden, in turn.
    ArchiveStreams,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct TabView {
    selected: usize,
    offset: usize,
    sort: Option<(usize, bool)>,
    /// Compiled when its text changes, not on each draw.
    filter: ListFilter,
    open: bool,
    /// Show the message's wire bytes in the open detail.
    raw_payload: bool,
    /// The open preview fills the body.
    zoomed: bool,
    /// The preview's search pattern, first line shown, current match.
    query: String,
    scroll: usize,
    current: usize,
    /// Counters tab: which of the selected counter's links the jump key
    /// follows (an index among those that lead somewhere, taken modulo their number).
    link: usize,
}

/// The Messages tab's preview pane: the selected message in full, with the
/// search pattern's matches (spec 8.6: regex in the preview).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Preview {
    /// The text, one line each, safe to print.
    pub lines: Vec<String>,
    /// First line on screen.
    pub scroll: usize,
    /// The search pattern (a regular expression; smart case as the filter).
    pub query: String,
    /// Each match: line, first char, char after the last; at most
    /// [`MATCH_LIMIT`].
    pub matches: Vec<(usize, usize, usize)>,
    /// The current match, in `matches`.
    pub current: Option<usize>,
    /// Why the pattern is not a regular expression, if it is not.
    pub error: Option<String>,
}

/// Matches of `query` in `lines` as (line, first char, char after last).
/// Smart case: no capital in the pattern ignores case. Empty matches are
/// left out, and so is every match past the first [`MATCH_LIMIT`].
///
/// # Errors
///
/// The regex crate's reason when `query` is not a regular expression.
pub fn search(query: &str, lines: &[String]) -> Result<Vec<(usize, usize, usize)>, String> {
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let re = regex::RegexBuilder::new(query)
        .case_insensitive(!query.chars().any(char::is_uppercase))
        .size_limit(1 << 20)
        .build()
        .map_err(|e| e.to_string())?;
    let found = lines.iter().enumerate().flat_map(|(n, line)| {
        char_spans(&re, line)
            .filter(|(from, to)| from < to)
            .map(move |(from, to)| (n, from, to))
    });
    Ok(found.take(MATCH_LIMIT).collect())
}

/// What a front end draws.
#[allow(clippy::struct_excessive_bools)] // independent marks a front end draws
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Screen {
    /// Reasons the visible data is partial.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub partial: Vec<String>,
    /// Seconds since this Kubernetes snapshot was started, when viewing one.
    pub snapshot_age: Option<i64>,
    /// The tab shown.
    pub tab: Option<Tab>,
    /// Its rows after the filter and sort.
    pub table: Table,
    /// Per row, per cell: char indices the filter matched, for highlighting.
    /// Filled for the rows from `offset` a screen can show, empty elsewhere,
    /// and in each cell's first [`MARK_LIMIT`] columns.
    pub hits: Vec<Vec<Vec<usize>>>,
    /// Selected row, in `table.rows`.
    pub selected: Option<usize>,
    /// First row on screen.
    pub offset: usize,
    /// Sort column and whether descending.
    pub sort: Option<(usize, bool)>,
    /// The filter text.
    pub filter: String,
    /// The filter is not a regular expression, so it is matched as the
    /// text it is.
    pub filter_literal: bool,
    /// The filter box has the keyboard.
    pub editing: bool,
    /// The terminal UI captures the mouse (off: the terminal selects text).
    pub mouse: bool,
    /// The open preview fills the body, the list hidden.
    pub zoomed: bool,
    /// The selected row as column, value pairs, when its detail is open.
    pub detail: Option<Vec<(String, String)>>,
    /// Help is shown.
    pub help: bool,
    /// Lines of help scrolled off the top.
    pub help_scroll: usize,
    /// The tables are paused.
    pub paused: bool,
    /// The health line (C1, C7).
    pub health: Health,
    /// Directory, pid and heartbeat age, or why the last read failed.
    pub status: String,
    /// Counters tab: the selected counter's change per read, oldest first (C2).
    pub history: Vec<u64>,
    /// Messages and Payload tabs: the selected message in full, when its
    /// preview is open.
    pub preview: Option<Preview>,
    /// Messages and Payload tabs: counts per message type (C6).
    pub types: Table,
    /// Counters and Streams tabs: lines the open detail is scrolled down.
    pub detail_scroll: usize,
    /// Messages tab: the tapped stream's publisher and subscriber clients.
    pub clients: Option<String>,
    /// The keys that do something here, the tab's own first; empty while a
    /// box with instructions of its own has the keyboard.
    pub hints: Vec<Hint>,
    /// The tab's status line: on Messages what is tapped and what was lost;
    /// on the archive tabs their source, disk use and any read failure; on
    /// Streams the archive streams and what is done with them, if any.
    pub messages: String,
    /// The tabs shown, in screen order (the archive tabs only with their source).
    pub tabs: Vec<Tab>,
    /// The history picker, while it is open.
    pub picker: Option<Picker>,
    /// How the tool reaches the driver; embedded mode is drawn with a
    /// standing `EMBEDDED` mark.
    pub mode: Mode,
    /// The control channel being typed, while the prompt is open.
    pub prompt: Option<String>,
    /// Started with `--write`: drawn `WRITE`, else `READ ONLY`.
    pub write: bool,
    /// The writer flow: its menu, preview and confirm box, or result line.
    pub writer: Option<View>,
    /// What the tool is to the live system now, drawn on the top line as a
    /// mark in colour and in words.
    pub posture: Posture,
    /// Safe mode, when it is on.
    pub safe: Option<SafeLine>,
    /// A box over everything that takes every key until it is answered.
    pub popup: Option<String>,
}

/// What the screen says about safe mode.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SafeLine {
    /// The mark, `[SAFE]` or `[PROD SAFE: why]`.
    pub mark: String,
    /// Production marked this run: the mark is drawn red.
    pub production: bool,
    /// What is off, why it is on, and how to override it.
    pub why: String,
}

/// What the tool is to the live system: the one mark the top line always
/// shows, so it is never in doubt whether the tool can be felt.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub enum Posture {
    /// Reads files only: no Aeron client, no subscription.
    #[default]
    Passive,
    /// An Aeron client is attached to the live driver and archive.
    Client {
        /// The control channel it is attached on, as shown (no credentials).
        to: String,
        /// How far it has got.
        state: ClientState,
    },
    /// A driver of its own, through which streams are joined as a receiver.
    Embedded,
    /// A driver of its own, and an Aeron client through it on an archive
    /// (`--embedded` with `--control`, or confirmed with `c`).
    EmbeddedClient {
        /// The control channel the client is on, as shown (no credentials).
        to: String,
        /// How far it has got.
        state: ClientState,
    },
}

/// What answering the box that has the keys does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PopupKind {
    /// A refusal or a note: any answer closes it.
    Says,
    /// The tap warning: `Enter` reads, `Esc` cancels.
    Tap,
    /// The detach box: `Enter` detaches the client, `Esc` keeps it.
    Detach,
}

/// How far an Aeron client of the tool's has got.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum ClientState {
    /// Its control session is being made.
    Connecting,
    /// Its control session is up and the archive has answered.
    Connected,
    /// Its control session failed and is made again every interval: each
    /// try makes a client on the live driver.
    Failing,
    /// It was detached and its readers have not all ended: the mark stays
    /// until they have, because a reader still connecting makes its client
    /// before it sees the stop.
    Closing,
}

impl Posture {
    /// The mark, in words: it reads without colour.
    #[must_use]
    pub fn mark(&self) -> String {
        match self {
            Self::Passive => "PASSIVE: files only, no Aeron client".into(),
            Self::Client { to, state } => client_words(to, *state),
            Self::Embedded => EMBEDDED_WORDS.into(),
            Self::EmbeddedClient { to, state } => {
                format!("{EMBEDDED_WORDS} + {}", client_words(to, *state))
            }
        }
    }

    /// The mark in as few words as hold the mode, for a terminal too narrow
    /// for [`Self::mark`] beside the rest of the top line.
    #[must_use]
    pub fn short(&self) -> String {
        match self {
            Self::Passive => "PASSIVE".into(),
            Self::Client { to, state } => short_client(to, *state),
            Self::Embedded => "EMBEDDED".into(),
            Self::EmbeddedClient { to, state } => {
                format!("EMBEDDED + {}", short_client(to, *state))
            }
        }
    }
}

/// The EMBEDDED mark in words.
const EMBEDDED_WORDS: &str = "EMBEDDED: own driver, can slow a publisher";

/// The CLIENT mark in words, by how far the client has got.
fn client_words(to: &str, state: ClientState) -> String {
    match state {
        ClientState::Connected => format!("CLIENT: connected to {to} as an Aeron client"),
        ClientState::Connecting => format!("CLIENT: connecting to {to} as an Aeron client"),
        ClientState::Failing => {
            format!("CLIENT: cannot connect to {to}, trying again as an Aeron client")
        }
        ClientState::Closing => format!("CLIENT: detaching from {to}, closing its sessions"),
    }
}

/// The short CLIENT mark.
fn short_client(to: &str, state: ClientState) -> String {
    // A long channel would push the driver's pid and heartbeat off the line.
    let brief: String = if to.chars().count() > 24 {
        to.chars().take(22).chain("..".chars()).collect()
    } else {
        to.to_owned()
    };
    let to = brief.as_str();
    match state {
        ClientState::Connected => format!("CLIENT {to}"),
        ClientState::Connecting => format!("CLIENT connecting {to}"),
        ClientState::Failing => format!("CLIENT retrying {to}"),
        ClientState::Closing => "CLIENT detaching".into(),
    }
}

/// How the tool reaches a driver (spec 8.7).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub enum Mode {
    /// Reading an existing driver's files: no client, passive.
    #[default]
    Attached,
    /// Running a driver of its own, through which it may join a live stream
    /// as a receiver; the stats tabs read that driver.
    Embedded,
    /// Both at once: the stats tabs read an attached driver (`--aeron-dir`)
    /// while streams are joined through the tool's own driver.
    Both,
}

impl Mode {
    /// Whether the tool may be a receiver on a live stream.
    #[must_use]
    pub const fn receiver(self) -> bool {
        matches!(self, Self::Embedded | Self::Both)
    }
}

/// What the open picker picks from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub enum PickKind {
    /// What was used before (spec 8.8).
    #[default]
    History,
    /// The driver's streams, to tap one.
    Streams,
}

/// What identifies a picker row across reads: a stream's ids, or the whole
/// history row.
fn pick_key(kind: PickKind, row: &[String]) -> Vec<String> {
    match kind {
        // Two channels may share the ids, so the channel (last) is in the key.
        PickKind::Streams => row.iter().take(2).chain(row.last()).cloned().collect(),
        PickKind::History => row.to_vec(),
    }
}

/// The key of row `selected` of `table`, empty when it has none.
fn anchor_of(kind: PickKind, table: &Table, selected: usize) -> Vec<String> {
    table
        .rows
        .get(selected)
        .map(|row| pick_key(kind, row))
        .unwrap_or_default()
}

/// The selected row of `table`: the row with `anchor`'s key if this read
/// still has it, else the row `selected` was, kept on the table.
fn picked_index(kind: PickKind, table: &Table, selected: usize, anchor: &[String]) -> usize {
    let last = table.rows.len().saturating_sub(1);
    if anchor.is_empty() {
        return selected.min(last);
    }
    table
        .rows
        .iter()
        .position(|row| pick_key(kind, row) == anchor)
        .unwrap_or_else(|| selected.min(last))
}

/// A picker row, as what Enter on it takes.
enum Picked {
    Entry(Entry),
    Stream(TapRequest),
}

struct PickerRows {
    picks: Vec<Picked>,
    table: Table,
    hits: Vec<Vec<Vec<usize>>>,
    hidden_archive: usize,
}

/// The open picker: the history entries this run can open, or the driver's
/// streams, filtered.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Picker {
    /// What is picked from.
    pub kind: PickKind,
    /// History: kind, value, stream and schemas per entry, newest first.
    /// Streams: stream, session, channel, publisher and subscribers.
    pub table: Table,
    /// Per row, per cell: char indices the filter matched.
    pub hits: Vec<Vec<Vec<usize>>>,
    /// Selected row, in `table.rows`.
    pub selected: usize,
    /// The filter text.
    pub filter: String,
    /// Identified candidates omitted by Hide, before the picker's text filter.
    pub hidden_archive: usize,
}

impl Picker {
    pub(crate) fn hidden_notice(&self) -> Option<String> {
        let n = self.hidden_archive;
        (n > 0).then(|| {
            let many = if n == 1 { "" } else { "s" };
            format!("{n} archive stream{many} hidden from the picker")
        })
    }
}

/// The core: reads in, actions in, a [`Screen`] out.
#[allow(clippy::struct_excessive_bools)] // independent toggles the keys flip
#[derive(Clone, Debug)]
pub struct Monitor {
    built: Built,
    table_partial: std::cell::Cell<bool>,
    /// Where the identified Archive streams go.
    archive_streams: ArchiveStreams,
    archive_controls: Vec<ArchiveControl>,
    /// Classified on first use of the shown sample, including a paused sample.
    archive_sample: std::cell::OnceCell<ClassifiedStreams>,
    archive_visible: std::cell::Cell<usize>,
    now: Option<Arc<Snapshot>>,
    previous: Option<Arc<Delta>>,
    frozen: Option<(Arc<Snapshot>, Option<Arc<Delta>>)>,
    mark: Option<HashMap<i32, i64>>,
    history: HashMap<i32, VecDeque<i64>>,
    tab: usize,
    views: [TabView; TABS.len()],
    /// The key of the row each tab not shown had selected when it was left, to
    /// find it again when it is shown: only the shown tab is built on a read.
    parked: [Option<String>; TABS.len()],
    /// Tables built so far ([`Monitor::tables_built`]).
    built_tables: std::cell::Cell<u64>,
    help: bool,
    editing: bool,
    keys: KeyMap,
    quit: bool,
    page: usize,
    failure: Option<String>,
    messages: Messages,
    /// The rules that say what the values mean (the `Interpret` action turns
    /// them on and off).
    interpreter: Option<Arc<Interpreter>>,
    frozen_messages: Option<VecDeque<Arc<Decoded>>>,
    /// The Payload tab's replayed messages, and the paused copy of them.
    payload: Messages,
    frozen_payload: Option<VecDeque<Arc<Decoded>>>,
    replay_request: Option<i64>,
    tap_request: Option<TapRequest>,
    /// Streams detail: the open stream (stream, session) and what it shows
    /// (clients, last message, log fields: [`crate::clients::log_rows`]).
    stream_detail: Option<StreamDetail>,
    /// The Messages tab's tapped stream, with the selected channel if any.
    tapped_stream: Option<TapRequest>,
    /// History entries the picker offers ([`Self::with_history`]).
    remembered: Vec<Entry>,
    /// The picker's filter, selection and the key of the selected row (so a
    /// read that adds or drops a row does not move the selection to another
    /// one), while it is open.
    picking: Option<(PickKind, ListFilter, usize, Vec<String>)>,
    /// Lines of help scrolled off the top, and the most that can be (the
    /// front end says: [`Self::set_help_max`]).
    help_scroll: usize,
    help_max: usize,
    picked: Option<Entry>,
    mode: Mode,
    /// The archive tabs shown: only those whose source (`--control`,
    /// `--archive-dir`) was given (spec 9).
    archive_tabs: Vec<Tab>,
    /// Each archive tab's rows and status line, as the front end last read them.
    archive: HashMap<Tab, (Table, String)>,
    archive_dir_partial: Vec<String>,
    /// Why the last jump to a linked entity went nowhere, or a control
    /// channel was refused; shown in the status line until the next action.
    jump_note: Option<String>,
    /// Set when the Recordings tab was added because the counters show an
    /// archive (no `--control`).
    detected: Option<Detected>,
    /// The control stream and response channel a detected archive is asked on.
    connect: Control,
    /// The control session the user asked for, until the front end takes it.
    connect_request: Option<Control>,
    /// The control channel being typed.
    prompt: Option<String>,
    writer: Writer,
    /// The terminal UI captures the mouse.
    mouse: bool,
    /// Text to copy to the clipboard, until the front end takes it.
    copy_request: Option<String>,
    /// Safe mode, as engaged for this run.
    safe: Option<Safe>,
    snapshot_ms: Option<i64>,
    /// The box that has the keys, and what answering it does.
    popup: Option<(String, PopupKind)>,
    /// The answer to the last tap warning, until the front end takes it.
    tap_answer: Option<bool>,
    /// The client was detached: the front end closes its sessions, once.
    disconnect_request: bool,
    /// The client was detached, by the user, and not attached again.
    detached: bool,
    /// The control session the run started with (`--control`): the channel
    /// the mark and the detach box name, and the first one asked for again.
    given: Option<Control>,
    /// A detached client's channel, as shown, until the front end says its
    /// readers have all ended: the mark says CLIENT until then.
    closing: Option<String>,
}

/// An archive found in the counters, and what the user asked of it.
#[derive(Clone, Debug, Default)]
struct Detected {
    /// The control session the user asked for.
    asked: Option<Control>,
}

/// The open Streams detail's stream (stream, session, channel) and what was
/// read about it: its clients, last message and log fields.
type StreamDetail = ((i32, i32, String), Vec<(String, String)>);

impl Monitor {
    /// An empty monitor judging versions against `built`.
    ///
    /// The Messages and Payload tabs show what the values mean from the
    /// start, with the standard rules; the `Interpret` action hides them.
    #[must_use]
    pub fn new(built: Built) -> Self {
        let mut monitor = Self {
            messages: Messages::default(),
            interpreter: None,
            frozen_messages: None,
            payload: Messages::default(),
            frozen_payload: None,
            replay_request: None,
            tap_request: None,
            stream_detail: None,
            tapped_stream: None,
            remembered: Vec::new(),
            picking: None,
            picked: None,
            mode: Mode::Attached,
            archive_tabs: Vec::new(),
            archive: HashMap::new(),
            archive_dir_partial: Vec::new(),
            built,
            now: None,
            table_partial: std::cell::Cell::new(false),
            archive_streams: ArchiveStreams::Show,
            archive_controls: Vec::new(),
            archive_sample: std::cell::OnceCell::new(),
            archive_visible: std::cell::Cell::new(0),
            previous: None,
            frozen: None,
            mark: None,
            history: HashMap::new(),
            tab: 0,
            views: Default::default(),
            parked: Default::default(),
            built_tables: std::cell::Cell::new(0),
            help: false,
            editing: false,
            keys: KeyMap::default(),
            quit: false,
            page: 10,
            failure: None,
            jump_note: None,
            detected: None,
            connect: Control {
                channel: "aeron:ipc".into(),
                stream_id: DEFAULT_CONTROL_STREAM,
                response: None,
            },
            connect_request: None,
            prompt: None,
            writer: Writer::default(),
            mouse: true,
            help_scroll: 0,
            help_max: 0,
            copy_request: None,
            safe: None,
            snapshot_ms: None,
            popup: None,
            tap_answer: None,
            disconnect_request: false,
            detached: false,
            given: None,
            closing: None,
        };
        monitor.read_with(Some(Arc::new(Interpreter::standard())));
        monitor
    }

    /// Allow the write actions (`--write`). Without this the tool only reads.
    #[must_use]
    pub fn with_writes(mut self, writes: Writes) -> Self {
        self.writer.enable(writes);
        self
    }

    /// [`Self::with_writes`] for a front end that runs a driver of its own
    /// in `own` (`--embedded`): when the writes would act on that driver
    /// (the same directory, or one that cannot be compared with it), none
    /// is offered.
    #[must_use]
    pub fn with_writes_beside(mut self, writes: Writes, own: &std::path::Path) -> Self {
        self.writer.enable_beside(writes, own);
        self
    }

    /// The write the user has just confirmed, once: the front end runs it
    /// off its draw thread ([`crate::writer::InFlight`]).
    pub const fn take_write(&mut self) -> Option<Request> {
        self.writer.take()
    }

    /// The running write's request has been sent.
    pub fn write_sent(&mut self) {
        self.writer.sent();
    }

    /// The running write has ended.
    pub fn write_done(&mut self, report: &Report) {
        self.writer.done(report);
    }

    /// Set passive Archive request pairs for Streams and the Messages picker.
    /// A nonempty list replaces the default IPC request pair.
    #[must_use]
    pub fn with_archive_controls(
        mut self,
        mode: ArchiveStreams,
        pairs: Vec<ArchiveControl>,
    ) -> Self {
        self.archive_streams = mode;
        self.archive_controls = pairs;
        self.archive_sample.take();
        self
    }

    /// The next of shown, sorted last and hidden; the selection stays on its
    /// stream while that is listed.
    fn cycle_archive_streams(&mut self) {
        if self.tab() != Tab::Streams {
            return;
        }
        let i = Self::index(Tab::Streams);
        let key = self.selected_key(i);
        self.archive_streams = match self.archive_streams {
            ArchiveStreams::Show => ArchiveStreams::Bottom,
            ArchiveStreams::Bottom => ArchiveStreams::Hide,
            ArchiveStreams::Hide => ArchiveStreams::Show,
        };
        if let Some(key) = key {
            self.refind(i, &key);
        }
    }

    fn classified_streams(&self, now: &Snapshot) -> &ClassifiedStreams {
        self.archive_sample
            .get_or_init(|| ClassifiedStreams::new(now, &self.archive_controls))
    }

    /// The Streams tab's status line; empty with nothing to say.
    fn streams_status(&self) -> String {
        let (identified, hideable) = self.shown().map_or((0, 0), |(now, _)| {
            let marks = &self.classified_streams(now).marks;
            (marks.identified, marks.hideable)
        });
        let visible = self.archive_visible.get();
        let count = match self.archive_streams {
            ArchiveStreams::Show if identified == 0 => return String::new(),
            ArchiveStreams::Show => format!("{visible} shown of {identified} identified in sample"),
            ArchiveStreams::Bottom => {
                format!("{visible} sorted last of {identified} identified in sample")
            }
            ArchiveStreams::Hide => {
                format!("{hideable} hidden in sample ({identified} identified)")
            }
        };
        format!("archive streams: {count} (A: shown, last, hidden)")
    }

    /// The control stream and response channel a detected archive is asked on.
    #[must_use]
    pub fn with_connect_defaults(mut self, stream_id: i32, response: Option<String>) -> Self {
        self.connect.stream_id = stream_id;
        self.connect.response = response;
        self
    }

    /// The control session the user asked for, once: the front end opens it.
    pub const fn take_connect_request(&mut self) -> Option<Control> {
        self.connect_request.take()
    }

    /// The archives in the shown read's counters ([`crate::archive::seen`]).
    fn seen(&self) -> Option<BTreeSet<i64>> {
        self.shown().and_then(|(now, _)| crate::archive::seen(now))
    }

    /// The Recordings tab shows the counters: the archive was detected and no
    /// session has read anything (none asked for, still connecting, or failed).
    fn counters_view(&self) -> bool {
        self.detected.is_some()
            && self
                .archive
                .get(&Tab::Recordings)
                .is_none_or(|(_, s)| crate::archive::status_archive_id(s).is_none())
    }

    /// The [`Action::Connect`] key: nothing unless the counters show an
    /// archive. Connecting attaches a client, so it only opens the prompt:
    /// the local control channel at first (empty when IPC cannot reach it),
    /// after that the one asked before; `Enter` connects.
    fn connect_key(&mut self) {
        if self.safe.is_some() {
            self.refuse("c / F12 (a client on the live driver and archive)");
            return;
        }
        if self.closing.is_some() {
            self.jump_note =
                Some("the client is still closing: the top line says PASSIVE when it has".into());
            return;
        }
        // The same key detaches a client that is up, connecting or (when it
        // is the run's own `--control` one) failing; a failing one that was
        // asked for here asks for another channel instead.
        if self.detach_offered() {
            self.ask_detach();
            return;
        }
        if !self.attach_offered() {
            return;
        }
        self.show_tab(Self::index(Tab::Recordings));
        self.help = false;
        // The channel the run was given, once detached; else the local one
        // (empty when IPC cannot reach it).
        let first = self.given.as_ref().map_or_else(
            || {
                if self.mode.receiver() {
                    "aeron:"
                } else {
                    &self.connect.channel
                }
            },
            |g| &g.channel,
        );
        let channel = self.asked().map_or(first, |c| &c.channel).to_owned();
        self.prompt = Some(channel);
        self.editing = true;
    }

    /// Whether a client of this tool's is attached to the live archive, and
    /// to the driver it goes through: a control session was given
    /// (`--control`) or confirmed.
    fn live_client(&self) -> bool {
        cfg!(feature = "archive")
            && !self.detached
            && (self.asked().is_some()
                || (self.detected.is_none() && self.archive_tabs.contains(&Tab::Recordings)))
    }

    /// How far the live client has got: its control session is being made,
    /// is up, or failed and is made again.
    fn client_state(&self) -> ClientState {
        match self.archive.get(&Tab::Recordings) {
            None => ClientState::Connecting,
            Some((_, s)) if crate::archive::status_archive_id(s).is_some() => {
                ClientState::Connected
            }
            Some(_) => ClientState::Failing,
        }
    }

    /// Whether `c` detaches: a client is attached and is connecting or up,
    /// or failing with no archive in the counters to ask another channel of
    /// (a `--control` run's own session, which would otherwise keep making
    /// clients on the live driver with no way out but to quit). A failing
    /// session on an archive seen in the counters asks for another channel
    /// instead, and an empty one detaches.
    fn detach_offered(&self) -> bool {
        self.live_client()
            && (self.client_state() != ClientState::Failing
                || self.detected.is_none()
                || self.seen().is_none())
    }

    /// Whether `c` asks for a channel to attach on: the counters show an
    /// archive, or the client was detached (a `--control` run asks again, on
    /// the channel it was given).
    fn attach_offered(&self) -> bool {
        self.safe.is_none() && (self.detached || (self.detected.is_some() && self.seen().is_some()))
    }

    /// What `c` does now, for its footer hint (`attach` names the prompt's
    /// use); `None` when it does nothing: in safe mode, or while a detached
    /// client is still closing.
    fn connect_does(&self, attach: &'static str) -> Option<&'static str> {
        if self.safe.is_some() || self.closing.is_some() {
            None
        } else if self.detach_offered() {
            Some("detach")
        } else {
            self.attach_offered().then_some(attach)
        }
    }

    /// The control session the live client is on: the one asked for, else
    /// the run's `--control`, else the default.
    fn client_control(&self) -> &Control {
        self.asked()
            .or(self.given.as_ref())
            .unwrap_or(&self.connect)
    }

    /// What the tool is to the live system now.
    fn posture(&self) -> Posture {
        let client = if self.live_client() {
            Some((self.client_control().shown().0, self.client_state()))
        } else {
            self.closing.clone().map(|to| (to, ClientState::Closing))
        };
        match (self.mode.receiver(), client) {
            (false, None) => Posture::Passive,
            (false, Some((to, state))) => Posture::Client { to, state },
            (true, None) => Posture::Embedded,
            (true, Some((to, state))) => Posture::EmbeddedClient { to, state },
        }
    }

    /// Ask whether to detach the client: a box that says what it does.
    fn ask_detach(&mut self) {
        let to = self.client_control().shown().0;
        self.popup = Some((
            format!(
                "Detach the Aeron client?\n\nIts control session is on {to}. Detaching closes its sessions and any replay through it, and goes back to {}: no Aeron client. The top line says the client is closing until its readers have ended. The Recordings tab keeps the driver's counters.\n\nEnter: detach    Esc: keep it",
                if self.mode.receiver() {
                    "EMBEDDED, with no client"
                } else {
                    "PASSIVE"
                }
            ),
            PopupKind::Detach,
        ));
    }

    /// Go back to passive: forget the control session, and tell the front end
    /// to close the readers once. The mark stays CLIENT until the front end
    /// says they have ended ([`Self::client_closed`]).
    fn detach(&mut self) {
        self.closing = Some(self.client_control().shown().0);
        self.detached = true;
        if let Some(d) = &mut self.detected {
            d.asked = None;
        }
        self.archive.remove(&Tab::Recordings);
        if self.detected.is_none() {
            self.archive.insert(
                Tab::Recordings,
                (
                    Table::default(),
                    "detached: no Aeron client; c (F12) attaches again".into(),
                ),
            );
        }
        self.disconnect_request = true;
    }

    /// Whether the client was detached, once: the front end closes the
    /// control session and any replay through it, without waiting for the
    /// readers, and calls [`Self::client_closed`] when they have all ended.
    pub const fn take_disconnect_request(&mut self) -> bool {
        let asked = self.disconnect_request;
        self.disconnect_request = false;
        asked
    }

    /// Every reader of a detached client has ended: the mark goes to PASSIVE
    /// (or EMBEDDED), and `c` can attach again.
    pub fn client_closed(&mut self) {
        self.closing = None;
    }

    /// The control session the run was started with (`--control`): the mark
    /// and the detach box name its channel, and after a detach `c` asks for
    /// that channel again.
    #[must_use]
    pub fn with_control(mut self, control: Control) -> Self {
        self.given = Some(control);
        self
    }

    /// The detected archive's control session the user asked for.
    fn asked(&self) -> Option<&Control> {
        self.detected.as_ref().and_then(|d| d.asked.as_ref())
    }

    /// Ask for a control session on `channel`, unless it is refused.
    fn ask(&mut self, channel: String) {
        let control = Control {
            channel,
            ..self.connect.clone()
        };
        let checked = control.check().and_then(|()| {
            if self.mode.receiver() {
                control.check_embedded()
            } else {
                Ok(())
            }
        });
        if let Err(e) = checked {
            self.jump_note = Some(e.to_string());
            return;
        }
        self.archive.remove(&Tab::Recordings);
        self.detached = false;
        self.show_payload();
        self.connect_request = Some(control.clone());
        self.detected = Some(Detected {
            asked: Some(control),
        });
    }

    /// An action while the control channel prompt is open: typing, Enter or
    /// Esc; every other action is ignored.
    fn prompt_action(&mut self, action: Action) {
        let Some(typed) = self.prompt.as_mut() else {
            return;
        };
        match action {
            Action::Input(c) => typed.push(c),
            Action::InputBack => {
                typed.pop();
            }
            Action::InputDone | Action::Back | Action::Close => {
                let channel = self.prompt.take().unwrap_or_default();
                self.editing = false;
                if action == Action::InputDone {
                    // An empty channel, with a session that failed and is
                    // retried, detaches it.
                    if channel.trim().is_empty() && self.live_client() {
                        self.detach();
                    } else {
                        self.ask(channel);
                    }
                }
            }
            _ => {}
        }
    }

    /// The Recordings tab's status line while it shows the counters.
    fn counters_status(&self) -> String {
        let ids = self.seen();
        if let Some((_, failed)) = self.archive.get(&Tab::Recordings) {
            return format!(
                "{failed}  (c: another channel, or Enter on an empty one detaches; the rows are the driver's counters)"
            );
        }
        if let Some(c) = self.asked() {
            let (shown, _) = c.shown();
            return crate::tables::clean(&format!(
                "connecting to {shown} stream {}; the rows are the driver's counters",
                c.stream_id
            ));
        }
        let Some(ids) = ids else {
            return "no archive counters on the driver now".into();
        };
        let how = if self.safe.is_some() {
            "safe mode: no client is attached".into()
        } else if self.mode.receiver() {
            "c asks for a control channel".into()
        } else {
            format!(
                "c connects on {} stream {}",
                self.connect.channel, self.connect.stream_id
            )
        };
        format!(
            "{} seen in the driver's counters: counters only, no client added; {how}",
            archives(&ids)
        )
    }

    /// Decode the Messages and Payload tabs' messages with `catalogue`.
    #[must_use]
    pub fn with_schemas(mut self, catalogue: Arc<Catalogue>) -> Self {
        self.set_schemas(catalogue);
        self
    }

    /// Say what the Messages tab's values mean with `interpreter`: the
    /// meanings are shown from the start, and the `Interpret` action turns
    /// them on and off.
    #[must_use]
    pub fn with_interpreter(mut self, interpreter: Arc<Interpreter>) -> Self {
        self.set_interpreter(Some(interpreter));
        self
    }

    /// Offer `entries` (newest first) in the history picker.
    #[must_use]
    pub fn with_history(mut self, entries: Vec<Entry>) -> Self {
        self.remembered = entries;
        self
    }

    /// How the tool reaches the driver ([`Mode`]): what the top line says
    /// and whether the picker offers channels.
    #[must_use]
    pub const fn with_mode(mut self, mode: Mode) -> Self {
        self.mode = mode;
        self
    }

    /// Show the archive tabs in `tabs` (Recordings with `--control`, Archive
    /// dir with `--archive-dir`); the others stay hidden.
    #[must_use]
    pub fn with_archive_tabs(mut self, tabs: &[Tab]) -> Self {
        self.archive_tabs = tabs.iter().copied().filter(|t| t.is_archive()).collect();
        // A control session replays too.
        if self.archive_tabs.contains(&Tab::Recordings) {
            self.show_payload();
        }
        self
    }

    fn show_payload(&mut self) {
        if !self.archive_tabs.contains(&Tab::Payload) {
            self.archive_tabs.push(Tab::Payload);
        }
    }

    /// The tabs shown, in screen order.
    #[must_use]
    pub fn shown_tabs(&self) -> Vec<Tab> {
        TABS.iter()
            .map(|t| t.tab)
            .filter(|t| !t.is_archive() || self.archive_tabs.contains(t))
            .collect()
    }

    /// Select the shown tab whose subcommand is `name` (`--tab`). `false`,
    /// and no change, when no tab has that name or an archive tab is not
    /// shown.
    pub fn select_named(&mut self, name: &str) -> bool {
        let Some(at) = TABS.iter().position(|t| t.subcommand == name) else {
            return false;
        };
        let shown = self.is_shown(at);
        if shown {
            self.show_tab(at);
        }
        shown
    }

    fn is_shown(&self, i: usize) -> bool {
        TABS.get(i)
            .is_some_and(|t| !t.tab.is_archive() || self.archive_tabs.contains(&t.tab))
    }

    /// The next shown tab after (or, `back`, before) the current one.
    fn step_tab(&self, back: bool) -> usize {
        let n = TABS.len();
        let mut i = self.tab % n;
        for _ in 0..n {
            i = if back { (i + n - 1) % n } else { (i + 1) % n };
            if self.is_shown(i) {
                return i;
            }
        }
        self.tab % n
    }

    /// Take what the front end read for archive tab `tab`: its rows (for
    /// Recordings without the lag column, which comes from the driver's
    /// counters here) and its status line. The selection stays on the same
    /// recording; while paused nothing changes.
    pub fn take_archive(&mut self, tab: Tab, table: Table, status: String) {
        self.take_archive_with_notes(((tab, table, status), Vec::new()));
    }

    /// Take an archive refresh and its partial-data notes.
    pub fn take_archive_with_notes(
        &mut self,
        ((tab, table, status), notes): crate::archive::TabUpdate,
    ) {
        if !tab.is_archive() || self.frozen.is_some() {
            return;
        }
        let i = Self::index(tab);
        let key = self.selected_key(i);
        self.archive.insert(tab, (table, status));
        if tab == Tab::ArchiveDir {
            self.archive_dir_partial = notes;
        }
        if let Some(key) = key
            && let Some(at) = self
                .filtered_tab(i)
                .rows
                .iter()
                .position(|r| row_key(tab, r) == key)
        {
            self.views[i].selected = at;
        }
        self.clamp();
    }

    /// Name the Messages and Payload tabs' Aeron messages with the built-in
    /// schemas ([`crate::builtin::catalogue`]).
    #[must_use]
    pub fn with_builtin_schemas(mut self, builtin: Arc<Catalogue>) -> Self {
        self.payload.set_builtin(Some(Arc::clone(&builtin)));
        self.messages.set_builtin(Some(builtin));
        self
    }

    /// Decode new messages with `catalogue` (schemas loaded while running).
    pub fn set_schemas(&mut self, catalogue: Arc<Catalogue>) {
        self.payload.set_catalogue(Arc::clone(&catalogue));
        self.messages.set_catalogue(catalogue);
    }

    /// Say what the Messages tab's values mean with `interpreter` (none:
    /// they stay raw). The messages already read are read again.
    pub fn set_interpreter(&mut self, interpreter: Option<Arc<Interpreter>>) {
        self.interpreter.clone_from(&interpreter);
        self.read_with(interpreter);
    }

    /// A line for the user on the Messages tab (schemas loaded or refused).
    pub fn note(&mut self, text: String) {
        self.messages.note = Some(text);
    }

    /// The entry the user picked in the history picker, once: the front end
    /// opens it.
    pub const fn take_pick(&mut self) -> Option<Entry> {
        self.picked.take()
    }

    /// The Messages tab's data.
    #[must_use]
    pub const fn messages(&self) -> &Messages {
        &self.messages
    }

    /// What both message lists cost in memory, the copies a pause holds
    /// included (a message in a list and its copy counts once). It stays
    /// inside [`crate::budget::LISTS_WORST`].
    #[must_use]
    pub fn held_bytes(&self) -> usize {
        self.messages.held_with(self.frozen_messages.as_ref())
            + self.payload.held_with(self.frozen_payload.as_ref())
    }

    /// A tap opened on `label`: the Messages tab starts again.
    pub fn tapped(&mut self, label: String) {
        self.messages.open(label);
        self.frozen_messages = None;
        self.tapped_stream = None;
        let i = Self::index(Tab::Messages);
        self.views[i] = TabView::default();
    }

    /// The stream the open tap reads: the Messages tab names its publisher
    /// and subscriber clients. Call after [`Self::tapped`], which forgets it.
    pub fn tapped_stream(&mut self, stream_id: i32, session_id: i32) {
        self.tapped_request(TapRequest {
            stream_id,
            session_id,
            channel: None,
        });
    }

    pub(crate) fn tapped_request(&mut self, request: TapRequest) {
        self.tapped_stream = Some(request);
    }

    /// The tap stopped (the stream closed, or could not be opened).
    pub fn tap_failed(&mut self, why: String) {
        self.messages.failure = Some(why);
    }

    /// Take the request as stream and session ids. To preserve the selected
    /// channel, use [`Self::take_selected_tap_request`] instead.
    pub fn take_tap_request(&mut self) -> Option<(i32, i32)> {
        self.take_selected_tap_request()
            .map(|request| (request.stream_id, request.session_id))
    }

    /// Take the selected stream's tap request, including its channel.
    pub const fn take_selected_tap_request(&mut self) -> Option<TapRequest> {
        self.tap_request.take()
    }

    /// Take what the tap read, at `seen_ms`. The selection stays on the same
    /// message, or on the newest when it was there.
    pub fn take(&mut self, batch: Batch, seen_ms: i64) {
        self.take_into(Tab::Messages, batch, seen_ms);
    }

    /// The recording the user asked to replay ([`Action::Watch`] on the
    /// Recordings tab), once: the front end opens the replay.
    pub const fn take_replay_request(&mut self) -> Option<i64> {
        self.replay_request.take()
    }

    /// A replay opened on `label`: the Payload tab starts again.
    pub fn replaying(&mut self, label: String) {
        self.payload.open(label);
        self.frozen_payload = None;
        let i = Self::index(Tab::Payload);
        self.views[i] = TabView::default();
    }

    /// The replay is over, or could not be opened.
    pub fn replay_failed(&mut self, why: String) {
        self.payload.failure = Some(why);
    }

    /// Take what the replay read, at `seen_ms`.
    pub fn take_replay(&mut self, batch: Batch, seen_ms: i64) {
        self.take_into(Tab::Payload, batch, seen_ms);
    }

    /// The messages of `tab` (Payload's, else the tap's).
    const fn log_of(&self, tab: Tab) -> &Messages {
        match tab {
            Tab::Payload => &self.payload,
            _ => &self.messages,
        }
    }

    fn take_into(&mut self, tab: Tab, batch: Batch, seen_ms: i64) {
        let i = Self::index(tab);
        let rows = self.filtered_tab(i).rows.len();
        // An open preview pins its message: it never follows the newest.
        let at_end = !self.views[i].open && self.views[i].selected + 1 >= rows;
        let key = self.selected_key(i);
        match tab {
            Tab::Payload => self.payload.take(batch, seen_ms),
            _ => self.messages.take(batch, seen_ms),
        }
        if at_end {
            let rows = self.filtered_tab(i).rows.len();
            self.views[i].selected = rows.saturating_sub(1);
        } else {
            self.refind_message(tab, key.as_deref());
        }
        self.clamp();
    }

    /// Put `tab`'s selection back on the message `key` names after its list
    /// changed; a preview whose message has gone closes.
    fn refind_message(&mut self, tab: Tab, key: Option<&str>) {
        let i = Self::index(tab);
        let rows = self.filtered_tab(i).rows;
        let at = key.and_then(|k| rows.iter().position(|r| row_key(tab, r) == k));
        let v = &mut self.views[i];
        match at {
            Some(at) => v.selected = at,
            None if v.open && key.is_some() => {
                v.open = false;
                v.query.clear();
            }
            None => {}
        }
    }

    fn index(tab: Tab) -> usize {
        TABS.iter().position(|t| t.tab == tab).unwrap_or(0)
    }

    /// Restore the selected row. Close a Streams detail whose row disappeared.
    fn refind(&mut self, i: usize, key: &str) {
        let tab = TABS[i].tab;
        if let Some(at) = self
            .filtered_tab(i)
            .rows
            .iter()
            .position(|r| row_key(tab, r) == key)
        {
            self.views[i].selected = at;
        } else if tab == Tab::Streams {
            let v = &mut self.views[i];
            v.open = false;
            v.scroll = 0;
            v.current = 0;
            self.stream_detail = None;
        }
    }

    /// Show tab `n`: the one left keeps the key of its selected row, and the
    /// one shown finds the row its key names.
    fn show_tab(&mut self, n: usize) {
        let (old, new) = (self.tab % TABS.len(), n % TABS.len());
        if old == new {
            self.tab = n;
        } else {
            self.parked[old] = self.selected_key(old);
            self.tab = n;
            if let Some(key) = self.parked[new].take() {
                self.refind(new, &key);
            }
        }
    }

    /// Take a new read. Each tab's selection stays on the same item (counter,
    /// stream, error, loss row or field) when rows move or are inserted.
    pub fn update(&mut self, s: Snapshot) {
        for c in &s.counters {
            let h = self.history.entry(c.id).or_default();
            if h.len() == HISTORY {
                h.pop_front();
            }
            h.push_back(c.value);
        }
        self.messages.rate(s.taken_ms);
        self.payload.rate(s.taken_ms);
        // An archive in the counters adds its tab, which then stays. Nothing
        // is connected here.
        if self.frozen.is_none()
            && !self.archive_tabs.contains(&Tab::Recordings)
            && crate::archive::seen(&s).is_some()
        {
            self.archive_tabs.push(Tab::Recordings);
            self.detected = Some(Detected::default());
        }
        // Only the shown tab is built: the others keep the key they were left
        // with ([`Self::show_tab`]) and find it when they are shown.
        let shown = self.tab % TABS.len();
        let key = self.selected_key(shown);
        self.failure = None;
        self.previous = self
            .now
            .replace(Arc::new(s))
            .as_deref()
            .map(Delta::from)
            .map(Arc::new);
        if self.frozen.is_none() {
            self.archive_sample.take();
        }
        if let Some(key) = key {
            self.refind(shown, &key);
        }
        self.clamp();
        if self.frozen.is_none() {
            self.stream_detail = None;
        }
        self.refresh_stream_detail();
    }

    /// The open Streams detail's stream as (stream, session, channel), if
    /// any.
    fn open_stream(&self) -> Option<(i32, i32, String)> {
        let i = Self::index(Tab::Streams);
        if self.tab() != Tab::Streams || !self.views[i].open {
            return None;
        }
        self.selected_stream()
    }

    fn selected_stream(&self) -> Option<(i32, i32, String)> {
        let i = Self::index(Tab::Streams);
        let rows = self.filtered_tab(i).rows;
        let row = rows.get(self.views[i].selected)?;
        Some((
            row.first()?.parse().ok()?,
            row.get(1)?.parse().ok()?,
            row.last()?.clone(),
        ))
    }

    /// Read the open Streams detail's clients, last message and log metadata
    /// when its stream changed (or after a new read cleared them): a few
    /// hundred bytes of one log file, and at most 1 MiB looking back for the
    /// last message (in production safe mode only the log's header, no
    /// message).
    fn refresh_stream_detail(&mut self) {
        let Some(key) = self.open_stream() else {
            self.stream_detail = None;
            return;
        };
        if self.stream_detail.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        let pairs = self
            .shown()
            .map_or_else(Vec::new, |(now, _)| self.read_stream(now, &key));
        self.stream_detail = Some((key, pairs));
    }

    /// What the Streams detail says about a stream before its row's columns.
    ///
    /// The clients come from the counters of this read; the log is opened
    /// and read afresh each time (and closed after each read), because its
    /// tails and end-of-stream position change while the head position
    /// stands still.
    fn read_stream(
        &self,
        now: &Snapshot,
        (stream_id, session_id, channel): &(i32, i32, String),
    ) -> Vec<(String, String)> {
        let mut pairs = Vec::new();
        let found = crate::streams::streams(now).into_iter().find(|st| {
            // The row's channel cell is cleaned; so is the one compared.
            st.stream_id == *stream_id
                && st.session_id == *session_id
                && crate::tables::clean(&st.channel) == *channel
        });
        let Some(st) = found else {
            return pairs;
        };
        let who = crate::clients::Names::new(now);
        pairs.extend(crate::clients::channel_rows(&who, &st));
        pairs.extend(crate::clients::client_rows(&who, &st));
        pairs.extend(crate::clients::log_rows(
            now,
            &st,
            self.messages.schemas(),
            self.messages.interpreter(),
            !self.production(),
            self.views[Self::index(Tab::Streams)].raw_payload,
        ));
        pairs
    }

    /// Whether this is a production safe-mode run, where nothing reads
    /// message content unasked.
    fn production(&self) -> bool {
        self.safe.as_ref().and_then(Safe::production).is_some()
    }

    /// Read the driver in `dir` now and take the read, or record why it
    /// failed: the one call a front end makes on each tick.
    pub fn poll(&mut self, dir: &Path) {
        if self
            .snapshot_ms
            .is_some_and(|ms| self.now.as_ref().is_some_and(|read| read.taken_ms == ms))
        {
            return;
        }
        match read(dir, self.snapshot_ms.unwrap_or_else(now_ms)) {
            Ok(s) => self.update(s),
            Err(e) => self.failed(e.to_string()),
        }
    }

    /// Record that a read failed (the driver went away); the last read stays
    /// shown and the health line turns to ALARM with the reason.
    pub fn failed(&mut self, why: String) {
        self.failure = Some(why);
    }

    /// Rows on screen, for paging and keeping the selection visible.
    pub fn set_page(&mut self, rows: usize) {
        self.page = rows.max(1);
        self.clamp();
    }

    /// The user asked to quit.
    #[must_use]
    pub const fn quit(&self) -> bool {
        self.quit
    }

    /// The tab shown.
    #[must_use]
    pub const fn tab(&self) -> Tab {
        TABS[self.tab % TABS.len()].tab
    }

    /// Feed a key: text while the filter box or the history picker is open
    /// (the picker also takes the arrow keys), else the key table.
    pub fn key(&mut self, key: Key) {
        if let Some((_, kind)) = self.popup {
            let answer = match key {
                Key::Enter => Some(true),
                Key::Esc | Key::Char('q') => Some(false),
                _ => None,
            };
            if let Some(yes) = answer {
                self.popup = None;
                match kind {
                    PopupKind::Detach if yes => self.detach(),
                    PopupKind::Tap => self.tap_answer = Some(yes),
                    PopupKind::Detach | PopupKind::Says => {}
                }
            }
            return;
        }
        if self.editing || self.writer.typing() {
            match key {
                Key::Char(c) => self.apply(Action::Input(c)),
                Key::Backspace => self.apply(Action::InputBack),
                Key::Enter => self.apply(Action::InputDone),
                Key::Esc => self.apply(Action::Back),
                Key::Up if self.picking.is_some() => self.apply(Action::Up),
                Key::Down if self.picking.is_some() => self.apply(Action::Down),
                _ => {}
            }
            return;
        }
        if let Some(action) = self.keys.feed(key) {
            self.apply(action);
        }
    }

    const fn view(&mut self) -> &mut TabView {
        let i = self.tab % TABS.len();
        &mut self.views[i]
    }

    /// A message's preview is open: movement scrolls it, and search and
    /// `n`/`N` work in it.
    const fn previewing(&self) -> bool {
        self.tab().is_messages() && self.views[self.tab % TABS.len()].open
    }

    /// Movement and match keys while the preview is open; false for any
    /// other action.
    fn preview_action(&mut self, action: Action) -> bool {
        if action == Action::RawPayload {
            self.toggle_raw_payload();
            return true;
        }
        let lines = self.preview_lines().unwrap_or_default();
        let half = (self.page / 2).max(1);
        let last = lines.len().saturating_sub(1);
        let found = search(&self.view().query, &lines).unwrap_or_default();
        let v = self.view();
        match action {
            Action::Up => v.scroll = v.scroll.saturating_sub(1),
            Action::Down => v.scroll = (v.scroll + 1).min(last),
            Action::PageUp => v.scroll = v.scroll.saturating_sub(half),
            Action::PageDown => v.scroll = (v.scroll + half).min(last),
            Action::Top => v.scroll = 0,
            Action::Bottom => v.scroll = last,
            Action::NextMatch | Action::PrevMatch if !found.is_empty() => {
                let n = found.len();
                let at = v.current.min(n - 1);
                v.current = if action == Action::NextMatch {
                    (at + 1) % n
                } else {
                    (at + n - 1) % n
                };
                v.scroll = found[v.current].0;
            }
            Action::NextMatch | Action::PrevMatch => {}
            _ => return false,
        }
        true
    }

    /// The history entries the picker offers here: this driver's streams,
    /// channels in embedded mode, and schema sources; newest first.
    fn offered(&self) -> Vec<&Entry> {
        let dir = self.now.as_ref().map(|n| n.driver.dir.as_str());
        self.remembered
            .iter()
            .filter(|e| match e.kind {
                Kind::Stream => Some(e.value.as_str()) == dir,
                Kind::Channel => self.mode.receiver(),
                Kind::Schema => true,
                // Shown by `history`; a run's directories and archive come from its flags.
                Kind::AeronDir | Kind::ArchiveDir | Kind::Control => false,
            })
            .collect()
    }

    /// The picker's rows that match its filter, with what Enter on each
    /// takes and the match positions. Streams are those of the shown read.
    fn picker_rows(&self, kind: PickKind, filter: &ListFilter) -> PickerRows {
        let (offered, mut table, hidden_archive): (Vec<Picked>, Table, _) = match kind {
            PickKind::History => {
                let entries = self.offered();
                let table = crate::history::table(entries.iter().copied());
                let picks = entries.into_iter().cloned().map(Picked::Entry);
                (picks.collect(), table, 0)
            }
            PickKind::Streams => {
                let (table, requests, hidden) =
                    self.shown().map_or_else(Default::default, |(now, _)| {
                        crate::clients::picker_table(
                            now,
                            self.classified_streams(now),
                            self.archive_streams,
                        )
                    });
                let picks = requests.into_iter().map(Picked::Stream);
                (picks.collect(), table, hidden)
            }
        };
        let mut kept = Vec::new();
        let mut rows = Vec::new();
        let mut all_hits = Vec::new();
        for (pick, row) in offered.into_iter().zip(table.rows.drain(..)) {
            if let Some(h) = hits(filter, &row) {
                kept.push(pick);
                rows.push(row);
                all_hits.push(h);
            }
        }
        table.rows = rows;
        PickerRows {
            picks: kept,
            table,
            hits: all_hits,
            hidden_archive,
        }
    }

    /// Open a picker; typing goes to its filter.
    fn open_picker(&mut self, kind: PickKind) {
        let filter = ListFilter::default();
        let table = self.picker_rows(kind, &filter).table;
        let anchor = anchor_of(kind, &table, 0);
        self.picking = Some((kind, filter, 0, anchor));
        self.editing = true;
        self.help = false;
    }

    /// An action while a picker is open: movement, the filter, pick (Enter)
    /// or close (Esc); every other action is ignored.
    fn picker_action(&mut self, action: Action) {
        let Some((kind, mut filter, selected, anchor)) = self.picking.clone() else {
            return;
        };
        let PickerRows {
            mut picks, table, ..
        } = self.picker_rows(kind, &filter);
        let last = picks.len().saturating_sub(1);
        let mut selected = picked_index(kind, &table, selected, &anchor);
        match action {
            Action::Up => selected = selected.saturating_sub(1),
            Action::Down => selected = (selected + 1).min(last),
            Action::Input(c) => {
                filter = ListFilter::new(&format!("{}{c}", filter.query()));
                selected = 0;
            }
            Action::InputBack => {
                let mut text = filter.query().to_owned();
                text.pop();
                filter = ListFilter::new(&text);
                selected = 0;
            }
            Action::InputDone | Action::Back | Action::Close => {
                self.picking = None;
                self.editing = false;
                if action == Action::InputDone && !picks.is_empty() {
                    match picks.swap_remove(selected.min(last)) {
                        Picked::Entry(entry) => self.picked = Some(entry),
                        Picked::Stream(request) => {
                            self.tap_request = Some(request);
                        }
                    }
                }
                return;
            }
            _ => return,
        }
        // The row now selected, found by its key on the next read.
        let now = self.picker_rows(kind, &filter).table;
        let anchor = anchor_of(kind, &now, selected);
        self.picking = Some((kind, filter, selected, anchor));
    }

    /// Apply one action.
    pub fn apply(&mut self, action: Action) {
        // A box has every key, and the mouse does nothing under it.
        if self.popup.is_some() {
            return;
        }
        self.jump_note = None;
        // The writer's menu and confirm box take every action: nothing under
        // them moves, and no key means anything else.
        if self.writer.is_open() {
            self.jump_note = self.writer.apply(action).err();
            return;
        }
        if self.prompt.is_some() {
            self.prompt_action(action);
            self.clamp();
            return;
        }
        if self.picking.is_some() {
            self.picker_action(action);
            return;
        }
        if self.help && self.help_action(action) {
            return;
        }
        if self.previewing() && self.preview_action(action) {
            return;
        }
        let len = self.visible().rows.len();
        let half = (self.page / 2).max(1);
        match action {
            Action::Watch => self.watch(),
            Action::Interpret => self.toggle_interpret(),
            Action::RawPayload => self.toggle_raw_payload(),
            Action::Mouse => self.mouse = !self.mouse,
            Action::ArchiveStreams => self.cycle_archive_streams(),
            Action::Zoom => self.zoom(),
            Action::Copy => self.copy(),
            Action::Up | Action::PrevMatch => self.move_by(-1),
            Action::Down | Action::NextMatch => self.move_by(1),
            Action::PageUp => self.move_by(-isize::try_from(half).unwrap_or(1)),
            Action::PageDown => self.move_by(isize::try_from(half).unwrap_or(1)),
            Action::Top => self.view().selected = 0,
            Action::Bottom => self.view().selected = len.saturating_sub(1),
            Action::NextTab => self.show_tab(self.step_tab(false)),
            Action::PrevTab => self.show_tab(self.step_tab(true)),
            Action::SelectTab(n) if self.is_shown(n) => self.show_tab(n),
            Action::Open if len > 0 => self.open_detail(),
            Action::SelectTab(_) | Action::Open => {}
            Action::Back => self.back(true),
            Action::Close => self.back(false),
            Action::Search => self.editing = true,
            Action::Input(c) => self.edit(|f| f.push(c)),
            Action::InputBack => self.edit(|f| {
                f.pop();
            }),
            Action::InputDone => self.editing = false,
            Action::Pause => self.toggle_pause(),
            Action::Mark => {
                self.mark = self
                    .now
                    .as_ref()
                    .map(|n| n.counters.iter().map(|c| (c.id, c.value)).collect());
            }
            Action::Sort => {
                let columns = self.visible().columns.len();
                let v = self.view();
                v.sort = match v.sort {
                    None => Some((0, false)),
                    Some((c, false)) => Some((c, true)),
                    Some((c, true)) if c + 1 < columns => Some((c + 1, false)),
                    Some((_, true)) => None,
                };
            }
            Action::SortBy(c) => {
                let v = self.view();
                v.sort = match v.sort {
                    Some((s, false)) if s == c => Some((c, true)),
                    Some((s, true)) if s == c => None,
                    _ => Some((c, false)),
                };
            }
            Action::Click(row) => {
                let v = self.view();
                let at = v.offset + row;
                if at < len {
                    v.selected = at;
                }
            }
            Action::Help => {
                self.help = !self.help;
                self.help_scroll = 0;
            }
            Action::History => self.open_picker(PickKind::History),
            Action::Writes => {
                self.help = false;
                self.jump_note = self.writer.open(self.tab()).err();
            }
            Action::Related | Action::Follow | Action::DetailUp | Action::DetailDown => {
                self.counter_detail(action);
            }
            Action::Connect => self.connect_key(),
        }
        self.clamp();
        self.refresh_stream_detail();
    }

    /// Open the selected row's detail, from its top.
    const fn open_detail(&mut self) {
        let v = self.view();
        // A preview opened afresh is beside the list.
        v.zoomed &= v.open;
        v.open = true;
        v.scroll = 0;
        v.current = 0;
        v.link = 0;
    }

    /// The open preview full screen, or back beside the list.
    fn zoom(&mut self) {
        if self.previewing() {
            let v = self.view();
            v.zoomed = !v.zoomed;
        } else {
            self.jump_note = Some("z: open a message's preview first (Enter)".into());
        }
    }

    /// Pause or resume the live view.
    fn toggle_pause(&mut self) {
        let pausing = self.frozen.is_none() && self.frozen_messages.is_none();
        let keys = [Tab::Messages, Tab::Payload].map(|t| (t, self.selected_key(Self::index(t))));
        let mut stream_key = None;
        if let Some((frozen, _)) = &self.frozen
            && self
                .now
                .as_ref()
                .is_some_and(|now| !Arc::ptr_eq(frozen, now))
        {
            if self.tab() == Tab::Streams {
                stream_key = self.selected_key(Self::index(Tab::Streams));
            }
            self.archive_sample.take();
        }
        self.frozen = if pausing {
            self.now.clone().map(|n| (n, self.previous.clone()))
        } else {
            None
        };
        self.frozen_messages = pausing.then(|| self.messages.ring.clone());
        self.frozen_payload = pausing.then(|| self.payload.ring.clone());
        // The live lists may differ from the paused ones.
        for (tab, key) in keys {
            self.refind_message(tab, key.as_deref());
        }
        // The open stream's detail was read from the paused read.
        if !pausing {
            if let Some(key) = stream_key {
                self.refind(Self::index(Tab::Streams), &key);
            }
            self.stream_detail = None;
            self.refresh_stream_detail();
        }
    }

    /// Recordings tab: replay the selected recording (the Payload tab).
    fn watch_recording(&mut self) {
        if self.counters_view() {
            self.jump_note =
                Some("connect first (c): the counters hold no recorded messages".into());
            return;
        }
        let rows = self.visible().rows;
        if let Some(Ok(id)) = rows
            .get(self.views[self.tab % TABS.len()].selected)
            .and_then(|row| row.first())
            .map(|id| id.parse())
        {
            self.replay_request = Some(id);
            self.show_tab(Self::index(Tab::Payload));
        }
    }

    /// Streams tab: show the selected stream's messages (the Messages tab).
    /// Recordings tab: replay the selected recording. Messages tab, with no
    /// preview open: pick a stream.
    fn watch(&mut self) {
        if self.tab() == Tab::Recordings {
            self.watch_recording();
        } else if self.tab() == Tab::Messages && !self.previewing() {
            self.open_picker(PickKind::Streams);
        } else if self.tab() == Tab::Streams
            && let Some((stream_id, session_id, displayed)) = self.selected_stream()
            && let Some((now, _)) = self.shown()
        {
            // Use the raw URI and check that only one channel cleans to the selected text.
            let mut matching = self.classified_streams(now).streams.iter().filter(|st| {
                st.stream_id == stream_id
                    && st.session_id == session_id
                    && crate::tables::clean(&st.channel) == displayed
            });
            if let Some(st) = matching.next()
                && matching.next().is_none()
            {
                self.tap_request = Some(TapRequest {
                    stream_id,
                    session_id,
                    channel: Some(st.channel.clone()),
                });
                self.show_tab(Self::index(Tab::Messages));
            }
        }
    }

    /// The detail's keys: on Counters mark the next link, follow it and
    /// scroll; on Streams scroll. They do nothing on any other tab.
    fn counter_detail(&mut self, action: Action) {
        let scrolls = matches!(action, Action::DetailUp | Action::DetailDown);
        if self.tab() != Tab::Counters && !(scrolls && self.tab() == Tab::Streams) {
            return;
        }
        match action {
            Action::Related => {
                let v = self.view();
                v.link = v.link.wrapping_add(1);
            }
            Action::Follow => self.follow(),
            Action::DetailUp => {
                let v = self.view();
                v.scroll = v.scroll.saturating_sub(1);
            }
            Action::DetailDown => {
                let most = scroll_limit(self.screen().detail.as_deref());
                let v = self.view();
                v.scroll = v.scroll.saturating_add(1).min(most);
            }
            _ => {}
        }
    }

    /// Messages and Payload tabs: show what the values mean, or not.
    ///
    /// The rules are the ones the run was given, or the standard ones.
    fn toggle_interpret(&mut self) {
        if !self.tab().is_messages() {
            return;
        }
        let on = self.messages.interpreter().is_some();
        let interpreter = if on {
            None
        } else {
            Some(
                self.interpreter
                    .clone()
                    .unwrap_or_else(|| Arc::new(Interpreter::standard())),
            )
        };
        self.read_with(interpreter);
    }

    /// Change the open message view without rebuilding the list or reinterpreting it.
    fn toggle_raw_payload(&mut self) {
        let streams = self.tab() == Tab::Streams && self.view().open && !self.production();
        if !self.previewing() && !streams {
            return;
        }
        let view = self.view();
        view.raw_payload = !view.raw_payload;
        view.scroll = 0;
        view.current = 0;
        if streams {
            self.stream_detail = None;
        }
    }

    /// Read both message lists again with `interpreter`.
    fn read_with(&mut self, interpreter: Option<Arc<Interpreter>>) {
        self.payload.set_interpreter(interpreter.clone());
        self.messages.set_interpreter(interpreter);
    }

    fn back(&mut self, may_quit: bool) {
        let previewing = self.previewing();
        if self.help {
            self.help = false;
        } else if self.editing {
            self.editing = false;
            if previewing {
                self.view().query.clear();
            } else {
                self.view().filter = ListFilter::default();
            }
        } else if self.writer.dismiss() {
            // The write's result line is on top, so it goes first.
        } else if self.view().zoomed && previewing {
            self.view().zoomed = false;
        } else if self.view().open {
            let v = self.view();
            v.open = false;
            v.query.clear();
        } else if !self.view().filter.query().is_empty() {
            self.view().filter = ListFilter::default();
        } else if !may_quit {
            // Nothing left to close.
        } else if self.writer.running() {
            // Quitting would end the wait for a write nobody has seen end.
            self.jump_note =
                Some("a write is in flight: wait for its result (Ctrl-C quits)".into());
        } else {
            self.quit = true;
        }
    }

    /// Ask the front end to copy the open preview, as plain text.
    fn copy(&mut self) {
        match self.preview_lines() {
            Some(lines) => {
                let (text, copied) = crate::messages::clipboard(&lines);
                let all = lines.len();
                self.jump_note = Some(if copied == all {
                    format!("copied the preview ({all} lines) to the clipboard (OSC 52)")
                } else {
                    format!(
                        "copied only the first {copied} of {all} lines: terminals limit the clipboard (OSC 52)"
                    )
                });
                self.copy_request = Some(text);
            }
            None => {
                self.jump_note = Some("y: open a message's preview first (Enter)".into());
            }
        }
    }

    /// Movement while help is shown scrolls it; false for any other action.
    fn help_action(&mut self, action: Action) -> bool {
        let half = (self.page / 2).max(1);
        let at = self.help_scroll;
        self.help_scroll = match action {
            Action::Up | Action::PrevMatch => at.saturating_sub(1),
            Action::Down | Action::NextMatch => at.saturating_add(1),
            Action::PageUp => at.saturating_sub(half),
            Action::PageDown => at.saturating_add(half),
            Action::Top => 0,
            Action::Bottom => self.help_max,
            _ => return false,
        }
        .min(self.help_max);
        true
    }

    /// How many lines of help the front end's popup cannot show at once.
    pub fn set_help_max(&mut self, lines: usize) {
        self.help_max = lines;
        self.help_scroll = self.help_scroll.min(lines);
    }

    /// Run in safe mode ([`crate::safe`]): the top line says so, the help
    /// says why and how to override it, `c` and `F12` are refused, and in
    /// production a tap asks first ([`Self::warn_before_tap`]).
    #[must_use]
    pub fn with_safe(mut self, safe: Option<Safe>) -> Self {
        self.safe = safe;
        self
    }

    /// Mark a Kubernetes snapshot and disable attached actions in its viewer.
    pub fn set_snapshot(&mut self, taken_ms: i64) {
        self.snapshot_ms = Some(taken_ms);
        self.safe.get_or_insert_with(Safe::forced);
        self.messages.set_snapshot();
    }

    #[cfg(feature = "tui")]
    pub(crate) const fn is_snapshot(&self) -> bool {
        self.snapshot_ms.is_some()
    }

    #[cfg(feature = "tui")]
    pub(crate) const fn snapshot_stream(&self) -> Option<&TapRequest> {
        self.tapped_stream.as_ref()
    }

    #[cfg(feature = "tui")]
    pub(crate) fn snapshot_note(&mut self, note: String) {
        self.jump_note = Some(note);
    }

    /// In production safe mode, ask before reading `what`: a box that says
    /// what will be read and what it costs, answered with `Enter` (go on)
    /// or `Esc` (cancel). True when it asks; the front end then reads
    /// nothing until [`Self::take_tap_answer`] says yes. Every tap asks
    /// again, and nothing is remembered.
    pub fn warn_before_tap(&mut self, what: &str) -> bool {
        if !self.production() {
            return false;
        }
        self.popup = Some((
            format!(
                "Production: about to read {what}.\n\nPassive: no Aeron client and no subscription, so the driver and its publishers cannot tell. It does read the live log files, uses memory here, and shows production data.\n\nEnter: read it    Esc: cancel"
            ),
            PopupKind::Tap,
        ));
        self.tap_answer = None;
        true
    }

    /// The answer to the tap warning, once: `true` to read, `false` to cancel.
    pub const fn take_tap_answer(&mut self) -> Option<bool> {
        self.tap_answer.take()
    }

    /// Say, in a box, that safe mode has `what` off.
    fn refuse(&mut self, what: &str) {
        if let Some(safe) = &self.safe {
            self.popup = Some((
                format!("{}\n\nEnter or Esc closes this.", safe.refusal(what)),
                PopupKind::Says,
            ));
        }
    }

    /// The text the user asked to copy to the clipboard, once.
    pub const fn take_copy(&mut self) -> Option<String> {
        self.copy_request.take()
    }

    /// Whether the terminal UI captures the mouse (the `Mouse` action and
    /// `--no-mouse` turn it off, so the terminal selects text).
    #[must_use]
    pub const fn mouse(&self) -> bool {
        self.mouse
    }

    /// Start with mouse capture on or off (`--no-mouse`).
    #[must_use]
    pub const fn with_mouse(mut self, on: bool) -> Self {
        self.mouse = on;
        self
    }

    fn edit(&mut self, f: impl FnOnce(&mut String)) {
        if self.previewing() {
            let lines = self.preview_lines().unwrap_or_default();
            let v = self.view();
            f(&mut v.query);
            v.current = 0;
            // Show the first match as the pattern is typed.
            if let Some(&(line, _, _)) = search(&v.query, &lines).unwrap_or_default().first() {
                v.scroll = line;
            }
            return;
        }
        let v = self.view();
        let mut text = v.filter.query().to_owned();
        f(&mut text);
        v.filter = ListFilter::new(&text);
        v.selected = 0;
        v.offset = 0;
    }

    fn move_by(&mut self, by: isize) {
        let len = self.visible().rows.len();
        let v = self.view();
        v.selected = v
            .selected
            .saturating_add_signed(by)
            .min(len.saturating_sub(1));
        v.link = 0;
        v.scroll = 0;
    }

    /// The id of the counter selected on the Counters tab, if any.
    fn selected_counter(&self) -> Option<i32> {
        let rows = self.visible().rows;
        rows.get(self.views[self.tab % TABS.len()].selected)?
            .first()?
            .parse()
            .ok()
    }

    /// Jump to the link the Counters tab's detail has marked.
    fn follow(&mut self) {
        let Some(id) = self.selected_counter() else {
            return;
        };
        let link = self.view().link;
        let jumps = self
            .shown()
            .map(|(now, _)| crate::explain::jumps(now, id))
            .unwrap_or_default();
        if let Some(target) = jumps.get(link % jumps.len().max(1)) {
            self.go(target);
        }
    }

    /// Show `target` on the tab and row it names, if that tab is shown and
    /// has the row; otherwise say why not in the status line.
    fn go(&mut self, target: &Target) {
        let found = match target {
            Target::Counter(id) => {
                let want = id.to_string();
                let found = self.select_row(Tab::Counters, |r| r.first() == Some(&want));
                if found {
                    // The target's own detail follows the jump.
                    let v = self.view();
                    v.open = true;
                    v.link = 0;
                }
                found
            }
            Target::Stream {
                stream_id,
                session_id,
                ipc,
                channel,
            } => {
                let (stream, session) = (stream_id.to_string(), session_id.to_string());
                self.select_row(Tab::Streams, |r| {
                    r.first() == Some(&stream)
                        && r.get(1) == Some(&session)
                        && r.last().is_some_and(|c| c.starts_with(IPC_PREFIX)) == *ipc
                        // Two streams can share a session id and a stream id:
                        // the channel tells them apart.
                        && channel.as_deref().is_none_or(|ch| {
                            r.last().is_some_and(|c| crate::streams::same_stream(ch, c))
                        })
                })
            }
            Target::Recording(id) => {
                let want = id.to_string();
                let shown: Vec<Tab> = [Tab::Recordings, Tab::ArchiveDir]
                    .into_iter()
                    .filter(|t| self.archive_tabs.contains(t))
                    .collect();
                let found = shown
                    .iter()
                    .any(|t| self.select_row(*t, |r| r.first() == Some(&want)));
                if !found {
                    self.jump_note = Some(if shown.is_empty() {
                        format!(
                            "recording {id}: no Recordings tab (start with --control or --archive-dir)"
                        )
                    } else {
                        format!("recording {id} is not in the archive tabs' lists")
                    });
                }
                return;
            }
        };
        if !found {
            let hidden = if self.archive_streams == ArchiveStreams::Hide
                && matches!(target, Target::Stream { .. })
            {
                " (if it is an archive stream, A on the Streams tab shows it)"
            } else {
                ""
            };
            self.jump_note = Some(format!(
                "{} is not on screen{hidden}",
                crate::explain::target_text(target)
            ));
        }
    }

    /// Select, on `tab`, the first row `is` accepts, clearing that tab's
    /// filter once if it hides every such row; false (and nothing changed)
    /// when the tab is not shown or has none.
    fn select_row(&mut self, tab: Tab, is: impl Fn(&[String]) -> bool) -> bool {
        let i = Self::index(tab);
        if !self.is_shown(i) {
            return false;
        }
        let find = |m: &Self| m.filtered_tab(i).rows.iter().position(|r| is(r));
        let mut at = find(self);
        if at.is_none() && !self.views[i].filter.query().is_empty() {
            self.views[i].filter = ListFilter::default();
            at = find(self);
        }
        let Some(at) = at else { return false };
        self.show_tab(i);
        self.views[i].selected = at;
        true
    }

    fn clamp(&mut self) {
        let len = self.visible().rows.len();
        let page = self.page;
        let v = self.view();
        v.selected = v.selected.min(len.saturating_sub(1));
        if v.selected < v.offset {
            v.offset = v.selected;
        } else if v.selected >= v.offset + page {
            v.offset = v.selected + 1 - page;
        }
        v.offset = v.offset.min(len.saturating_sub(1));
        if len == 0 {
            v.open = false;
        }
    }

    fn shown(&self) -> Option<(&Snapshot, Option<&Delta>)> {
        match &self.frozen {
            Some((n, p)) => Some((n, p.as_deref())),
            None => self.now.as_deref().map(|n| (n, self.previous.as_deref())),
        }
    }

    /// The shown tab's table before filter and sort, if there is a read.
    #[must_use]
    pub fn raw(&self) -> Table {
        self.raw_tab(self.tab % TABS.len())
    }

    /// The messages `tab` shows: its list, or the copy taken at a pause.
    fn shown_messages(&self, tab: Tab) -> &VecDeque<Arc<Decoded>> {
        let frozen = match tab {
            Tab::Payload => &self.frozen_payload,
            _ => &self.frozen_messages,
        };
        frozen.as_ref().unwrap_or_else(|| &self.log_of(tab).ring)
    }

    /// The message selected on the shown tab.
    fn selected_message(&self) -> Option<&Decoded> {
        let tab = self.tab();
        let key = self.selected_key(Self::index(tab))?;
        self.shown_messages(tab)
            .iter()
            .find(|d| d.position.to_string() == key)
            .map(Arc::as_ref)
    }

    /// The preview's text, while it is open.
    fn preview_lines(&self) -> Option<Vec<String>> {
        self.previewing()
            .then(|| self.selected_message())
            .flatten()
            .map(|d| {
                self.log_of(self.tab())
                    .preview(d, self.views[self.tab % TABS.len()].raw_payload)
            })
    }

    /// How many tab tables this monitor has built, a table being a copy of a
    /// tab's rows as text: what a read, a key or a draw costs in memory, for
    /// tests and diagnostics.
    #[must_use]
    pub const fn tables_built(&self) -> u64 {
        self.built_tables.get()
    }

    fn raw_tab(&self, i: usize) -> Table {
        self.table_partial.set(false);
        self.built_tables.set(self.built_tables.get() + 1);
        if TABS[i].tab.is_messages() {
            return crate::messages::table(
                self.shown_messages(TABS[i].tab).iter().map(Arc::as_ref),
            );
        }
        if TABS[i].tab.is_archive() {
            return self.archive_table(TABS[i].tab);
        }
        self.shown().map_or_else(Table::default, |(now, previous)| {
            // The view's filter and sort act before the table is cut.
            let view = &self.views[i];
            let keep = |row: &[String]| view.filter.is_match(&row.join(" "));
            let wanted = Wanted {
                keep: (!view.filter.query().is_empty()).then_some(&keep),
                sort: view.sort,
                archive: (TABS[i].tab == Tab::Streams)
                    .then(|| (self.classified_streams(now), self.archive_streams)),
                archive_visible: (TABS[i].tab == Tab::Streams).then_some(&self.archive_visible),
            };
            let (table, cut) =
                bounded_table(TABS[i].tab, now, previous, self.mark.as_ref(), &wanted);
            self.table_partial.set(cut);
            table
        })
    }

    /// An archive tab's rows as last read; Recordings gains each active
    /// recording's lag (C4) from the shown read of the driver's counters.
    fn archive_table(&self, tab: Tab) -> Table {
        if tab == Tab::Recordings && self.counters_view() {
            let empty = Snapshot::default();
            return crate::archive::counters_table(self.shown().map_or(&empty, |(now, _)| now));
        }
        let archive_id = self
            .archive
            .get(&tab)
            .and_then(|(_, status)| crate::archive::status_archive_id(status));
        let mut t = self
            .archive
            .get(&tab)
            .map_or_else(|| headers(tab), |(t, _)| t.clone());
        if tab == Tab::Recordings {
            let lags = self
                .shown()
                .map(|(now, _)| crate::archive::lags(now))
                .unwrap_or_default();
            t.columns.extend(["rec pos", "lag"]);
            t.numeric.extend([true, true]);
            for row in &mut t.rows {
                let id = row.first().and_then(|c| c.parse::<i64>().ok());
                let lag = id.and_then(|id| crate::archive::find_lag(&lags, archive_id, id));
                row.push(lag.map_or_else(|| "-".into(), |l| l.recorded.to_string()));
                row.push(
                    lag.and_then(|l| l.lag)
                        .map_or_else(|| "-".into(), |v| v.to_string()),
                );
            }
        }
        t
    }

    fn visible(&self) -> Table {
        self.filtered_tab(self.tab % TABS.len())
    }

    /// The key of tab `i`'s selected row, if it has rows.
    fn selected_key(&self, i: usize) -> Option<String> {
        let rows = self.filtered_tab(i).rows;
        rows.get(self.views[i].selected)
            .map(|r| row_key(TABS[i].tab, r))
    }

    fn filtered_tab(&self, i: usize) -> Table {
        let view = &self.views[i];
        let mut table = self.raw_tab(i);
        if !view.filter.query().is_empty() {
            table
                .rows
                .retain(|row| view.filter.is_match(&row.join(" ")));
        }
        // The Streams table comes sorted, archive streams last if so asked:
        // sorting it again here would mix them back in.
        if let Some((col, desc)) = view.sort
            && TABS[i].tab != Tab::Streams
        {
            let numeric = table.numeric.get(col).copied().unwrap_or(false);
            table.rows.sort_by(|left, right| {
                let (left, right) = (left.get(col), right.get(col));
                let order = if numeric {
                    let number = |s: Option<&String>| s.and_then(|s| s.parse::<f64>().ok());
                    number(left)
                        .partial_cmp(&number(right))
                        .unwrap_or(std::cmp::Ordering::Equal)
                } else {
                    left.cmp(&right)
                };
                if desc { order.reverse() } else { order }
            });
        }
        table
    }

    /// The baseline the mark took, counter id to value.
    #[must_use]
    pub const fn mark(&self) -> Option<&HashMap<i32, i64>> {
        self.mark.as_ref()
    }

    /// The health line for the latest read (live even while paused).
    #[must_use]
    pub fn health(&self) -> Health {
        if let Some(why) = &self.failure {
            return Health {
                verdict: crate::health::Verdict::Alarm,
                reasons: vec![crate::tables::clean(&format!("read failed: {why}"))],
            };
        }
        self.now.as_ref().map_or_else(
            || Health {
                verdict: crate::health::Verdict::Alarm,
                reasons: vec!["no read of the driver yet".into()],
            },
            |n| judge_delta(self.previous.as_deref(), n, self.mark.as_ref(), self.built),
        )
    }

    /// Directory, pid and heartbeat age, or why the last read failed.
    /// Embedded mode's stats are the tool's own driver, and say so.
    fn status(&self) -> String {
        let own = match self.mode {
            Mode::Embedded => "own driver ",
            Mode::Attached | Mode::Both => "",
        };
        let line = match (&self.failure, &self.now) {
            (Some(why), _) => format!("{own}read failed: {why}"),
            (None, Some(n)) => format!(
                "{own}dir={}  driver pid {}  heartbeat {} ms",
                n.driver.dir,
                n.driver.pid,
                n.heartbeat_age_ms()
            ),
            (None, None) => format!("{own}no read yet"),
        };
        let line = match self.seen() {
            Some(ids) if self.detected.as_ref().is_some_and(|d| d.asked.is_none()) => format!(
                "{line}  {} detected (Recordings tab; {})",
                archives(&ids),
                if self.safe.is_some() {
                    "safe mode: no client"
                } else {
                    "c connects"
                }
            ),
            _ => line,
        };
        match &self.jump_note {
            Some(note) => format!("{note}  {line}"),
            None => line,
        }
    }

    /// The open picker as drawn.
    fn picker(&self) -> Option<Picker> {
        self.picking
            .as_ref()
            .map(|(kind, filter, selected, anchor)| {
                let PickerRows {
                    table,
                    hits,
                    hidden_archive,
                    ..
                } = self.picker_rows(*kind, filter);
                Picker {
                    kind: *kind,
                    selected: picked_index(*kind, &table, *selected, anchor),
                    table,
                    hits,
                    filter: filter.query().to_owned(),
                    hidden_archive,
                }
            })
    }

    /// The shown tab's own status line ([`Screen::messages`]).
    fn tab_status(&self, picker: Option<&Picker>) -> String {
        match self.tab() {
            Tab::Messages => {
                let status = self.messages.status();
                if let Some(notice) = picker.and_then(Picker::hidden_notice) {
                    format!("{notice}  {status}")
                } else {
                    status
                }
            }
            Tab::Streams => self.streams_status(),
            Tab::Payload if self.payload.label.is_none() => {
                "no recording replayed: pick one on the Recordings tab (w or F4)".into()
            }
            Tab::Payload => self.payload.status(),
            Tab::Recordings if self.counters_view() => self.counters_status(),
            tab => self
                .archive
                .get(&tab)
                .map(|(_, s)| s.clone())
                .unwrap_or_default(),
        }
    }

    /// The keys that do something on the screen as it is now, the tab's own
    /// first. Empty while a box with instructions of its own has the
    /// keyboard: help, a filter being typed, a picker, a prompt, the writer.
    fn hints(
        &self,
        rows: usize,
        preview: Option<&Preview>,
        detail: Option<&[(String, String)]>,
    ) -> Vec<Hint> {
        if self.help
            || self.editing
            || self.prompt.is_some()
            || self.picking.is_some()
            || self.writer.is_open()
        {
            return Vec::new();
        }
        let mut hints = Hints(Vec::new());
        let paused = self.frozen.is_some() || self.frozen_messages.is_some();
        let pause = if paused { "resume" } else { "pause" };
        let v = &self.views[self.tab % TABS.len()];
        let meanings = self.tab().is_messages() && self.log_of(self.tab()).label.is_some();
        if let Some(p) = preview {
            let last = p.lines.len().saturating_sub(1);
            hints.add(true, Action::Search, "search");
            hints.add(p.matches.len() > 1, Action::NextMatch, "next");
            hints.add(p.matches.len() > 1, Action::PrevMatch, "prev");
            let zoom = if v.zoomed { "list" } else { "full" };
            hints.add(true, Action::Zoom, zoom);
            hints.add(true, Action::Copy, "copy");
            hints.add(
                true,
                Action::RawPayload,
                if v.raw_payload { "decode" } else { "raw" },
            );
            hints.add(p.scroll < last, Action::Down, "down");
            hints.add(p.scroll > 0, Action::Up, "up");
            let close = if v.zoomed { "back" } else { "close" };
            hints.plain(Action::Back, close);
            hints.add(true, Action::Help, "keys");
            hints.add(true, Action::Pause, pause);
            hints.add(meanings, Action::Interpret, "meanings");
            return hints.0;
        }
        self.tab_hints(&mut hints, rows, detail);
        if self.writer.has_result() {
            hints.plain(Action::Back, "dismiss");
        } else if v.open {
            hints.plain(Action::Back, "close");
        } else if !v.filter.query().is_empty() {
            hints.plain(Action::Back, "clear");
        } else {
            hints.add(!self.writer.running(), Action::Back, "quit");
        }
        hints.add(true, Action::Help, "keys");
        hints.add(true, Action::Search, "filter");
        hints.add(rows > 0, Action::Sort, "sort");
        hints.add(true, Action::Pause, pause);
        hints.add(true, Action::History, "history");
        hints.0
    }

    /// The list's hints that belong to the shown tab.
    fn tab_hints(&self, hints: &mut Hints, rows: usize, detail: Option<&[(String, String)]>) {
        let tab = self.tab();
        let v = &self.views[self.tab % TABS.len()];
        let closed = rows > 0 && !v.open;
        let meanings = tab.is_messages() && self.log_of(tab).label.is_some();
        match tab {
            Tab::Streams => {
                hints.add(rows > 0, Action::Watch, "messages");
                hints.add(
                    v.open && detail.is_some() && !self.production(),
                    Action::RawPayload,
                    if v.raw_payload { "decode" } else { "raw" },
                );
                hints.add(
                    !self.streams_status().is_empty(),
                    Action::ArchiveStreams,
                    "archive",
                );
            }
            Tab::Messages => {
                hints.add(self.shown().is_some(), Action::Watch, "pick stream");
            }
            Tab::Recordings => {
                if self.counters_view() {
                    let does = self.connect_does("connect");
                    hints.add(does.is_some(), Action::Connect, does.unwrap_or_default());
                } else {
                    hints.add(rows > 0, Action::Watch, "replay");
                }
            }
            Tab::Driver => hints.add(self.writer.offers(tab), Action::Writes, "write actions"),
            _ => {}
        }
        let open = if tab.is_messages() {
            "preview"
        } else {
            "detail"
        };
        if closed {
            hints.plain(Action::Open, open);
        }
        hints.add(meanings, Action::Interpret, "meanings");
        if tab == Tab::Recordings && !self.counters_view() {
            let does = self.connect_does(if self.detached {
                "attach"
            } else {
                "other channel"
            });
            hints.add(does.is_some(), Action::Connect, does.unwrap_or_default());
        }
        if tab == Tab::Counters
            && v.open
            && let Some((now, _)) = self.shown()
        {
            let links = self
                .selected_counter()
                .map_or(0, |id| crate::explain::jumps(now, id).len());
            hints.add(links > 0, Action::Follow, "follow");
            hints.add(links > 1, Action::Related, "next link");
        }
        if matches!(tab, Tab::Counters | Tab::Streams) && detail.is_some() {
            let most = scroll_limit(detail);
            hints.add(v.scroll < most, Action::DetailDown, "scroll");
            hints.add(v.scroll > 0, Action::DetailUp, "back up");
        }
        hints.add(
            tab == Tab::Counters && self.now.is_some(),
            Action::Mark,
            "mark",
        );
    }

    /// The open detail of `row`, as label and value lines.
    fn detail_pairs(&self, columns: &[&str], row: &[String]) -> Vec<(String, String)> {
        // The Streams detail starts with the stream's clients, last message
        // and log metadata (3c): the row itself is on screen in the list
        // beside it.
        let mut pairs: Vec<(String, String)> = self
            .stream_detail
            .as_ref()
            .map(|(_, read)| read.clone())
            .unwrap_or_default();
        pairs.extend(
            columns
                .iter()
                .zip(row)
                .map(|(c, v)| ((*c).to_owned(), v.clone())),
        );
        // The Counters detail explains the counter and its links.
        if self.tab() == Tab::Counters
            && let Some((now, _)) = self.shown()
            && let Some(id) = row.first().and_then(|s| s.parse::<i32>().ok())
        {
            let n = crate::explain::jumps(now, id).len();
            let cursor = (n > 0).then(|| self.views[self.tab % TABS.len()].link % n);
            pairs.extend(crate::explain::rows(now, id, cursor));
        }
        pairs
    }

    /// What to draw.
    #[must_use]
    pub fn screen(&self) -> Screen {
        let v = &self.views[self.tab % TABS.len()];
        let table = self.visible();
        let mut partial: Vec<_> = self
            .shown()
            .into_iter()
            .flat_map(|(now, _)| &now.notes)
            .filter(|note| note.starts_with(crate::budget::PARTIAL))
            .cloned()
            .collect();
        if self.table_partial.get() {
            partial.push(crate::budget::cut("table output"));
        }
        if self.tab() == Tab::ArchiveDir {
            partial.extend(self.archive_dir_partial.iter().cloned());
        }
        // The page is the last frame's, so a screen just made taller is
        // covered too.
        let shown = v.offset..v.offset.saturating_add(self.page.max(MARKED_ROWS));
        let hits = marks(&v.filter, &table.rows, &shown);
        let selected = (!table.rows.is_empty()).then_some(v.selected);
        let messages_tab = self.tab().is_messages();
        let preview = self.preview_lines().map(|lines| {
            let (matches, error) = match search(&v.query, &lines) {
                Ok(m) => (m, None),
                Err(e) => (Vec::new(), Some(crate::tables::clean(&e))),
            };
            Preview {
                scroll: v.scroll.min(lines.len().saturating_sub(1)),
                current: (!matches.is_empty()).then(|| v.current.min(matches.len() - 1)),
                query: v.query.clone(),
                matches,
                error,
                lines,
            }
        });
        let detail = selected
            .filter(|_| v.open && !messages_tab)
            .and_then(|i| table.rows.get(i))
            .map(|row| self.detail_pairs(&table.columns, row));
        let history = self.counter_history(selected.and_then(|i| table.rows.get(i)));
        let clients = self
            .tapped_stream
            .as_ref()
            .filter(|_| self.tab() == Tab::Messages)
            .zip(self.shown())
            .map(|(request, (now, _))| crate::clients::header(now, request));
        let key_line = self.hints(table.rows.len(), preview.as_ref(), detail.as_deref());
        let picker = self.picker();
        let messages = self.tab_status(picker.as_ref());
        Screen {
            partial,
            snapshot_age: self
                .snapshot_ms
                .map(|ms| crate::now_ms().saturating_sub(ms).max(0) / 1000),
            clients,
            hints: key_line,
            tab: Some(self.tab()),
            selected,
            offset: v.offset,
            sort: v.sort,
            filter: v.filter.query().to_owned(),
            filter_literal: v.filter.literal(),
            editing: self.editing,
            mouse: self.mouse,
            zoomed: v.zoomed && preview.is_some(),
            detail_scroll: if matches!(self.tab(), Tab::Counters | Tab::Streams) && detail.is_some()
            {
                v.scroll
            } else {
                0
            },
            detail,
            help: self.help,
            help_scroll: self.help_scroll,
            paused: self.frozen.is_some() || self.frozen_messages.is_some(),
            health: self.health(),
            status: self.status(),
            history,
            table,
            hits,
            preview,
            types: if messages_tab {
                self.log_of(self.tab()).types()
            } else {
                Table::default()
            },
            picker,
            messages,
            mode: self.mode,
            tabs: self.shown_tabs(),
            prompt: self.prompt.as_deref().map(crate::tables::clean),
            write: self.writer.enabled(),
            writer: self.writer.view(),
            posture: self.posture(),
            safe: self.safe.as_ref().map(|s| SafeLine {
                mark: s.mark(),
                production: s.production().is_some(),
                why: format!("Off: {}. {}", crate::safe::OFF, s.why()),
            }),
            popup: self.popup.as_ref().map(|(text, _)| text.clone()),
        }
    }

    /// The per-sample growth of the selected counter, on the Counters tab.
    fn counter_history(&self, row: Option<&Vec<String>>) -> Vec<u64> {
        match (self.tab(), row) {
            (Tab::Counters, Some(row)) => row
                .first()
                .and_then(|id| id.parse::<i32>().ok())
                .and_then(|id| self.history.get(&id))
                .map(|h| {
                    h.iter()
                        .zip(h.iter().skip(1))
                        .map(|(a, b)| u64::try_from(b.saturating_sub(*a)).unwrap_or(0))
                        .collect()
                })
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }
}

/// The hint line being built, from the key table.
struct Hints(Vec<Hint>);

impl Hints {
    /// `action`'s vim key, when it does something here.
    fn add(&mut self, when: bool, action: Action, does: &'static str) {
        if let Some(key) = key_of(action, false).filter(|_| when) {
            self.0.push(Hint { key, does });
        }
    }

    /// `action`'s plain key: Enter and Esc say more than `l` and `q`.
    fn plain(&mut self, action: Action, does: &'static str) {
        if let Some(key) = key_of(action, true) {
            self.0.push(Hint { key, does });
        }
    }
}

/// How far a detail scrolls: a row wraps to a few lines at most.
fn scroll_limit(detail: Option<&[(String, String)]>) -> usize {
    detail.map_or(0, |d| d.len().saturating_mul(4))
}

/// `an archive`, `archive 42` or `archives 42, 43`.
fn archives(ids: &BTreeSet<i64>) -> String {
    let list = ids
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    match ids.len() {
        0 => "an archive".into(),
        1 => format!("archive {list}"),
        _ => format!("archives {list}"),
    }
}

/// [`hits`] for the rows in `shown`; every other row stays empty, so what a
/// frame holds does not grow with the list.
fn marks(filter: &ListFilter, rows: &[Vec<String>], shown: &Range<usize>) -> Vec<Vec<Vec<usize>>> {
    rows.iter()
        .enumerate()
        .map(|(i, row)| {
            // No filter marks nothing: do not read the row for it.
            (shown.contains(&i) && !filter.query().is_empty())
                .then(|| hits(filter, row))
                .flatten()
                .unwrap_or_default()
        })
        .collect()
}

/// Per-cell match positions of `filter` over the row's cells joined by a
/// space, or `None` when the row does not match.
///
/// Each cell is marked on its own first [`MARK_LIMIT`] columns, as each is
/// cut on screen on its own; a zero-width char is never drawn, so never marked.
fn hits(filter: &ListFilter, row: &[String]) -> Option<Vec<Vec<usize>>> {
    // Where each cell starts in the joined row, and the runs of chars there
    // that a screen can draw.
    let mut starts = Vec::with_capacity(row.len());
    let mut shown: Vec<Range<usize>> = Vec::new();
    let mut at = 0;
    for text in row {
        starts.push(at);
        let mut used = 0;
        let mut chars = text.chars();
        while used < MARK_LIMIT
            && let Some(c) = chars.next()
        {
            let wide = columns(c);
            if wide > 0 {
                match shown.last_mut() {
                    Some(run) if run.end == at => run.end += 1,
                    _ => shown.push(at..at + 1),
                }
            }
            used += wide;
            at += 1;
        }
        // The rest of the cell, and the joining space.
        at += chars.count() + 1;
    }
    let mut found = filter.matches_in(&row.join(" "), &shown)?;
    // The positions are in order: cut them off cell by cell, from the last.
    let mut per: Vec<Vec<usize>> = starts
        .iter()
        .rev()
        .map(|&start| {
            let own = found.split_off(found.partition_point(|&p| p < start));
            own.into_iter().map(|p| p - start).collect()
        })
        .collect();
    per.reverse();
    Some(per)
}

#[cfg(test)]
mod tests {
    use super::{ListFilter, hits};

    fn marked(query: &str, cells: &[String]) -> Option<Vec<Vec<usize>>> {
        hits(&ListFilter::new(query), cells)
    }

    #[test]
    fn a_pause_does_not_copy_the_messages() {
        let mut m = super::Monitor::new(crate::Built::linked());
        let batch = crate::tap::Batch {
            messages: vec![crate::tap::Captured {
                position: 0,
                session_id: 1,
                stream_id: 1,
                bytes: vec![1; 64],
            }],
            ..crate::tap::Batch::default()
        };
        m.take(batch, 1);
        let before = m.held_bytes();
        m.apply(super::Action::Pause);
        // The memory, not only the pointers: the pause costs nothing until the
        // live list moves on.
        assert!(before > 0);
        assert_eq!(m.held_bytes(), before, "the pause held a copy");
        let frozen = m.frozen_messages.as_ref().and_then(|r| r.front());
        assert_eq!(
            frozen.map(|d| d.bytes.as_ptr()),
            m.messages.ring.front().map(|d| d.bytes.as_ptr())
        );
    }

    #[test]
    fn a_long_cell_does_not_take_the_marks_of_the_cells_after_it() {
        // Drawn cut at its column, so the next cell is on screen.
        let row = ["a".repeat(2_000), "zz".into()];
        assert_eq!(marked("zz", &row), Some(vec![vec![], vec![0, 1]]));
        let all = marked(".", &row).unwrap_or_default();
        assert_eq!(all[0], (0..1024).collect::<Vec<_>>());
        assert_eq!(all[1], [0, 1]);
    }

    #[test]
    fn zero_width_chars_are_not_marked_and_do_not_count() {
        let row = [format!("a{}V", "\u{200b}".repeat(2_000))];
        assert_eq!(marked("V", &row), Some(vec![vec![2_001]]));
        assert_eq!(marked(".", &row), Some(vec![vec![0, 2_001]]));
    }
}
