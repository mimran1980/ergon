//! View state for every tab, changed only by [`Monitor::apply`] (spec 5.1).
//!
//! Selection, sort, filter and its matches, the detail pane, pause, help, the
//! mark and the rate history. Front ends feed it reads and keys, and draw
//! [`Monitor::screen`].

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;

use ergo_sbe_inspect::Catalogue;
use serde::Serialize;

use crate::fuzzy;
use crate::health::{Built, Health, judge};
use crate::history::{Entry, Kind};
use crate::keys::{Key, KeyMap};
use crate::messages::{Decoded, Messages};
use crate::snapshot::{Snapshot, now_ms, read};
use crate::tables::{Source, TABS, Tab, Table, row_key, table};
use crate::tap::Batch;

/// Reads of history kept per counter for the sparkline (C2).
pub const HISTORY: usize = 60;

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
    /// Open the history picker: streams, channels and schemas used before
    /// (spec 8.8).
    History,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct TabView {
    selected: usize,
    offset: usize,
    sort: Option<(usize, bool)>,
    filter: String,
    open: bool,
    /// The preview's search pattern, first line shown, current match.
    query: String,
    scroll: usize,
    current: usize,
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
    /// Each match: line, first char, char after the last.
    pub matches: Vec<(usize, usize, usize)>,
    /// The current match, in `matches`.
    pub current: Option<usize>,
    /// Why the pattern is not a regular expression, if it is not.
    pub error: Option<String>,
}

/// Matches of `query` in `lines` as (line, first char, char after last).
/// Smart case: no capital in the pattern ignores case. Empty matches are
/// left out.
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
    let mut out = Vec::new();
    for (n, line) in lines.iter().enumerate() {
        for m in re.find_iter(line).filter(|m| !m.is_empty()) {
            let from = line[..m.start()].chars().count();
            out.push((n, from, from + m.as_str().chars().count()));
        }
    }
    Ok(out)
}

/// What a front end draws.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Screen {
    /// The tab shown.
    pub tab: Option<Tab>,
    /// Its rows after the filter and sort.
    pub table: Table,
    /// Per row, per cell: char indices the filter matched, for highlighting.
    pub hits: Vec<Vec<Vec<usize>>>,
    /// Selected row, in `table.rows`.
    pub selected: Option<usize>,
    /// First row on screen.
    pub offset: usize,
    /// Sort column and whether descending.
    pub sort: Option<(usize, bool)>,
    /// The filter text.
    pub filter: String,
    /// The filter box has the keyboard.
    pub editing: bool,
    /// The selected row as column, value pairs, when its detail is open.
    pub detail: Option<Vec<(String, String)>>,
    /// Help is shown.
    pub help: bool,
    /// The tables are paused.
    pub paused: bool,
    /// The health line (C1, C7).
    pub health: Health,
    /// Directory, pid and heartbeat age, or why the last read failed.
    pub status: String,
    /// Counters tab: the selected counter's change per read, oldest first (C2).
    pub history: Vec<u64>,
    /// Messages tab: the selected message in full, when its preview is open.
    pub preview: Option<Preview>,
    /// Messages tab: counts per message type (C6).
    pub types: Table,
    /// Messages tab: what is tapped and what was lost.
    pub messages: String,
    /// The history picker, while it is open.
    pub picker: Option<Picker>,
    /// How the tool reaches the driver; embedded mode is drawn with a
    /// standing `LIVE RECEIVER` mark.
    pub mode: Mode,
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
    frozen_messages: Option<VecDeque<Decoded>>,
    tap_request: Option<(i32, i32)>,
    /// Streams detail: the open stream (stream, session) and its log's
    /// metadata ([`crate::log::stream_fields`]).
    stream_log: Option<StreamLog>,
    /// History entries the picker offers ([`Self::with_history`]).
    remembered: Vec<Entry>,
    /// The picker's filter and selection, while it is open.
    picking: Option<(String, usize)>,
    picked: Option<Entry>,
    mode: Mode,
}

/// The open Streams detail's (stream, session) and its log's fields.
type StreamLog = ((i32, i32), Vec<(String, String)>);

impl Monitor {
    /// An empty monitor judging versions against `built`.
    #[must_use]
    pub fn new(built: Built) -> Self {
        Self {
            messages: Messages::default(),
            frozen_messages: None,
            tap_request: None,
            stream_log: None,
            remembered: Vec::new(),
            picking: None,
            picked: None,
            mode: Mode::Attached,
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
        }
    }

    /// Decode the Messages tab's messages with `catalogue`.
    #[must_use]
    pub fn with_schemas(mut self, catalogue: Arc<Catalogue>) -> Self {
        self.messages = Messages::new(Some(catalogue));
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

    /// Decode new messages with `catalogue` (schemas loaded while running).
    pub fn set_schemas(&mut self, catalogue: Arc<Catalogue>) {
        self.messages.set_catalogue(catalogue);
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
        let i = Self::index(Tab::Messages);
        let rows = self.filtered_tab(i).0.rows.len();
        // An open preview pins its message: it never follows the newest.
        let at_end = !self.views[i].open && self.views[i].selected + 1 >= rows;
        let key = self.selected_key(i);
        self.messages.take(batch, seen_ms);
        if at_end {
            let rows = self.filtered_tab(i).0.rows.len();
            self.views[i].selected = rows.saturating_sub(1);
        } else {
            self.refind_message(key.as_deref());
        }
        self.clamp();
    }

    /// Put the Messages tab's selection back on the message `key` names
    /// after its list changed; a preview whose message has gone closes.
    fn refind_message(&mut self, key: Option<&str>) {
        let i = Self::index(Tab::Messages);
        let rows = self.filtered_tab(i).0.rows;
        let at = key.and_then(|k| rows.iter().position(|r| row_key(Tab::Messages, r) == k));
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
        let keys: Vec<Option<String>> = (0..TABS.len()).map(|i| self.selected_key(i)).collect();
        self.failure = None;
        self.previous = self.now.replace(s);
        for (i, key) in keys.into_iter().enumerate() {
            let Some(key) = key else { continue };
            let tab = TABS[i].tab;
            if let Some(at) = self
                .filtered_tab(i)
                .0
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
        let rows = self.filtered_tab(i).0.rows;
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
        if self.editing {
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

    /// The Messages tab's preview is open: movement scrolls it, and search
    /// and `n`/`N` work in it.
    fn previewing(&self) -> bool {
        self.tab() == Tab::Messages && self.views[self.tab % TABS.len()].open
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
                Kind::AeronDir => false,
            })
            .collect()
    }

    /// The offered entries that match the picker's filter, with their rows
    /// and match positions.
    fn picker_rows(&self, filter: &str) -> (Vec<&Entry>, Table, Vec<Vec<Vec<usize>>>) {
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
        self.picking = Some((String::new(), 0));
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
            Action::Input(c) => {
                next.0.push(c);
                next.1 = 0;
            }
            Action::InputBack => {
                next.0.pop();
                next.1 = 0;
            }
            Action::InputDone => {
                self.picked = chosen;
                self.picking = None;
                self.editing = false;
                return;
            }
            Action::Back => {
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
        if self.picking.is_some() {
            self.picker_action(action);
            return;
        }
        if self.previewing() && self.preview_action(action) {
            return;
        }
        let len = self.visible().rows.len();
        let half = (self.page / 2).max(1);
        match action {
            Action::Watch => {
                if self.tab() == Tab::Streams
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
            Action::Up | Action::PrevMatch => self.move_by(-1),
            Action::Down | Action::NextMatch => self.move_by(1),
            Action::PageUp => self.move_by(-isize::try_from(half).unwrap_or(1)),
            Action::PageDown => self.move_by(isize::try_from(half).unwrap_or(1)),
            Action::Top => self.view().selected = 0,
            Action::Bottom => self.view().selected = len.saturating_sub(1),
            Action::NextTab => self.tab = (self.tab + 1) % TABS.len(),
            Action::PrevTab => self.tab = (self.tab + TABS.len() - 1) % TABS.len(),
            Action::SelectTab(n) if n < TABS.len() => self.tab = n,
            Action::SelectTab(_) => {}
            Action::Open => {
                if len > 0 {
                    let v = self.view();
                    v.open = true;
                    v.scroll = 0;
                    v.current = 0;
                }
            }
            Action::Back => self.back(),
            Action::Search => self.editing = true,
            Action::Input(c) => self.edit(|f| f.push(c)),
            Action::InputBack => self.edit(|f| {
                f.pop();
            }),
            Action::InputDone => self.editing = false,
            Action::Pause => {
                let pausing = self.frozen.is_none() && self.frozen_messages.is_none();
                let key = self.selected_key(Self::index(Tab::Messages));
                self.frozen = if pausing {
                    self.now.clone().map(|n| (n, self.previous.clone()))
                } else {
                    None
                };
                self.frozen_messages = pausing.then(|| self.messages.ring.clone());
                // The live list may differ from the paused one.
                self.refind_message(key.as_deref());
            }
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
            Action::Help => self.help = !self.help,
            Action::History => self.open_picker(),
        }
        self.clamp();
        self.refresh_stream_log();
    }

    fn back(&mut self) {
        let previewing = self.previewing();
        if self.help {
            self.help = false;
        } else if self.editing {
            self.editing = false;
            if previewing {
                self.view().query.clear();
            } else {
                self.view().filter.clear();
            }
        } else if self.view().open {
            let v = self.view();
            v.open = false;
            v.query.clear();
        } else if !self.view().filter.is_empty() {
            self.view().filter.clear();
        } else {
            self.quit = true;
        }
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
        f(&mut v.filter);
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

    fn shown_messages(&self) -> &VecDeque<Decoded> {
        self.frozen_messages.as_ref().unwrap_or(&self.messages.ring)
    }

    /// The message selected on the Messages tab.
    fn selected_message(&self) -> Option<&Decoded> {
        let i = Self::index(Tab::Messages);
        let key = self.selected_key(i)?;
        self.shown_messages()
            .iter()
            .find(|d| d.position.to_string() == key)
    }

    /// The preview's text, while it is open.
    fn preview_lines(&self) -> Option<Vec<String>> {
        self.previewing()
            .then(|| self.selected_message())
            .flatten()
            .map(|d| crate::messages::preview(self.messages.catalogue(), d))
    }

    fn raw_tab(&self, i: usize) -> Table {
        if TABS[i].tab == Tab::Messages {
            return crate::messages::table(self.shown_messages().iter());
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

    fn visible(&self) -> Table {
        self.filtered().0
    }

    fn filtered(&self) -> (Table, Vec<Vec<Vec<usize>>>) {
        self.filtered_tab(self.tab % TABS.len())
    }

    /// The key of tab `i`'s selected row, if it has rows.
    fn selected_key(&self, i: usize) -> Option<String> {
        let rows = self.filtered_tab(i).0.rows;
        rows.get(self.views[i].selected)
            .map(|r| row_key(TABS[i].tab, r))
    }

    fn filtered_tab(&self, i: usize) -> (Table, Vec<Vec<Vec<usize>>>) {
        let view = &self.views[i];
        let mut table = self.raw_tab(i);
        let mut rows: Vec<(Vec<String>, Vec<Vec<usize>>)> = table
            .rows
            .drain(..)
            .filter_map(|row| hits(&view.filter, &row).map(|h| (row, h)))
            .collect();
        if let Some((col, desc)) = view.sort {
            let numeric = table.numeric.get(col).copied().unwrap_or(false);
            rows.sort_by(|(left, _), (right, _)| {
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
        let (rows, hits) = rows.into_iter().unzip();
        table.rows = rows;
        (table, hits)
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
        match (&self.failure, &self.now) {
            (Some(why), _) => format!("{own}read failed: {why}"),
            (None, Some(n)) => format!(
                "{own}dir={}  driver pid {}  heartbeat {} ms",
                n.driver.dir,
                n.driver.pid,
                n.heartbeat_age_ms()
            ),
            (None, None) => format!("{own}no read yet"),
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
                filter: filter.clone(),
            }
        })
    }

    /// What to draw.
    #[must_use]
    pub fn screen(&self) -> Screen {
        let v = &self.views[self.tab % TABS.len()];
        let (table, hits) = self.filtered();
        let selected = (!table.rows.is_empty()).then_some(v.selected);
        let messages_tab = self.tab() == Tab::Messages;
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
            filter: v.filter.clone(),
            editing: self.editing,
            detail,
            help: self.help,
            paused: self.frozen.is_some() || self.frozen_messages.is_some(),
            health: self.health(),
            status,
            history,
            table,
            hits,
            preview,
            types: if messages_tab {
                self.messages.types()
            } else {
                Table::default()
            },
            messages: if messages_tab {
                self.messages.status()
            } else {
                String::new()
            },
            picker,
            mode: self.mode,
        }
    }
}

/// Per-cell match positions of `filter` over the row's cells joined by a
/// space, or `None` when the row does not match.
fn hits(filter: &str, row: &[String]) -> Option<Vec<Vec<usize>>> {
    let line = row.join(" ");
    let found = fuzzy::matches(filter, &line)?;
    let mut per = vec![Vec::new(); row.len()];
    let mut start = 0;
    let mut it = found.into_iter().peekable();
    for (cell, text) in per.iter_mut().zip(row) {
        let end = start + text.chars().count();
        while let Some(&p) = it.peek() {
            if p >= end {
                break;
            }
            cell.push(p - start);
            it.next();
        }
        start = end + 1;
        // A match on the joining space belongs to no cell.
        while it.peek().is_some_and(|&p| p < start) {
            it.next();
        }
    }
    Some(per)
}
