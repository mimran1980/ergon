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
use crate::filter::{ListFilter, MARK_LIMIT, char_spans};
use crate::health::{Built, Health, judge};
use crate::history::{Entry, Kind};
use crate::interpret::Interpreter;
use crate::keys::{Key, KeyMap};
use crate::links::Target;
use crate::messages::{Decoded, Messages};
use crate::snapshot::{Snapshot, now_ms, read};
use crate::streams::IPC_PREFIX;
use crate::tables::{Source, TABS, Tab, Table, columns, row_key, table};
use crate::tap::Batch;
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
    /// Open the history picker: streams, channels and schemas used before
    /// (spec 8.8).
    History,
    /// Counters tab: mark the next link of the selected counter's detail
    /// (its owner, stream, recording, sibling counters).
    Related,
    /// Counters tab: jump to the marked link, on the tab and row it names.
    Follow,
    /// Counters tab: scroll the open detail up a line.
    DetailUp,
    /// Counters tab: scroll the open detail down a line.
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
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct TabView {
    selected: usize,
    offset: usize,
    sort: Option<(usize, bool)>,
    /// Compiled when its text changes, not on each draw.
    filter: ListFilter,
    open: bool,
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
    /// Counters tab: lines the open detail is scrolled down.
    pub detail_scroll: usize,
    /// The tab's status line: on Messages what is tapped and what was lost;
    /// on the archive tabs their source, disk use and any read failure.
    pub messages: String,
    /// The tabs shown, in screen order (the archive tabs only with their source).
    pub tabs: Vec<Tab>,
    /// The history picker, while it is open.
    pub picker: Option<Picker>,
    /// How the tool reaches the driver; embedded mode is drawn with a
    /// standing `LIVE RECEIVER` mark.
    pub mode: Mode,
    /// The control channel being typed, while the prompt is open.
    pub prompt: Option<String>,
    /// Started with `--write`: drawn `WRITE`, else `READ ONLY`.
    pub write: bool,
    /// The writer flow: its menu, preview and confirm box, or result line.
    pub writer: Option<View>,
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

/// The history picker (spec 8.8): entries this run can open, filtered.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Picker {
    /// Kind, value, stream and schemas per entry, newest first, filtered.
    pub table: Table,
    /// Per row, per cell: char indices the filter matched.
    pub hits: Vec<Vec<Vec<usize>>>,
    /// Selected row, in `table.rows`.
    pub selected: usize,
    /// The filter text.
    pub filter: String,
}

/// The core: reads in, actions in, a [`Screen`] out.
#[allow(clippy::struct_excessive_bools)] // independent toggles the keys flip
#[derive(Clone, Debug)]
pub struct Monitor {
    built: Built,
    now: Option<Snapshot>,
    previous: Option<Snapshot>,
    frozen: Option<(Snapshot, Option<Snapshot>)>,
    mark: Option<HashMap<i32, i64>>,
    history: HashMap<i32, VecDeque<i64>>,
    tab: usize,
    views: [TabView; TABS.len()],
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
    frozen_messages: Option<VecDeque<Decoded>>,
    /// The Payload tab's replayed messages, and the paused copy of them.
    payload: Messages,
    frozen_payload: Option<VecDeque<Decoded>>,
    replay_request: Option<i64>,
    tap_request: Option<(i32, i32)>,
    /// Streams detail: the open stream (stream, session) and its log's
    /// metadata ([`crate::log::stream_fields`]).
    stream_log: Option<StreamLog>,
    /// History entries the picker offers ([`Self::with_history`]).
    remembered: Vec<Entry>,
    /// The picker's filter and selection, while it is open.
    picking: Option<(ListFilter, usize)>,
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
}

/// An archive found in the counters, and what the user asked of it.
#[derive(Clone, Debug, Default)]
struct Detected {
    /// The control session the user asked for.
    asked: Option<Control>,
}

/// The open Streams detail's (stream, session) and its log's fields.
type StreamLog = ((i32, i32), Vec<(String, String)>);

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
            stream_log: None,
            remembered: Vec::new(),
            picking: None,
            picked: None,
            mode: Mode::Attached,
            archive_tabs: Vec::new(),
            archive: HashMap::new(),
            built,
            now: None,
            previous: None,
            frozen: None,
            mark: None,
            history: HashMap::new(),
            tab: 0,
            views: Default::default(),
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
    /// archive; the first time ask for the local control channel, after that
    /// (or when IPC cannot reach it) ask which channel.
    fn connect_key(&mut self) {
        if self.detected.is_none() || self.seen().is_none() {
            return;
        }
        self.tab = Self::index(Tab::Recordings);
        self.help = false;
        let asked = self.asked().map(|c| c.channel.clone());
        if asked.is_none() && !self.mode.receiver() {
            self.ask(self.connect.channel.clone());
        } else {
            self.prompt = Some(asked.unwrap_or_else(|| "aeron:".into()));
            self.editing = true;
        }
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
                    self.ask(channel);
                }
            }
            _ => {}
        }
    }

    /// The Recordings tab's status line while it shows the counters.
    fn counters_status(&self) -> String {
        let ids = self.seen();
        if let Some((_, failed)) = self.archive.get(&Tab::Recordings) {
            return format!("{failed}  (c: another channel; the rows are the driver's counters)");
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
        let how = if self.mode.receiver() {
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
        if !tab.is_archive() || self.frozen.is_some() {
            return;
        }
        let i = Self::index(tab);
        let key = self.selected_key(i);
        self.archive.insert(tab, (table, status));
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

    /// A tap opened on `label`: the Messages tab starts again.
    pub fn tapped(&mut self, label: String) {
        self.messages.open(label);
        self.frozen_messages = None;
        let i = Self::index(Tab::Messages);
        self.views[i] = TabView::default();
    }

    /// The tap stopped (the stream closed, or could not be opened).
    pub fn tap_failed(&mut self, why: String) {
        self.messages.failure = Some(why);
    }

    /// The stream the user asked to watch ([`Action::Watch`]) as stream id
    /// and session id, once: the front end opens the tap.
    pub const fn take_tap_request(&mut self) -> Option<(i32, i32)> {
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
        let keys: Vec<Option<String>> = (0..TABS.len()).map(|i| self.selected_key(i)).collect();
        self.failure = None;
        self.previous = self.now.replace(s);
        for (i, key) in keys.into_iter().enumerate() {
            let Some(key) = key else { continue };
            let tab = TABS[i].tab;
            if let Some(at) = self
                .filtered_tab(i)
                .rows
                .iter()
                .position(|r| row_key(tab, r) == key)
            {
                self.views[i].selected = at;
            }
        }
        self.clamp();
        if self.frozen.is_none() {
            self.stream_log = None;
        }
        self.refresh_stream_log();
    }

    /// The open Streams detail's stream as (stream, session), if any.
    fn open_stream(&self) -> Option<(i32, i32)> {
        let i = Self::index(Tab::Streams);
        if self.tab() != Tab::Streams || !self.views[i].open {
            return None;
        }
        let rows = self.filtered_tab(i).rows;
        let row = rows.get(self.views[i].selected)?;
        Some((row.first()?.parse().ok()?, row.get(1)?.parse().ok()?))
    }

    /// Read the open Streams detail's log metadata when its stream changed
    /// (or after a new read cleared it): a few hundred bytes of one file.
    fn refresh_stream_log(&mut self) {
        let Some(key) = self.open_stream() else {
            self.stream_log = None;
            return;
        };
        if self.stream_log.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        let fields = self.shown().map_or_else(Vec::new, |(now, _)| {
            crate::log::stream_fields(now, key.0, key.1)
        });
        self.stream_log = Some((key, fields));
    }

    /// Read the driver in `dir` now and take the read, or record why it
    /// failed: the one call a front end makes on each tick.
    pub fn poll(&mut self, dir: &Path) {
        match read(dir, now_ms()) {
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

    /// The offered entries that match the picker's filter, with their rows
    /// and match positions.
    fn picker_rows(&self, filter: &ListFilter) -> (Vec<&Entry>, Table, Vec<Vec<Vec<usize>>>) {
        let offered = self.offered();
        let mut table = crate::history::table(offered.iter().copied());
        let mut kept = Vec::new();
        let mut rows = Vec::new();
        let mut all_hits = Vec::new();
        for (entry, row) in offered.into_iter().zip(table.rows.drain(..)) {
            if let Some(h) = hits(filter, &row) {
                kept.push(entry);
                rows.push(row);
                all_hits.push(h);
            }
        }
        table.rows = rows;
        (kept, table, all_hits)
    }

    /// Open the history picker; typing goes to its filter.
    fn open_picker(&mut self) {
        self.picking = Some((ListFilter::default(), 0));
        self.editing = true;
        self.help = false;
    }

    /// An action while the history picker is open: movement, the filter,
    /// pick (Enter) or close (Esc); every other action is ignored.
    fn picker_action(&mut self, action: Action) {
        let Some((filter, selected)) = self.picking.clone() else {
            return;
        };
        let (entries, _, _) = self.picker_rows(&filter);
        let last = entries.len().saturating_sub(1);
        let chosen = entries.get(selected).map(|e| (*e).clone());
        let mut next = (filter, selected);
        match action {
            Action::Up => next.1 = selected.saturating_sub(1),
            Action::Down => next.1 = (selected + 1).min(last),
            Action::Input(c) => next = (ListFilter::new(&format!("{}{c}", next.0.query())), 0),
            Action::InputBack => {
                let mut text = next.0.query().to_owned();
                text.pop();
                next = (ListFilter::new(&text), 0);
            }
            Action::InputDone => {
                self.picked = chosen;
                self.picking = None;
                self.editing = false;
                return;
            }
            Action::Back | Action::Close => {
                self.picking = None;
                self.editing = false;
                return;
            }
            _ => return,
        }
        self.picking = Some(next);
    }

    /// Apply one action.
    pub fn apply(&mut self, action: Action) {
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
            Action::Mouse => self.mouse = !self.mouse,
            Action::Zoom => self.zoom(),
            Action::Copy => self.copy(),
            Action::Up | Action::PrevMatch => self.move_by(-1),
            Action::Down | Action::NextMatch => self.move_by(1),
            Action::PageUp => self.move_by(-isize::try_from(half).unwrap_or(1)),
            Action::PageDown => self.move_by(isize::try_from(half).unwrap_or(1)),
            Action::Top => self.view().selected = 0,
            Action::Bottom => self.view().selected = len.saturating_sub(1),
            Action::NextTab => self.tab = self.step_tab(false),
            Action::PrevTab => self.tab = self.step_tab(true),
            Action::SelectTab(n) if self.is_shown(n) => self.tab = n,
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
            Action::History => self.open_picker(),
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
        self.refresh_stream_log();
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
            self.tab = Self::index(Tab::Payload);
        }
    }

    /// Streams tab: show the selected stream's messages (the Messages tab).
    /// Recordings tab: replay the selected recording.
    fn watch(&mut self) {
        if self.tab() == Tab::Recordings {
            self.watch_recording();
        } else if self.tab() == Tab::Streams
            && let Some(row) = self
                .visible()
                .rows
                .get(self.views[self.tab % TABS.len()].selected)
            && let (Some(Ok(stream)), Some(Ok(session))) = (
                row.first().map(|s| s.parse::<i32>()),
                row.get(1).map(|s| s.parse::<i32>()),
            )
        {
            self.tap_request = Some((stream, session));
            self.tab = Self::index(Tab::Messages);
        }
    }

    /// The Counters detail's keys: mark the next link, follow it, scroll.
    /// They do nothing on any other tab.
    fn counter_detail(&mut self, action: Action) {
        if self.tab() != Tab::Counters {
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
                // A row wraps to a few lines at most; no scrolling past them.
                let most = self
                    .screen()
                    .detail
                    .map_or(0, |d| d.len().saturating_mul(4));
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
            self.jump_note = Some(format!(
                "{} is not on screen",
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
        self.tab = i;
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

    fn shown(&self) -> Option<(&Snapshot, Option<&Snapshot>)> {
        match &self.frozen {
            Some((n, p)) => Some((n, p.as_ref())),
            None => self.now.as_ref().map(|n| (n, self.previous.as_ref())),
        }
    }

    /// The shown tab's table before filter and sort, if there is a read.
    #[must_use]
    pub fn raw(&self) -> Table {
        self.raw_tab(self.tab % TABS.len())
    }

    /// The messages `tab` shows: its list, or the copy taken at a pause.
    fn shown_messages(&self, tab: Tab) -> &VecDeque<Decoded> {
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
    }

    /// The preview's text, while it is open.
    fn preview_lines(&self) -> Option<Vec<String>> {
        self.previewing()
            .then(|| self.selected_message())
            .flatten()
            .map(|d| crate::messages::preview(self.log_of(self.tab()).catalogue(), d))
    }

    fn raw_tab(&self, i: usize) -> Table {
        if TABS[i].tab.is_messages() {
            return crate::messages::table(self.shown_messages(TABS[i].tab).iter());
        }
        if TABS[i].tab.is_archive() {
            return self.archive_table(TABS[i].tab);
        }
        self.shown().map_or_else(Table::default, |(now, previous)| {
            table(
                TABS[i].tab,
                Source {
                    now,
                    previous,
                    mark: self.mark.as_ref(),
                },
            )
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
        let mut t = self.archive.get(&tab).map_or_else(
            || {
                table(
                    tab,
                    Source {
                        now: &Snapshot::default(),
                        previous: None,
                        mark: None,
                    },
                )
            },
            |(t, _)| t.clone(),
        );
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
        if let Some((col, desc)) = view.sort {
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
            |n| judge(self.previous.as_ref(), n, self.mark.as_ref(), self.built),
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
                "{line}  {} detected (Recordings tab; c connects)",
                archives(&ids)
            ),
            _ => line,
        };
        match &self.jump_note {
            Some(note) => format!("{line}  {note}"),
            None => line,
        }
    }

    /// The history picker as drawn, while it is open.
    fn picker(&self) -> Option<Picker> {
        self.picking.as_ref().map(|(filter, selected)| {
            let (entries, table, hits) = self.picker_rows(filter);
            Picker {
                selected: (*selected).min(entries.len().saturating_sub(1)),
                table,
                hits,
                filter: filter.query().to_owned(),
            }
        })
    }

    /// The shown tab's own status line ([`Screen::messages`]).
    fn tab_status(&self) -> String {
        match self.tab() {
            Tab::Messages => self.messages.status(),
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

    /// What to draw.
    #[must_use]
    pub fn screen(&self) -> Screen {
        let v = &self.views[self.tab % TABS.len()];
        let table = self.visible();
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
            .map(|row| {
                // The Streams detail starts with the stream's log metadata
                // (3c): the row itself is on screen in the list beside it.
                let mut pairs: Vec<(String, String)> = self
                    .stream_log
                    .as_ref()
                    .map(|(_, log)| log.clone())
                    .unwrap_or_default();
                pairs.extend(
                    table
                        .columns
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
                    let cursor = (n > 0).then(|| v.link % n);
                    pairs.extend(crate::explain::rows(now, id, cursor));
                }
                pairs
            });
        let history = match (self.tab(), selected.and_then(|i| table.rows.get(i))) {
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
        };
        let status = self.status();
        let picker = self.picker();
        Screen {
            tab: Some(self.tab()),
            selected,
            offset: v.offset,
            sort: v.sort,
            filter: v.filter.query().to_owned(),
            filter_literal: v.filter.literal(),
            editing: self.editing,
            mouse: self.mouse,
            zoomed: v.zoomed && preview.is_some(),
            detail_scroll: if self.tab() == Tab::Counters && detail.is_some() {
                v.scroll
            } else {
                0
            },
            detail,
            help: self.help,
            help_scroll: self.help_scroll,
            paused: self.frozen.is_some() || self.frozen_messages.is_some(),
            health: self.health(),
            status,
            history,
            table,
            hits,
            preview,
            types: if messages_tab {
                self.log_of(self.tab()).types()
            } else {
                Table::default()
            },
            messages: self.tab_status(),
            picker,
            mode: self.mode,
            tabs: self.shown_tabs(),
            prompt: self.prompt.as_deref().map(crate::tables::clean),
            write: self.writer.enabled(),
            writer: self.writer.view(),
        }
    }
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
